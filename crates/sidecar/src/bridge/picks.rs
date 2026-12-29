//! What a person picked for a thread's session while it ran (step 3, piece 32): its permission
//! mode and its config options (the model, the effort).
//!
//! **No questions** ([`NO_QUESTIONS`]) is the bridge's own mode: the agent stays in its default,
//! so it asks, and the bridge answers (see `permission::auto_answer`). A pick turns that on and
//! off for the running session, so the session state clients read says `bypassPermissions` while
//! the bridge answers, whatever mode the agent itself reports.
//!
//! **Kept.** Picks go to [`Config::picks_file`](super::Config::picks_file) before the agent is
//! asked, and each session the bridge attaches later (after a restart or a wake) is put in them
//! again, because an agent may forget them with its process. A workspace that was made to ask
//! again never comes back answering for itself.
//!
//! **An agent with its own mode names** has none called `default`. The mode its session began in is
//! kept as well, so that a person can always go back to it.

use std::io;
use std::path::Path;

use protocol::acp::{NewSessionResponse, SessionConfigOption, SessionMode, SessionModeState};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// The mode in which the bridge answers the agent's permission questions itself.
pub const NO_QUESTIONS: &str = "bypassPermissions";
/// The mode an agent asks in.
pub const ASKS: &str = "default";

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Picks {
    /// The session mode, when one was picked.
    pub mode: Option<String>,
    /// The mode the thread's agent began in, when it has no mode called [`ASKS`] (OpenCode's
    /// `build`). It is the one to come back to, whatever the machine allows by name.
    pub home: Option<String>,
    /// Config options by id with their value, oldest pick first.
    pub options: Vec<(String, Value)>,
}

impl Picks {
    /// The picks kept in `file`; `None` when there are none (or none that read).
    pub fn load(file: &Path) -> Option<Self> {
        serde_json::from_slice(&std::fs::read(file).ok()?).ok()
    }

    pub fn save(&self, file: &Path) -> io::Result<()> {
        // Whole or not at all: a half-written file would read as no picks.
        let part = file.with_extension("part");
        std::fs::write(&part, serde_json::to_vec(self)?)?;
        std::fs::rename(&part, file)
    }

    pub(super) fn set_option(&mut self, id: &str, value: Value) {
        self.options.retain(|(known, _)| known != id);
        self.options.push((id.to_owned(), value));
    }
}

/// Whether `option` is the session mode told as a config option (ACP's `mode` category). An agent
/// that lists its modes as well (Teumi) has the same choice twice.
pub(super) fn is_mode(option: &SessionConfigOption) -> bool {
    let told = serde_json::to_value(option).unwrap_or(Value::Null);
    told["category"] == "mode" || told["id"] == "mode"
}

/// Makes `modes` what a client may pick here: the ones `allowed` lets through (and the current
/// one), with [`NO_QUESTIONS`] as the current one while the bridge answers.
pub(super) fn show_modes(
    modes: &mut SessionModeState,
    allowed: impl Fn(&str) -> bool,
    answers: bool,
) {
    let current = modes.current_mode_id.clone();
    modes
        .available_modes
        .retain(|mode| mode.id == current || allowed(&mode.id.0));
    if answers {
        if !modes
            .available_modes
            .iter()
            .any(|mode| &*mode.id.0 == NO_QUESTIONS)
        {
            modes
                .available_modes
                .push(SessionMode::new(NO_QUESTIONS, "Skip approvals"));
        }
        modes.current_mode_id = NO_QUESTIONS.into();
    }
}

/// [`show_modes`] for the answer to `session/new`, `session/resume` or `session/load`. An agent
/// with no modes gets the bridge's own two while the bridge answers: with questions and without.
pub(super) fn show_session(
    response: &mut NewSessionResponse,
    allowed: impl Fn(&str) -> bool,
    answers: bool,
) {
    if response.modes.is_none() && answers {
        response.modes = Some(SessionModeState::new(
            ASKS,
            vec![SessionMode::new(ASKS, "Ask for approval")],
        ));
    }
    let Some(modes) = response.modes.as_mut() else {
        return;
    };
    show_modes(modes, allowed, answers);
    if let Some(options) = response.config_options.as_mut() {
        options.retain(|option| !is_mode(option));
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn picks_read_back_and_a_later_pick_of_an_option_takes_its_place_last() {
        let dir = tempfile::tempdir().expect("dir");
        let file = dir.path().join("picks.json");
        assert_eq!(Picks::load(&file), None);
        let mut picks = Picks {
            mode: Some("plan".into()),
            ..Picks::default()
        };
        picks.set_option("effort", json!("low"));
        picks.set_option("model", json!("opus"));
        picks.set_option("effort", json!("high"));
        picks.save(&file).expect("saved");
        let read = Picks::load(&file).expect("read");
        assert_eq!(read, picks);
        assert_eq!(
            read.options,
            [
                ("model".to_owned(), json!("opus")),
                ("effort".to_owned(), json!("high"))
            ]
        );
        std::fs::write(&file, "{").expect("write");
        assert_eq!(Picks::load(&file), None);
    }

    fn ids(modes: &SessionModeState) -> Vec<&str> {
        modes
            .available_modes
            .iter()
            .map(|mode| &*mode.id.0)
            .collect()
    }

    #[test]
    fn only_modes_that_are_allowed_here_are_shown() {
        let all = ["default", "acceptEdits", "plan", "bypassPermissions"];
        let mut modes =
            SessionModeState::new("default", all.map(|id| SessionMode::new(id, id)).to_vec());
        show_modes(&mut modes, |id| matches!(id, "default" | "plan"), false);
        assert_eq!(ids(&modes), ["default", "plan"]);
        assert_eq!(&*modes.current_mode_id.0, "default");
    }

    #[test]
    fn a_session_the_bridge_answers_for_says_so() {
        let mut response = NewSessionResponse::new("s");
        show_session(&mut response, |_| true, false);
        assert_eq!(response.modes, None, "an agent without modes shows none");
        show_session(&mut response, |_| true, true);
        let modes = response.modes.expect("modes");
        assert_eq!(ids(&modes), ["default", "bypassPermissions"]);
        assert_eq!(&*modes.current_mode_id.0, "bypassPermissions");
    }
}
