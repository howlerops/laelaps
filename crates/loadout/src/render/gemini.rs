//! Gemini CLI (`gemini --acp`). Project layout from the @google/gemini-cli 0.74.0
//! docs and core package: `.gemini/settings.json` (`mcpServers`, `hooks`, and
//! `harness_plugins.gemini`), `.gemini/skills/<name>/`, `.gemini/commands/<name>.toml`
//! (`prompt`, `description`, `{{args}}`) and `.gemini/agents/<name>.md`.
//!
//! Gemini's tool names differ from the Loadout's Claude-style ones (`Bash` is
//! `run_shell_command`), so known names are translated in subagent tool lists and in
//! hook matchers. An agent that names a tool Gemini does not know fails to load, so
//! unknown names are dropped and reported.

use serde_json::{Map, Value, json};

use super::{Kind, Launch, Level, MODEL_KEY_PLACEHOLDER, Rendered, markdown, pretty};
use crate::schema::{Harness, HookEvent, Loadout, McpServer};

pub const DIR: &str = ".gemini";
pub const PACKAGE: &str = "@google/gemini-cli";

/// Loadout (Claude Code) tool name → Gemini CLI tool name.
pub const TOOLS: &[(&str, &str)] = &[
    ("bash", "run_shell_command"),
    ("edit", "replace"),
    ("multiedit", "replace"),
    ("write", "write_file"),
    ("read", "read_file"),
    ("grep", "grep_search"),
    ("glob", "glob"),
    ("ls", "list_directory"),
    ("webfetch", "web_fetch"),
    ("websearch", "google_web_search"),
    ("todowrite", "write_todos"),
];

fn gemini_tool(name: &str) -> Option<&'static str> {
    let lower = name.to_lowercase();
    TOOLS
        .iter()
        .find(|(k, v)| *k == lower || *v == lower)
        .map(|(_, v)| *v)
}

