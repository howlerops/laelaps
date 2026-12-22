//! Claude Code's `stream-json` output, mapped onto ACP `session/update`s (M4-008c).
//!
//! `claude -p --output-format stream-json --verbose` writes one JSON object per line
//! (code.claude.com/docs/en/headless, "Stream responses"): a `system` `init` line with the
//! session id, then `assistant` messages (text, thinking and `tool_use` blocks), `user` messages
//! (the `tool_result` blocks of the tools Claude Code ran), other `system` lines (retries,
//! denials), and a `result` line when the turn ends. [`StreamMapper`] restates each as the ACP
//! updates an ACP harness would have sent, so the runner's bridge (and so the hub's turn
//! events, `RunFinished` included) cannot tell Claude Code from any other harness.
//!
//! Only the shapes the documentation names are read; anything else on a line is skipped, and an
//! unknown line type maps to nothing. No line is logged: tool input and output stay in the
//! updates, which go to the hub the way every harness's do.

use serde_json::{Value, json};

/// How a turn ended, from the `result` line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Finished {
    /// An ACP stop reason (`end_turn`, `max_turn_requests`, `cancelled`).
    Stop(&'static str),
    /// The run failed (an API error such as a failed sign-in, or an execution error): the
    /// prompt is answered with a JSON-RPC error carrying this message.
    Failed(String),
}

/// One line's worth of ACP output.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Mapped {
    /// `session/update` `update` objects, in order.
    pub updates: Vec<Value>,
    /// Set by the `result` line.
    pub finished: Option<Finished>,
}

/// Maps the lines of one Claude Code process.
#[derive(Debug, Default)]
pub struct StreamMapper {
    session_id: Option<String>,
}

/// The ACP `ToolKind` of a Claude Code tool, so clients show the right icon.
pub fn tool_kind(name: &str) -> &'static str {
    match name {
        "Read" | "LS" => "read",
        "Edit" | "MultiEdit" | "Write" | "NotebookEdit" => "edit",
        "Glob" | "Grep" | "ToolSearch" => "search",
        "Bash" | "BashOutput" | "KillShell" | "PowerShell" => "execute",
        "WebFetch" | "WebSearch" => "fetch",
        "TodoWrite" | "Task" | "Agent" | "ExitPlanMode" => "think",
        _ => "other",
    }
}

/// A short title for a tool call: the command, path or pattern it works on, where its input has
/// one, else the tool's name.
pub fn tool_title(name: &str, input: &Value) -> String {
    let field = |key: &str| input.get(key).and_then(Value::as_str);
    let detail = match name {
        "Bash" | "PowerShell" => field("description").or(field("command")),
        "Read" | "Edit" | "MultiEdit" | "Write" => field("file_path"),
        "NotebookEdit" => field("notebook_path"),
        "Glob" | "Grep" => field("pattern"),
        "WebFetch" => field("url"),
        "WebSearch" => field("query"),
        "Task" | "Agent" => field("description"),
        _ => None,
    };
    match detail {
        Some(detail) if !detail.trim().is_empty() => {
            let line = detail.lines().next().unwrap_or_default();
            let short: String = line.chars().take(120).collect();
            format!("{name}: {short}")
        }
        _ => name.to_owned(),
    }
}

/// The text of a `tool_result`'s `content`: a string, or the text blocks of an array.
fn result_text(content: Option<&Value>) -> Vec<Value> {
    let texts: Vec<String> = match content {
        Some(Value::String(text)) => vec![text.clone()],
        Some(Value::Array(blocks)) => blocks
            .iter()
            .filter(|b| b.get("type").and_then(Value::as_str) == Some("text"))
            .filter_map(|b| b.get("text").and_then(Value::as_str).map(str::to_owned))
            .collect(),
        _ => Vec::new(),
    };
    texts
        .into_iter()
        .filter(|t| !t.is_empty())
        .map(|text| json!({"type": "content", "content": {"type": "text", "text": text}}))
        .collect()
}

impl StreamMapper {
    pub fn new() -> Self {
        Self::default()
    }

    /// Claude Code's session id, from the `init` line (or any line that carries it).
    pub fn session_id(&self) -> Option<&str> {
        self.session_id.as_deref()
    }

