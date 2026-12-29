//! Small value types shared by tunnel frames and commands (§3.4, §3.5).

use serde::{Deserialize, Serialize};

/// Who produced an action: a user on a device, a policy, the system, or an agent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActorKind {
    User,
    Policy,
    System,
    Agent,
}

/// An actor as carried in `author` and `resolved_by` (same shape as turn-event.md §4.1).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Actor {
    pub kind: ActorKind,
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device_id: Option<String>,
}

/// One message part: text, or a file the hub has made reachable by https URL.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum ContentPart {
    Text {
        text: String,
    },
    File {
        name: String,
        mime_type: String,
        url: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        size: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        sha256: Option<String>,
    },
}

/// How every note that the hub adds to a message's parts starts (Dec 29): the shared context, an
/// idea's page, the earlier turns of a lost conversation. The runner tells them from the person's
/// own words by it (`ContentPart::is_note`), so a message that only starts with `[` is still theirs.
pub const NOTE_MARK: &str = "[Added by Laelaps: ";

impl ContentPart {
    /// Whether `text` is a note Laelaps added ([`NOTE_MARK`]), not the person's own words.
    pub fn is_note(text: &str) -> bool {
        text.starts_with(NOTE_MARK)
    }

    /// Puts a note of the runner's (an issue's text, a restore note) before the person's words, but
    /// after a leading slash command: agents run `/init` only when the prompt starts with it, so the
    /// command stays first and the note follows it (M7-012e).
    pub fn insert_note(parts: &mut Vec<ContentPart>, text: String) {
        let command_first = matches!(
            parts.first(),
            Some(ContentPart::Text { text }) if text.trim_start().starts_with('/')
        );
        parts.insert(usize::from(command_first), ContentPart::Text { text });
    }
}

/// The answer to an interrupt, carried by an `approval` command (§3.5, SPEC-002a): the
/// `InterruptResolved.outcome` union of turn-event.md §4.5 minus `expired` (expiry is decided
/// by the runner and never sent down).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum Outcome {
    /// An option the user picked (ACP `RequestPermissionOutcome::Selected`).
    Selected { option_id: String },
    /// A filled form (elicitation `accept`).
    Submitted { data: serde_json::Value },
    /// A form or auth interrupt that was declined (elicitation `decline`).
    Declined,
    /// Cancelled (ACP `Cancelled` / elicitation `cancel`).
    Cancelled,
}

/// Workspace reference. `thread_open` carries `branch`; `dispatch` carries `spawn`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Workspace {
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spawn: Option<String>,
}

#[cfg(test)]
mod note_tests {
    use super::ContentPart;

    fn texts(parts: &[ContentPart]) -> Vec<&str> {
        parts
            .iter()
            .map(|p| match p {
                ContentPart::Text { text } => text.as_str(),
                ContentPart::File { name, .. } => name.as_str(),
            })
            .collect()
    }

    #[test]
    fn a_note_goes_first_unless_the_words_start_with_a_command() {
        let mut plain = vec![ContentPart::Text {
            text: "Fix it".into(),
        }];
        ContentPart::insert_note(&mut plain, "note".into());
        assert_eq!(texts(&plain), ["note", "Fix it"]);

        let mut command = vec![ContentPart::Text {
            text: " /init".into(),
        }];
        ContentPart::insert_note(&mut command, "note".into());
        assert_eq!(texts(&command), [" /init", "note"]);

        let mut later = vec![ContentPart::Text {
            text: "Just do a simple /init".into(),
        }];
        ContentPart::insert_note(&mut later, "note".into());
        assert_eq!(texts(&later), ["note", "Just do a simple /init"]);

        let mut empty = Vec::new();
        ContentPart::insert_note(&mut empty, "note".into());
        assert_eq!(texts(&empty), ["note"]);
    }
}
