//! What a person picked for a thread's session while it ran (`POST /session`, TASK-002), kept here
//! as well as by its runner: a cloud workspace whose container was lost starts a runner with an
//! empty disk, and a task that was made to ask must not come back answering for itself.

use protocol::tunnel::{Command, SessionConfigChange};
use protocol::turn_event::format_timestamp;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{SessionBody, ThreadCore};
use crate::threads::{ApiError, ThreadStore};

const PICKED: &str = "picked";
/// The permission modes a `dispatch` can ask for (tunnel.md §3.5). A runner takes any other word
/// for its own mode, which may be looser.
const DISPATCHED: [&str; 4] = ["plan", "default", "acceptEdits", "bypassPermissions"];

#[derive(Debug, Default, Serialize, Deserialize)]
struct Picked {
    mode: Option<String>,
    /// By option id, the last pick of each.
    options: Vec<(String, Value)>,
}

impl<S: ThreadStore> ThreadCore<S> {
    /// Remembers what an accepted `POST /session` asked for.
    pub(super) fn keep_pick(&mut self, body: &SessionBody) -> Result<(), ApiError> {
        let mut picked = self.picked()?;
        if let Some(mode) = &body.mode_id {
            picked.mode = Some(mode.clone());
        }
        if let Some(config) = &body.config {
            picked.options.retain(|(id, _)| *id != config.id);
            picked
                .options
                .push((config.id.clone(), config.value.clone()));
        }
        Ok(self.store.put_meta(PICKED, &json!(picked))?)
    }

    fn picked(&self) -> Result<Picked, ApiError> {
        let kept = self.store.get_meta(PICKED)?;
        Ok(kept
            .and_then(|value| serde_json::from_value(value).ok())
            .unwrap_or_default())
    }

    /// The permission mode of a session that is opened again: the picked one, else `created`. A
    /// picked mode of the agent's own is asked in `default` until [`Self::pick_again`] sets it.
    pub(super) fn mode_again(&self, created: &str) -> Result<String, ApiError> {
        Ok(match self.picked()?.mode {
            Some(mode) if DISPATCHED.contains(&mode.as_str()) => mode,
            Some(_) => "default".to_owned(),
            None => created.to_owned(),
        })
    }

    /// Queues what else was picked, behind the `dispatch` that opens the session again. An option
    /// the agent no longer has is refused by the runner and changes nothing.
    pub(super) fn pick_again(&mut self, now_ms: u64) -> Result<(), ApiError> {
        let picked = self.picked()?;
        let own = picked
            .mode
            .filter(|mode| !DISPATCHED.contains(&mode.as_str()));
        let modes = own.into_iter().map(|mode| (Some(mode), None));
        let options = picked
            .options
            .into_iter()
            .map(|(id, value)| (None, Some(SessionConfigChange { id, value })));
        for (mode_id, config) in modes.chain(options).collect::<Vec<_>>() {
            let command = Command::SessionConfig {
                thread_id: self.thread_id.clone(),
                mode_id,
                config,
            };
            let key = self.new_id("pick", now_ms)?;
            self.store
                .queue_command(&key, &format_timestamp(now_ms), &command)?;
        }
        Ok(())
    }
}