    /// Maps one stdout line. A line that is not JSON maps to nothing.
    pub fn on_line(&mut self, line: &str) -> Mapped {
        let Ok(v) = serde_json::from_str::<Value>(line) else {
            return Mapped::default();
        };
        if let Some(id) = v.get("session_id").and_then(Value::as_str) {
            self.session_id = Some(id.to_owned());
        }
        let mut out = Mapped::default();
        match v.get("type").and_then(Value::as_str) {
            Some("assistant") => {
                for block in blocks(&v) {
                    match block.get("type").and_then(Value::as_str) {
                        Some("text") => {
                            if let Some(text) = block.get("text").and_then(Value::as_str)
                                && !text.is_empty()
                            {
                                out.updates.push(json!({
                                    "sessionUpdate": "agent_message_chunk",
                                    "content": {"type": "text", "text": text},
                                }));
                            }
                        }
                        Some("thinking") => {
                            if let Some(text) = block.get("thinking").and_then(Value::as_str)
                                && !text.is_empty()
                            {
                                out.updates.push(json!({
                                    "sessionUpdate": "agent_thought_chunk",
                                    "content": {"type": "text", "text": text},
                                }));
                            }
                        }
                        Some("tool_use") => {
                            let (Some(id), Some(name)) = (
                                block.get("id").and_then(Value::as_str),
                                block.get("name").and_then(Value::as_str),
                            ) else {
                                continue;
                            };
                            let input = block.get("input").cloned().unwrap_or(Value::Null);
                            out.updates.push(json!({
                                "sessionUpdate": "tool_call",
                                "toolCallId": id,
                                "title": tool_title(name, &input),
                                "kind": tool_kind(name),
                                "status": "in_progress",
                                "rawInput": input,
                            }));
                        }
                        _ => {}
                    }
                }
            }
            Some("user") => {
                for block in blocks(&v) {
                    if block.get("type").and_then(Value::as_str) != Some("tool_result") {
                        continue;
                    }
                    let Some(id) = block.get("tool_use_id").and_then(Value::as_str) else {
                        continue;
                    };
                    let failed = block
                        .get("is_error")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    out.updates.push(json!({
                        "sessionUpdate": "tool_call_update",
                        "toolCallId": id,
                        "status": if failed { "failed" } else { "completed" },
                        "content": result_text(block.get("content")),
                    }));
                }
            }
            Some("result") => out.finished = Some(finished(&v)),
            _ => {}
        }
        out
    }
}

/// The content blocks of an `assistant` or `user` line (`message.content`, an array; a user
/// message whose content is a plain string has none).
fn blocks(v: &Value) -> impl Iterator<Item = &Value> {
    v.get("message")
        .and_then(|m| m.get("content"))
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
}

/// How a `result` line ends the turn. `is_error` is checked first: "If an API error such as a
/// failed sign-in or a rate limit ends the run, `is_error` is `true`. The `subtype` field is
/// still `"success"`" (headless docs, "Get structured output").
fn finished(v: &Value) -> Finished {
    let subtype = v.get("subtype").and_then(Value::as_str).unwrap_or_default();
    let is_error = v.get("is_error").and_then(Value::as_bool).unwrap_or(false);
    if subtype == "error_max_turns" {
        return Finished::Stop("max_turn_requests");
    }
    if is_error || subtype.starts_with("error") {
        let text = v
            .get("result")
            .and_then(Value::as_str)
            .filter(|t| !t.trim().is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| format!("Claude Code ended the turn with {subtype}"));
        return Finished::Failed(text);
    }
    Finished::Stop("end_turn")
}

/// The stdin line that sends `text` to a `--input-format stream-json` process as the person's
/// next message.
pub fn user_line(text: &str) -> String {
    let mut line = json!({
        "type": "user",
        "message": {"role": "user", "content": [{"type": "text", "text": text}]},
        "parent_tool_use_id": null,
    })
    .to_string();
    line.push('\n');
    line
}

#[cfg(test)]
mod tests {
    use super::*;

    // Sample lines written from the documented stream-json shapes (no live binary).
    const INIT: &str = r#"{"type":"system","subtype":"init","session_id":"5a1d2c3e-0000-4000-8000-000000000001","model":"claude-opus-5-6","tools":["Bash","Read","Edit"],"mcp_servers":[{"name":"laelaps","status":"connected"}],"permissionMode":"default"}"#;
    const ASSISTANT: &str = r#"{"type":"assistant","message":{"id":"msg_1","role":"assistant","content":[{"type":"thinking","thinking":"Look at the test first."},{"type":"text","text":"I'll run the tests."},{"type":"tool_use","id":"toolu_01","name":"Bash","input":{"command":"cargo test","description":"Run the tests"}}]},"parent_tool_use_id":null,"session_id":"5a1d2c3e-0000-4000-8000-000000000001"}"#;
    const TOOL_RESULT: &str = r#"{"type":"user","message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"toolu_01","content":"test result: ok. 3 passed","is_error":false}]},"parent_tool_use_id":null,"session_id":"5a1d2c3e-0000-4000-8000-000000000001"}"#;
    const TOOL_FAILED: &str = r#"{"type":"user","message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"toolu_02","content":[{"type":"text","text":"Permission to use Bash has been denied."}],"is_error":true}]},"session_id":"5a1d2c3e-0000-4000-8000-000000000001"}"#;
    const RESULT: &str = r#"{"type":"result","subtype":"success","is_error":false,"duration_ms":5120,"num_turns":3,"result":"All 3 tests pass.","session_id":"5a1d2c3e-0000-4000-8000-000000000001","total_cost_usd":0.0,"permission_denials":[]}"#;

