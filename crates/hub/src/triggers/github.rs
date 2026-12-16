//! GitHub webhooks: the signature check and which deliveries start a flow.
//!
//! GitHub signs each delivery with the webhook's secret: `X-Hub-Signature-256: sha256=<hex>` is
//! HMAC-SHA256 of the raw body. A trigger names one repository and the events it starts on:
//!
//! - `issue_labelled`: `issues` / `labeled` with the trigger's label (any label when unset).
//! - `pr_comment`: `issue_comment` / `created` on a pull request, starting with `/agent`, by a
//!   person (bots never start a run).
//! - `ci_failed`: `workflow_run` / `completed` with conclusion `failure`.
//!
//! The matched event becomes the `event` object the trigger's input templates read.

use hmac::{Hmac, Mac};
use serde_json::{Value, json};
use sha2::Sha256;

/// The events a GitHub trigger can start on.
pub const EVENTS: &[&str] = &["issue_labelled", "pr_comment", "ci_failed"];
/// The comment prefix that asks for an agent.
pub const COMMAND: &str = "/agent";

/// Whether `header` (the `X-Hub-Signature-256` value) is the body's HMAC under `secret`.
/// Compares in constant time.
pub fn signature_ok(secret: &[u8], body: &[u8], header: Option<&str>) -> bool {
    let Some(hex) = header.and_then(|value| value.trim().strip_prefix("sha256=")) else {
        return false;
    };
    let Some(expected) = unhex(hex) else {
        return false;
    };
    let Ok(mut mac) = Hmac::<Sha256>::new_from_slice(secret) else {
        return false;
    };
    mac.update(body);
    mac.verify_slice(&expected).is_ok()
}

/// The `sha256=<hex>` header for `body`, as GitHub would send it (tests and `sm` tooling).
pub fn sign(secret: &[u8], body: &[u8]) -> String {
    let mut mac = Hmac::<Sha256>::new_from_slice(secret).expect("HMAC takes any key length");
    mac.update(body);
    let bytes = mac.finalize().into_bytes();
    let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    format!("sha256={hex}")
}

fn unhex(text: &str) -> Option<Vec<u8>> {
    if text.len() != 64 {
        return None;
    }
    (0..text.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(text.get(i..i + 2)?, 16).ok())
        .collect()
}

/// A GitHub trigger's filter (`config_json`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Filter {
    /// `owner/name`, compared without case.
    pub repo: String,
    pub on: Vec<String>,
    pub label: Option<String>,
}

impl Filter {
    pub fn from_json(config: &Value) -> Self {
        let text = |key| config.get(key).and_then(Value::as_str).map(str::to_owned);
        Self {
            repo: text("repo").unwrap_or_default(),
            on: config
                .get("on")
                .and_then(Value::as_array)
                .map(|on| {
                    on.iter()
                        .filter_map(Value::as_str)
                        .map(str::to_owned)
                        .collect()
                })
                .unwrap_or_default(),
            label: text("label"),
        }
    }
}