pub fn render(l: &Loadout, h: &Harness) -> Rendered {
    let launch = match (&h.command, &h.version) {
        (Some(cmd), _) => Launch {
            command: cmd.clone(),
            args: if h.args.is_empty() {
                vec!["--acp".into()]
            } else {
                h.args.clone()
            },
        },
        (None, Some(v)) => Launch {
            command: "npx".into(),
            args: vec!["-y".into(), format!("{PACKAGE}@{v}"), "--acp".into()],
        },
        (None, None) => Launch {
            command: "gemini".into(),
            args: vec!["--acp".into()],
        },
    };
    let mut r = Rendered::new(Kind::Gemini, launch, l, h);
    r.env
        .entry("GEMINI_API_KEY".into())
        .or_insert_with(|| MODEL_KEY_PLACEHOLDER.into());
    r.place_skills(l, &format!("{DIR}/skills"));

    for (name, c) in Loadout::present(&l.commands) {
        let prompt = c.prompt.replace("$ARGUMENTS", "{{args}}");
        r.files.insert(
            format!("{DIR}/commands/{name}.toml"),
            command_toml(c.description.as_deref(), &prompt),
        );
        if prompt.contains("$1") || prompt.contains("$2") {
            r.report(
                Level::Adapted,
                "commands",
                name,
                "Gemini has only {{args}}; numbered placeholders are left as text",
            );
        }
    }
    for (name, p) in Loadout::present(&l.prompts) {
        let path = format!("{DIR}/commands/{name}.toml");
        if r.files.contains_key(&path) {
            r.report(
                Level::Unsupported,
                "prompts",
                name,
                "a command of the same name already exists; rename one",
            );
            continue;
        }
        let (body, many) = args_placeholder(&p.template);
        r.files
            .insert(path, command_toml(p.description.as_deref(), &body));
        r.report(
            Level::Adapted,
            "prompts",
            name,
            if many {
                "rendered as a command; Gemini has one {{args}}, so each placeholder became <name> and the arguments are appended"
            } else {
                "rendered as a command with {{args}} for its placeholder"
            },
        );
    }

    for (name, a) in Loadout::present(&l.subagents) {
        let mut tools = Vec::new();
        let mut unknown = Vec::new();
        for t in &a.tools {
            match gemini_tool(t) {
                Some(g) if !tools.contains(&g) => tools.push(g),
                Some(_) => {}
                None => unknown.push(t.as_str()),
            }
        }
        r.files.insert(
            format!("{DIR}/agents/{name}.md"),
            markdown(
                &[
                    ("name", Some(json!(name))),
                    ("description", Some(json!(a.description))),
                    ("kind", Some(json!("local"))),
                    ("tools", (!tools.is_empty()).then(|| json!(tools))),
                ],
                &a.prompt,
            ),
        );
        if !a.tools.is_empty() {
            r.report(
                Level::Adapted,
                "subagents",
                name,
                "tool names translated to Gemini's",
            );
        }
        if !unknown.is_empty() {
            r.report(
                Level::Unsupported,
                "subagents",
                name,
                &format!(
                    "Gemini has no tool named {}; left out, since an unknown name stops the agent loading",
                    unknown.join(", ")
                ),
            );
        }
        if a.model_hint.is_some() {
            r.report(
                Level::Adapted,
                "subagents",
                name,
                "Gemini wants a model id, not a hint; the agent inherits the session model",
            );
        }
    }

    let mut settings = match l.harness_plugins.get("gemini") {
        Some(Some(Value::Object(m))) => m.clone(),
        Some(Some(_)) => {
            r.report(
                Level::Unsupported,
                "harness_plugins",
                "gemini",
                "expected an object of settings.json keys",
            );
            Map::new()
        }
        _ => Map::new(),
    };
    let mut servers = Map::new();
    for (name, s) in Loadout::present(&l.mcp_servers) {
        let v = match s {
            McpServer::Stdio { command, args, env } => {
                let mut v = json!({"command": command});
                if !args.is_empty() {
                    v["args"] = json!(args);
                }
                if !env.is_empty() {
                    v["env"] = json!(env);
                }
                v
            }
            McpServer::Http { url, headers } => with_headers(json!({"httpUrl": url}), headers),
            McpServer::Sse { url, headers } => with_headers(json!({"url": url}), headers),
        };
        servers.insert(name.clone(), v);
    }
    merge(&mut settings, "mcpServers", servers);
    let hooks = hooks(l, &mut r);
    merge_lists(&mut settings, hooks);
    if !settings.is_empty() {
        r.files.insert(
            format!("{DIR}/settings.json"),
            pretty(&Value::Object(settings)),
        );
    }
    r
}

fn with_headers(mut v: Value, headers: &std::collections::BTreeMap<String, String>) -> Value {
    if !headers.is_empty() {
        v["headers"] = json!(headers);
    }
    v
}

fn command_toml(description: Option<&str>, prompt: &str) -> String {
    let mut t = toml::Table::new();
    if let Some(d) = description {
        t.insert("description".into(), d.into());
    }
    t.insert("prompt".into(), prompt.into());
    toml::to_string(&t).expect("a command is valid TOML")
}

/// One distinct `{{name}}` becomes `{{args}}`; with more than one each becomes `<name>`
/// and the flag says so.
fn args_placeholder(template: &str) -> (String, bool) {
    let mut names: Vec<String> = Vec::new();
    let mut rest = template;
    while let Some(i) = rest.find("{{") {
        let Some(j) = rest[i..].find("}}") else { break };
        let name = rest[i + 2..i + j].trim().to_owned();
        if !names.contains(&name) {
            names.push(name);
        }
        rest = &rest[i + j + 2..];
    }
    let many = names.len() > 1;
    let mut out = template.to_owned();
    for n in &names {
        let to = if many {
            format!("<{n}>")
        } else {
            "{{args}}".to_owned()
        };
        out = out
            .replace(&format!("{{{{{n}}}}}"), &to)
            .replace(&format!("{{{{ {n} }}}}"), &to);
    }
    (out, many)
}