    #[test]
    fn init_records_the_session_and_maps_to_nothing() {
        let mut m = StreamMapper::new();
        assert_eq!(m.on_line(INIT), Mapped::default());
        assert_eq!(m.session_id(), Some("5a1d2c3e-0000-4000-8000-000000000001"));
    }

    #[test]
    fn an_assistant_message_maps_thinking_text_and_a_tool_call_in_order() {
        let out = StreamMapper::new().on_line(ASSISTANT);
        assert_eq!(out.finished, None);
        let kinds: Vec<&str> = out
            .updates
            .iter()
            .map(|u| u["sessionUpdate"].as_str().unwrap())
            .collect();
        assert_eq!(
            kinds,
            ["agent_thought_chunk", "agent_message_chunk", "tool_call"]
        );
        assert_eq!(out.updates[1]["content"]["text"], "I'll run the tests.");
        let call = &out.updates[2];
        assert_eq!(call["toolCallId"], "toolu_01");
        assert_eq!(call["kind"], "execute");
        assert_eq!(call["status"], "in_progress");
        assert_eq!(call["title"], "Bash: Run the tests");
        assert_eq!(call["rawInput"]["command"], "cargo test");
    }

    #[test]
    fn tool_results_complete_or_fail_their_call() {
        let mut m = StreamMapper::new();
        let ok = m.on_line(TOOL_RESULT);
        assert_eq!(ok.updates.len(), 1);
        assert_eq!(ok.updates[0]["sessionUpdate"], "tool_call_update");
        assert_eq!(ok.updates[0]["status"], "completed");
        assert_eq!(
            ok.updates[0]["content"][0]["content"]["text"],
            "test result: ok. 3 passed"
        );
        let failed = m.on_line(TOOL_FAILED);
        assert_eq!(failed.updates[0]["toolCallId"], "toolu_02");
        assert_eq!(failed.updates[0]["status"], "failed");
    }

    #[test]
    fn the_result_line_ends_the_turn() {
        let mut m = StreamMapper::new();
        assert_eq!(m.on_line(RESULT).finished, Some(Finished::Stop("end_turn")));
        let max =
            r#"{"type":"result","subtype":"error_max_turns","is_error":false,"session_id":"s"}"#;
        assert_eq!(
            m.on_line(max).finished,
            Some(Finished::Stop("max_turn_requests"))
        );
        // An API error keeps subtype success and sets is_error (headless docs).
        let auth = r#"{"type":"result","subtype":"success","is_error":true,"result":"Invalid API key · Please run /login","session_id":"s"}"#;
        assert_eq!(
            m.on_line(auth).finished,
            Some(Finished::Failed(
                "Invalid API key · Please run /login".into()
            ))
        );
        let exec = r#"{"type":"result","subtype":"error_during_execution","is_error":true,"session_id":"s"}"#;
        assert!(matches!(
            m.on_line(exec).finished,
            Some(Finished::Failed(_))
        ));
    }

    #[test]
    fn other_lines_map_to_nothing() {
        let mut m = StreamMapper::new();
        for line in [
            "not json",
            r#"{"type":"system","subtype":"api_retry","attempt":1,"max_retries":10,"retry_delay_ms":500,"error_status":529,"error":"overloaded","uuid":"u","session_id":"s"}"#,
            r#"{"type":"stream_event","event":{"type":"content_block_delta"}}"#,
            r#"{"type":"user","message":{"role":"user","content":"a plain prompt"}}"#,
        ] {
            assert_eq!(m.on_line(line), Mapped::default(), "{line}");
        }
    }

    #[test]
    fn titles_and_kinds() {
        assert_eq!(
            tool_title("Read", &json!({"file_path": "/workspace/a.rs"})),
            "Read: /workspace/a.rs"
        );
        assert_eq!(
            tool_title("Bash", &json!({"command": "ls\nrm -rf x"})),
            "Bash: ls"
        );
        assert_eq!(tool_title("Mystery", &json!({})), "Mystery");
        assert_eq!(tool_kind("Edit"), "edit");
        assert_eq!(tool_kind("Grep"), "search");
        assert_eq!(tool_kind("mcp__x__y"), "other");
    }

    #[test]
    fn a_prompt_becomes_one_user_line() {
        let line = user_line("fix the bug\nplease");
        assert!(line.ends_with('\n') && line.matches('\n').count() == 1);
        let v: Value = serde_json::from_str(line.trim_end()).unwrap();
        assert_eq!(v["type"], "user");
        assert_eq!(v["message"]["content"][0]["text"], "fix the bug\nplease");
    }
}
