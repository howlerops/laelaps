//! The note after a wake (Dec 29). A sleep backs up the files, the chats and the agents' state,
//! but not what was running: dev servers, watchers, anything started in the background. Before
//! its sleep backup the Workspace DO writes [`SLEEP_RECORD`] in the runner's state folder: the
//! harness user's program names and the ports it listened on, never a command line (one can hold
//! a key). After the wake the runner reads it once and tells each thread, with its next prompt,
//! what stopped. A wake with no record (a container that stopped on its own, which the DO then
//! woke from older backups, or an image whose DO wrote none) says only that programs stopped.

use std::path::Path;
use std::sync::{Mutex, OnceLock};

use protocol::tunnel::{Command, ContentPart};
use sidecar::bridge::IncomingCommand;

/// In the runner's state folder (`SM_STATE_DIR`, `/home/runner/.sm`), which the sleep backs up.
pub const SLEEP_RECORD: &str = "sleep-programs";
/// At most this many names and ports go in the note.
const MOST: usize = 12;

/// What the sleep record says: lines `program <name>` and `port <number>`.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Stopped {
    pub programs: Vec<String>,
    pub ports: Vec<u16>,
}

/// A program name as `/proc/<pid>/comm` has it: short, and only plain characters.
fn plain(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 32
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-' | b'+'))
}

/// Reads a record. Anything that isn't a plain name or a port is left out.
pub fn parse(text: &str) -> Stopped {
    let mut stopped = Stopped::default();
    for line in text.lines() {
        match line.trim().split_once(' ') {
            Some(("program", name)) if plain(name.trim()) => {
                let name = name.trim().to_owned();
                if !stopped.programs.contains(&name) && stopped.programs.len() < MOST {
                    stopped.programs.push(name);
                }
            }
            Some(("port", port)) => {
                if let Ok(port) = port.trim().parse::<u16>()
                    && port != 0
                    && !stopped.ports.contains(&port)
                    && stopped.ports.len() < MOST
                {
                    stopped.ports.push(port);
                }
            }
            _ => {}
        }
    }
    stopped
}

const TOOLS: &str = "Tools installed in ~/.local don't come back after a sleep either.";

/// The note's text: what stopped, from the record; or, with none, only that programs stopped.
pub fn note(record: Option<&Stopped>) -> String {
    let head =
        "[Laelaps] This workspace was asleep and has just woken up. Files and chats are back";
    match record {
        Some(stopped) if stopped.programs.is_empty() && stopped.ports.is_empty() => {
            format!("{head}, and nothing of yours was running when it went to sleep. {TOOLS}")
        }
        Some(stopped) => {
            let mut what = Vec::new();
            if !stopped.programs.is_empty() {
                what.push(format!("programs {}", stopped.programs.join(", ")));
            }
            if !stopped.ports.is_empty() {
                let ports: Vec<String> = stopped.ports.iter().map(u16::to_string).collect();
                what.push(format!("listening on ports {}", ports.join(", ")));
            }
            format!(
                "{head}, but what was running stopped: {}. Start again whatever you still need. {TOOLS}",
                what.join(", ")
            )
        }
        None => format!(
            "{head}, but any programs that were running stopped, and which ones is not known. Start again whatever you still need. {TOOLS}"
        ),
    }
}

/// The armed note and the threads already told.
pub struct WakeNote {
    text: String,
    told: Mutex<Vec<String>>,
}

impl WakeNote {
    pub fn new(text: String) -> Self {
        Self {
            text,
            told: Mutex::new(Vec::new()),
        }
    }

    /// The note for `thread_id`'s next prompt, once per thread.
    pub fn note_for(&self, thread_id: &str) -> Option<String> {
        let mut told = self
            .told
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if told.iter().any(|t| t == thread_id) {
            return None;
        }
        told.push(thread_id.to_owned());
        Some(self.text.clone())
    }

    /// Adds the note to a `prompt` or `dispatch`.
    pub fn add(&self, command: &mut IncomingCommand) {
        let (thread_id, parts) = match &mut command.command {
            Command::Prompt {
                thread_id, parts, ..
            }
            | Command::Dispatch {
                thread_id, parts, ..
            } => (thread_id.as_str(), parts),
            _ => return,
        };
        if let Some(note) = self.note_for(thread_id) {
            ContentPart::insert_note(parts, note);
        }
    }
}

static ARMED: OnceLock<WakeNote> = OnceLock::new();

/// After a wake (sandbox mode): reads the sleep record once and removes it, so the next wake
/// never takes an old list for current.
pub fn arm(state_dir: &Path) {
    let path = state_dir.join(SLEEP_RECORD);
    let record = std::fs::read_to_string(&path).ok().map(|text| parse(&text));
    let _ = std::fs::remove_file(&path);
    let _ = ARMED.set(WakeNote::new(note(record.as_ref())));
}

/// Adds the wake note to a thread's next prompt, if this runner woke.
pub fn add_note(command: &mut IncomingCommand) {
    if let Some(armed) = ARMED.get() {
        armed.add(command);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_record_gives_names_and_ports_and_nothing_else() {
        let stopped = parse(
            "program node\nprogram vite\nprogram node\nport 5173\nport 0\nport 99999\n\
             program rm -rf /\nprogram $(curl)\nsomething else\nport 3000\n",
        );
        assert_eq!(stopped.programs, ["node", "vite"]);
        assert_eq!(stopped.ports, [5173, 3000]);
        let text = note(Some(&stopped));
        assert!(text.contains("programs node, vite, listening on ports 5173, 3000"));
        assert!(text.contains("~/.local"));
    }

    #[test]
    fn no_record_never_names_an_old_list() {
        let text = note(None);
        assert!(text.contains("which ones is not known"));
        assert!(!text.contains("stopped:"));
        let idle = note(Some(&Stopped::default()));
        assert!(idle.contains("nothing of yours was running"));
    }

    #[test]
    fn the_record_is_read_once_and_removed() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(SLEEP_RECORD), "program node\n").unwrap();
        let record = std::fs::read_to_string(dir.path().join(SLEEP_RECORD))
            .ok()
            .map(|t| parse(&t));
        assert_eq!(record.unwrap().programs, ["node"]);
        arm(dir.path());
        assert!(!dir.path().join(SLEEP_RECORD).exists());
    }

    #[test]
    fn each_thread_hears_it_once() {
        let armed = WakeNote::new("woke".into());
        assert_eq!(armed.note_for("th_1").as_deref(), Some("woke"));
        assert_eq!(armed.note_for("th_1"), None);
        assert_eq!(armed.note_for("th_2").as_deref(), Some("woke"));
    }
}
