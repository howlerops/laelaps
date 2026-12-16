//! Ships the runner's local audit log up the tunnel (tunnel.md §3.6c). `audit.jsonl` stays the
//! record of last resort; each line past the cursor in `audit.sent` becomes one `audit` frame in
//! the durable outbox, so an entry made offline, before the tunnel started or by another `sm`
//! command (`sm trust`) reaches the hub once the tunnel is up. The cursor moves only after the
//! frames are in the outbox: a crash between the two can send an entry twice, never lose it.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use protocol::tunnel::{AUDIT_ACTIONS, MAX_AUDIT_DETAIL_BYTES};
use serde_json::{Map, Value, json};

use super::TunnelSink;

const LOG: &str = "audit.jsonl";
const CURSOR: &str = "audit.sent";

/// How often [`ship`] looks for new entries.
pub const SHIP_EVERY: Duration = Duration::from_secs(2);

/// Ships new entries every `every` until the tunnel client stops.
pub async fn ship(state_dir: PathBuf, sink: TunnelSink, every: Duration) {
    loop {
        if let Err(error) = ship_once(&state_dir, &sink) {
            if sink.is_closed() {
                return;
            }
            tracing::warn!("audit entries not sent yet: {error}");
        }
        if sink.is_closed() {
            return;
        }
        tokio::time::sleep(every).await;
    }
}

/// Queues the entries written since the last call; returns how many. A line that does not parse
/// or names an action the hub does not take is skipped (it stays in the local file).
pub fn ship_once(state_dir: &Path, sink: &TunnelSink) -> Result<usize, String> {
    let log = state_dir.join(LOG);
    let cursor_file = state_dir.join(CURSOR);
    let text = match fs::read(&log) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(0),
        Err(error) => return Err(format!("{}: {error}", log.display())),
    };
    let mut cursor: usize = fs::read_to_string(&cursor_file)
        .ok()
        .and_then(|text| text.trim().parse().ok())
        .unwrap_or(0);
    if cursor > text.len() {
        // The log was replaced: start again from its top.
        cursor = 0;
    }
    // Only whole lines: a line being written stays for the next call.
    let Some(end) = text[cursor..].iter().rposition(|byte| *byte == b'\n') else {
        return Ok(0);
    };
    let end = cursor + end + 1;
    let mut bodies = Vec::new();
    for line in text[cursor..end].split(|byte| *byte == b'\n') {
        if let Some(body) = frame_body(line) {
            bodies.push(body);
        }
    }
    let shipped = bodies.len();
    if !bodies.is_empty() {
        sink.enqueue_audit(bodies)
            .map_err(|error| error.to_string())?;
    }
    write_cursor(&cursor_file, end)
        .map_err(|error| format!("{}: {error}", cursor_file.display()))?;
    Ok(shipped)
}

/// The `audit` frame body (without `seq` and `event_id`) for one log line.
fn frame_body(line: &[u8]) -> Option<Value> {
    let Ok(Value::Object(mut fields)) = serde_json::from_slice::<Value>(line) else {
        return None;
    };
    let action = fields.remove("event")?.as_str()?.to_owned();
    if !AUDIT_ACTIONS.contains(&action.as_str()) {
        return None;
    }
    // A line without its time is skipped like any other bad line.
    let at = fields.remove("at")?.as_str()?.to_owned();
    let thread_id = fields
        .get("thread_id")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let mut detail = Value::Object(fields);
    if serde_json::to_vec(&detail).map_or(usize::MAX, |bytes| bytes.len()) > MAX_AUDIT_DETAIL_BYTES
    {
        let mut cut = Map::new();
        cut.insert("truncated".to_owned(), json!(true));
        detail = Value::Object(cut);
    }
    let mut body = json!({ "t": "audit", "action": action, "at": at, "detail": detail });
    if let Some(thread_id) = thread_id {
        body["thread_id"] = json!(thread_id);
    }
    Some(body)
}

fn write_cursor(file: &Path, offset: usize) -> std::io::Result<()> {
    let temp = file.with_extension("sent.tmp");
    fs::write(&temp, offset.to_string())?;
    fs::rename(&temp, file)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_log_line_becomes_an_audit_frame_body() {
        let body = frame_body(
            br#"{"dir":"/src","thread_id":"th_1","at":"2026-12-16T05:20:01.123Z","event":"dispatch_refused"}"#,
        )
        .expect("body");
        assert_eq!(body["action"], "dispatch_refused");
        assert_eq!(body["at"], "2026-12-16T05:20:01.123Z");
        assert_eq!(body["thread_id"], "th_1");
        assert_eq!(body["detail"], json!({"dir": "/src", "thread_id": "th_1"}));
        assert!(frame_body(br#"{"event":"lunch","at":"x"}"#).is_none());
        assert!(frame_body(br#"{"event":"connect_open"}"#).is_none());
        assert!(frame_body(b"not json").is_none());
        let big = format!(
            r#"{{"event":"connect_open","at":"2026-12-16T05:20:01.123Z","line":"{}"}}"#,
            "x".repeat(MAX_AUDIT_DETAIL_BYTES)
        );
        assert_eq!(
            frame_body(big.as_bytes()).expect("body")["detail"],
            json!({"truncated": true})
        );
    }
}