fn merge(settings: &mut Map<String, Value>, key: &str, entries: Map<String, Value>) {
    if entries.is_empty() {
        return;
    }
    let slot = settings
        .entry(key)
        .or_insert_with(|| Value::Object(Map::new()));
    if let Value::Object(m) = slot {
        m.extend(entries);
    } else {
        *slot = Value::Object(entries);
    }
}

/// Append hook groups after any the passthrough already has.
fn merge_lists(settings: &mut Map<String, Value>, hooks: Map<String, Value>) {
    if hooks.is_empty() {
        return;
    }
    let slot = settings
        .entry("hooks")
        .or_insert_with(|| Value::Object(Map::new()));
    let Value::Object(existing) = slot else {
        *slot = Value::Object(hooks);
        return;
    };
    for (event, groups) in hooks {
        let Value::Array(groups) = groups else {
            continue;
        };
        match existing.get_mut(&event) {
            Some(Value::Array(list)) => list.extend(groups),
            _ => {
                existing.insert(event, Value::Array(groups));
            }
        }
    }
}

fn hooks(l: &Loadout, r: &mut Rendered) -> Map<String, Value> {
    let mut out: Map<String, Value> = Map::new();
    for (name, h) in Loadout::present(&l.hooks) {
        let event = match h.event {
            HookEvent::SessionStart => "SessionStart",
            HookEvent::UserPromptSubmit => "BeforeAgent",
            HookEvent::PreToolUse => "BeforeTool",
            HookEvent::PostToolUse => "AfterTool",
            HookEvent::Stop => "AfterAgent",
            HookEvent::SubagentStop => {
                r.report(
                    Level::Unsupported,
                    "hooks",
                    name,
                    "Gemini has no subagent-stop event; run it on stop instead",
                );
                continue;
            }
        };
        let tool_event = matches!(h.event, HookEvent::PreToolUse | HookEvent::PostToolUse);
        let mut group = Map::new();
        if let Some(m) = &h.matcher {
            if tool_event {
                let (translated, changed) = translate_matcher(m);
                if changed {
                    r.report(
                        Level::Adapted,
                        "hooks",
                        name,
                        "matcher tool names translated to Gemini's",
                    );
                }
                group.insert("matcher".into(), json!(translated));
            } else {
                r.report(
                    Level::Adapted,
                    "hooks",
                    name,
                    "matcher ignored: it only applies to tool events",
                );
            }
        }
        let mut hook = json!({"name": name, "type": "command", "command": h.command});
        if let Some(t) = h.timeout_secs {
            hook["timeout"] = json!(u64::from(t) * 1000);
        }
        group.insert("hooks".into(), json!([hook]));
        let list = out.entry(event).or_insert_with(|| Value::Array(vec![]));
        if let Value::Array(list) = list {
            list.push(Value::Object(group));
        }
    }
    out
}

/// `Edit|Write` → `replace|write_file`. Only a plain `|` list of names is translated;
/// a real regex is kept as written.
fn translate_matcher(m: &str) -> (String, bool) {
    let parts: Vec<&str> = m.split('|').collect();
    if !parts
        .iter()
        .all(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_alphanumeric() || c == '_'))
    {
        return (m.to_owned(), false);
    }
    let mut out: Vec<String> = Vec::new();
    for p in parts {
        let t = gemini_tool(p)
            .map(str::to_owned)
            .unwrap_or_else(|| p.to_owned());
        if !out.contains(&t) {
            out.push(t);
        }
    }
    let joined = out.join("|");
    let changed = joined != m;
    (joined, changed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matchers_and_placeholders() {
        assert_eq!(
            translate_matcher("Edit|Write|MultiEdit"),
            ("replace|write_file".into(), true)
        );
        assert_eq!(translate_matcher("mcp_.*"), ("mcp_.*".into(), false));
        assert_eq!(
            args_placeholder("Fix {{issue}} and {{ issue }}"),
            ("Fix {{args}} and {{args}}".into(), false)
        );
        assert_eq!(
            args_placeholder("{{a}} then {{b}}"),
            ("<a> then <b>".into(), true)
        );
    }
}