/// What a delivery means for a trigger.
#[derive(Debug, Clone, PartialEq)]
pub enum Delivery {
    /// GitHub's `ping` when the webhook is added.
    Ping,
    /// Not an event this trigger starts on; says why.
    Ignored(&'static str),
    /// Start the flow with this `event`.
    Start(Value),
}

fn s(value: &Value, path: &[&str]) -> Value {
    let mut at = value;
    for key in path {
        match at.get(key) {
            Some(next) => at = next,
            None => return Value::Null,
        }
    }
    at.clone()
}

/// Matches one delivery (`X-GitHub-Event` and the parsed body) against a trigger's filter.
pub fn classify(filter: &Filter, event: &str, payload: &Value) -> Delivery {
    if event == "ping" {
        return Delivery::Ping;
    }
    let repo = payload
        .pointer("/repository/full_name")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if !repo.eq_ignore_ascii_case(&filter.repo) {
        return Delivery::Ignored("another repository");
    }
    let wants = |name: &str| filter.on.iter().any(|on| on == name);
    let action = payload
        .get("action")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let sender = s(payload, &["sender", "login"]);
    match (event, action) {
        ("issues", "labeled") if wants("issue_labelled") => {
            let label = payload
                .pointer("/label/name")
                .and_then(Value::as_str)
                .unwrap_or_default();
            if filter
                .label
                .as_deref()
                .is_some_and(|wanted| !wanted.eq_ignore_ascii_case(label))
            {
                return Delivery::Ignored("another label");
            }
            Delivery::Start(json!({
                "kind": "issue_labelled",
                "repo": repo,
                "number": s(payload, &["issue", "number"]),
                "title": s(payload, &["issue", "title"]),
                "body": s(payload, &["issue", "body"]),
                "url": s(payload, &["issue", "html_url"]),
                "label": label,
                "sender": sender,
            }))
        }
        ("issue_comment", "created") if wants("pr_comment") => {
            if payload.pointer("/issue/pull_request").is_none() {
                return Delivery::Ignored("a comment on an issue, not a pull request");
            }
            let bot = payload
                .pointer("/comment/user/type")
                .and_then(Value::as_str)
                == Some("Bot")
                || payload
                    .pointer("/comment/user/login")
                    .and_then(Value::as_str)
                    .is_some_and(|login| login.ends_with("[bot]"));
            if bot {
                return Delivery::Ignored("a comment by a bot");
            }
            let body = payload
                .pointer("/comment/body")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .trim_start();
            let Some(rest) = body.strip_prefix(COMMAND) else {
                return Delivery::Ignored("the comment does not start with /agent");
            };
            if rest.chars().next().is_some_and(|c| !c.is_whitespace()) {
                return Delivery::Ignored("the comment does not start with /agent");
            }
            Delivery::Start(json!({
                "kind": "pr_comment",
                "repo": repo,
                "number": s(payload, &["issue", "number"]),
                "title": s(payload, &["issue", "title"]),
                "command": rest.trim(),
                "comment": body,
                "url": s(payload, &["comment", "html_url"]),
                "sender": s(payload, &["comment", "user", "login"]),
            }))
        }
        ("workflow_run", "completed") if wants("ci_failed") => {
            if payload
                .pointer("/workflow_run/conclusion")
                .and_then(Value::as_str)
                != Some("failure")
            {
                return Delivery::Ignored("the workflow did not fail");
            }
            let run = |key: &str| s(payload, &["workflow_run", key]);
            Delivery::Start(json!({
                "kind": "ci_failed",
                "repo": repo,
                "branch": run("head_branch"),
                "sha": run("head_sha"),
                "workflow": run("name"),
                "url": run("html_url"),
                "pr_number": payload
                    .pointer("/workflow_run/pull_requests/0/number")
                    .cloned()
                    .unwrap_or(Value::Null),
                "sender": sender,
            }))
        }
        _ => Delivery::Ignored("an event this trigger does not start on"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signatures_match_githubs_example() {
        // docs.github.com "Validating webhook deliveries".
        let header = "sha256=757107ea0eb2509fc211221cce984b8a37570b6d7586c22c46f4379c8b043e17";
        let secret = b"It's a Secret to Everybody";
        assert!(signature_ok(secret, b"Hello, World!", Some(header)));
        assert_eq!(sign(secret, b"Hello, World!"), header);
        assert!(!signature_ok(secret, b"Hello, World?", Some(header)));
        assert!(!signature_ok(b"another", b"Hello, World!", Some(header)));
        assert!(!signature_ok(secret, b"Hello, World!", None));
        assert!(!signature_ok(secret, b"Hello, World!", Some("sha1=abc")));
        assert!(!signature_ok(secret, b"Hello, World!", Some("sha256=zz")));
    }

    fn filter(on: &[&str], label: Option<&str>) -> Filter {
        Filter {
            repo: "Howlerops/Demo".into(),
            on: on.iter().map(|s| (*s).to_owned()).collect(),
            label: label.map(str::to_owned),
        }
    }

    fn repo() -> Value {
        json!({ "full_name": "howlerops/demo" })
    }

    #[test]
    fn labelled_issues_start_with_the_issue() {
        let payload = json!({
            "action": "labeled",
            "repository": repo(),
            "label": { "name": "agent" },
            "issue": { "number": 7, "title": "Fix it", "body": "Steps", "html_url": "u" },
            "sender": { "login": "jacob" },
        });
        let Delivery::Start(event) = classify(
            &filter(&["issue_labelled"], Some("Agent")),
            "issues",
            &payload,
        ) else {
            panic!("should start");
        };
        assert_eq!(event["number"], 7);
        assert_eq!(event["label"], "agent");
        assert_eq!(event["sender"], "jacob");
        assert_eq!(
            classify(
                &filter(&["issue_labelled"], Some("bug")),
                "issues",
                &payload
            ),
            Delivery::Ignored("another label")
        );
        assert!(matches!(
            classify(&filter(&["ci_failed"], None), "issues", &payload),
            Delivery::Ignored(_)
        ));
        let mut elsewhere = payload.clone();
        elsewhere["repository"]["full_name"] = json!("someone/else");
        assert_eq!(
            classify(&filter(&["issue_labelled"], None), "issues", &elsewhere),
            Delivery::Ignored("another repository")
        );
    }

    #[test]
    fn agent_comments_on_pull_requests_start() {
        let comment = |body: &str, login: &str, kind: &str| {
            json!({
                "action": "created",
                "repository": repo(),
                "issue": { "number": 12, "title": "PR", "pull_request": {} },
                "comment": { "body": body, "html_url": "c", "user": { "login": login, "type": kind } },
            })
        };
        let f = filter(&["pr_comment"], None);
        let Delivery::Start(event) = classify(
            &f,
            "issue_comment",
            &comment("/agent fix the tests", "jacob", "User"),
        ) else {
            panic!("should start");
        };
        assert_eq!(event["command"], "fix the tests");
        assert_eq!(event["number"], 12);
        assert!(matches!(
            classify(&f, "issue_comment", &comment("/agent", "jacob", "User")),
            Delivery::Start(_)
        ));
        for (body, login, kind) in [
            ("/agents please", "jacob", "User"),
            ("please /agent", "jacob", "User"),
            ("/agent go", "ci", "Bot"),
            ("/agent go", "sm[bot]", "User"),
        ] {
            assert!(
                matches!(
                    classify(&f, "issue_comment", &comment(body, login, kind)),
                    Delivery::Ignored(_)
                ),
                "{body} by {login}"
            );
        }
        let mut on_issue = comment("/agent go", "jacob", "User");
        on_issue["issue"]
            .as_object_mut()
            .unwrap()
            .remove("pull_request");
        assert!(matches!(
            classify(&f, "issue_comment", &on_issue),
            Delivery::Ignored(_)
        ));
    }

    #[test]
    fn failed_workflows_start_and_others_do_not() {
        let run = |conclusion: &str| {
            json!({
                "action": "completed",
                "repository": repo(),
                "workflow_run": {
                    "conclusion": conclusion, "head_branch": "main", "head_sha": "abc",
                    "name": "CI", "html_url": "r", "pull_requests": [{ "number": 3 }],
                },
            })
        };
        let f = filter(&["ci_failed"], None);
        let Delivery::Start(event) = classify(&f, "workflow_run", &run("failure")) else {
            panic!("should start");
        };
        assert_eq!(event["branch"], "main");
        assert_eq!(event["pr_number"], 3);
        assert!(matches!(
            classify(&f, "workflow_run", &run("success")),
            Delivery::Ignored(_)
        ));
        assert_eq!(classify(&f, "ping", &json!({})), Delivery::Ping);
    }
}
