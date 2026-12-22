//! Claude Code's approvals in a Laelaps task (M4-008c): `sm claude-approve --socket <path>` is the
//! MCP server behind `--permission-prompt-tool mcp__laelaps__approve`.
//!
//! Claude Code calls the tool when a tool call needs approval and nothing else approved it (CLI
//! reference, `--permission-prompt-tool`). This server holds no state and decides nothing: it
//! hands the call's input to the `sm claude-acp` adapter that started this `claude`, over a unix
//! socket only that adapter listens on (0700 directory), and returns the adapter's answer, which
//! is the hub's: "Return one text block whose text is `{"behavior": "allow"}` or `{"behavior":
//! "deny", "message": "<reason>"}`" (code.claude.com/docs/en/errors, "Permission prompt tool
//! returned an invalid result"). No `structuredContent` is returned. If the adapter cannot be
//! reached, the answer is a deny.
//!
//! MCP over stdio is newline-delimited JSON-RPC: `initialize`, `tools/list` (one tool) and
//! `tools/call`; notifications are read and ignored.

use std::io::{BufRead, BufReader, Write};
use std::path::Path;

use serde_json::{Value, json};

/// The tool's name on the [`super::APPROVE_SERVER`] server.
pub const TOOL_NAME: &str = "approve";

/// A deny with `message`, as the text Claude Code reads.
pub fn deny(message: &str) -> String {
    json!({"behavior": "deny", "message": message}).to_string()
}

/// An allow that keeps the input as Claude asked for it.
pub fn allow(input: &Value) -> String {
    json!({"behavior": "allow", "updatedInput": input}).to_string()
}

/// The tool's `tools/list` entry.
fn tool() -> Value {
    json!({
        "name": TOOL_NAME,
        "description": "Asks the person who owns this Laelaps task to approve a tool call.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "tool_name": {"type": "string"},
                "input": {"type": "object"},
                "tool_use_id": {"type": "string"},
            },
            "required": ["tool_name", "input"],
        },
    })
}

/// The answer to one JSON-RPC request; `ask` turns a tool call's arguments into the answer text.
/// `None` for a notification.
pub fn handle(message: &Value, ask: &mut impl FnMut(&Value) -> String) -> Option<Value> {
    let id = message.get("id")?.clone();
    let method = message
        .get("method")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let result = match method {
        "initialize" => {
            let version = message
                .pointer("/params/protocolVersion")
                .cloned()
                .unwrap_or_else(|| json!("2025-06-18"));
            json!({
                "protocolVersion": version,
                "capabilities": {"tools": {}},
                "serverInfo": {"name": super::APPROVE_SERVER, "version": env!("CARGO_PKG_VERSION")},
            })
        }
        "ping" => json!({}),
        "tools/list" => json!({"tools": [tool()]}),
        "tools/call" => {
            let name = message.pointer("/params/name").and_then(Value::as_str);
            let text = if name == Some(TOOL_NAME) {
                let args = message
                    .pointer("/params/arguments")
                    .cloned()
                    .unwrap_or(Value::Null);
                ask(&args)
            } else {
                deny("unknown approval tool")
            };
            json!({"content": [{"type": "text", "text": text}]})
        }
        _ => {
            return Some(json!({
                "jsonrpc": "2.0",
                "id": id,
                "error": {"code": -32601, "message": format!("method not found: {method}")},
            }));
        }
    };
    Some(json!({"jsonrpc": "2.0", "id": id, "result": result}))
}

/// Asks the adapter on `socket`: one JSON line out (the tool call's arguments), one answer line
/// back. A deny when the adapter cannot be reached or answers nothing usable.
pub fn ask_adapter(socket: &Path, args: &Value) -> String {
    let attempt = || -> std::io::Result<String> {
        let mut stream = std::os::unix::net::UnixStream::connect(socket)?;
        let mut line = args.to_string();
        line.push('\n');
        stream.write_all(line.as_bytes())?;
        let mut answer = String::new();
        BufReader::new(stream).read_line(&mut answer)?;
        Ok(answer.trim().to_owned())
    };
    match attempt() {
        Ok(answer)
            if serde_json::from_str::<Value>(&answer)
                .ok()
                .and_then(|v| v.get("behavior").cloned())
                .is_some() =>
        {
            answer
        }
        _ => deny("Laelaps could not ask for approval, so this call was denied."),
    }
}

/// `sm claude-approve --socket <path>`: serves MCP on stdin and stdout until stdin closes.
pub fn serve(socket: &Path) -> anyhow::Result<()> {
    let stdin = std::io::stdin().lock();
    let mut stdout = std::io::stdout().lock();
    let mut ask = |args: &Value| ask_adapter(socket, args);
    for line in stdin.lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        let Ok(message) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        if let Some(reply) = handle(&message, &mut ask) {
            writeln!(stdout, "{reply}")?;
            stdout.flush()?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_one_tool_and_answers_calls_with_one_text_block() {
        let mut asked = Vec::new();
        let mut ask = |args: &Value| {
            asked.push(args.clone());
            allow(&args["input"])
        };
        let init = handle(
            &json!({"jsonrpc":"2.0","id":0,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"claude-code"}}}),
            &mut ask,
        )
        .unwrap();
        assert_eq!(init["result"]["protocolVersion"], "2025-06-18");
        assert!(
            handle(
                &json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
                &mut ask
            )
            .is_none()
        );
        let list = handle(
            &json!({"jsonrpc":"2.0","id":1,"method":"tools/list"}),
            &mut ask,
        )
        .unwrap();
        assert_eq!(list["result"]["tools"][0]["name"], TOOL_NAME);
        let call = handle(
            &json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"approve","arguments":{"tool_name":"Bash","input":{"command":"cargo test"},"tool_use_id":"toolu_1"}}}),
            &mut ask,
        )
        .unwrap();
        let content = call["result"]["content"].as_array().unwrap();
        assert_eq!(content.len(), 1);
        assert_eq!(content[0]["type"], "text");
        assert!(call["result"].get("structuredContent").is_none());
        let answer: Value = serde_json::from_str(content[0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(
            answer,
            json!({"behavior":"allow","updatedInput":{"command":"cargo test"}})
        );
        assert_eq!(asked[0]["tool_name"], "Bash");
    }

    #[test]
    fn an_unreachable_adapter_is_a_deny() {
        let dir = tempfile::tempdir().unwrap();
        let answer: Value =
            serde_json::from_str(&ask_adapter(&dir.path().join("none.sock"), &json!({}))).unwrap();
        assert_eq!(answer["behavior"], "deny");
    }

    #[test]
    fn the_adapter_answer_is_passed_through() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.sock");
        let listener = std::os::unix::net::UnixListener::bind(&path).unwrap();
        let server = std::thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            let args: Value = serde_json::from_str(&line).unwrap();
            assert_eq!(args["tool_name"], "Edit");
            let mut stream = stream;
            writeln!(stream, "{}", deny("No")).unwrap();
        });
        let answer = ask_adapter(&path, &json!({"tool_name":"Edit","input":{}}));
        server.join().unwrap();
        assert_eq!(answer, deny("No"));
    }
}
