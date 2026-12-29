//! A waiting message handed to the agent in the middle of its task (step 3, piece 34).
//!
//! The message stays a pending task all along: `steer` (tunnel.md §3.5) only offers it to the
//! agent that works. The thread takes it off the queue when the agent has it
//! (`Custom{steer_delivered}`, which always comes before the end of the task), and only then. On a
//! refusal, or when the task ends without a word, the message waits for its turn as it did before.
//! So the agent reads it once: as a steer, or as a prompt of its own.
//!
//! What was offered is a meta entry per pending task, back to `true` with the answer. Only a message
//! that came with `now` has one: a caller that says nothing of `now` (an A2A agent, an AG-UI run)
//! follows its `task_id`, and a message the agent takes has no run of its own.

use protocol::tunnel::{Actor, Command, ContentPart};
use protocol::turn_event::{
    Custom, PatchOp, PatchOpKind, StateDelta, StateScope, format_timestamp,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{PromptBody, Reply, ThreadCore};
use crate::threads::redact::redact_parts;
use crate::threads::{ApiError, TaskRecord, TaskStatus, ThreadStore};

/// Meta key: the running task whose agent takes no message while it works.
const TAKES_NONE: &str = "steer_takes_none";

/// A pending message on its way to the agent.
#[derive(Debug, Serialize, Deserialize)]
struct Offer {
    /// The idempotency key of its `steer` command, which a refusal names.
    command: String,
    /// The running task it was offered to.
    into: String,
}

fn offer_key(task_id: &str) -> String {
    format!("steer:{task_id}")
}

/// A message an agent can take while it works: words alone. A `/command` is a turn of its own.
fn fits(parts: &[ContentPart]) -> bool {
    let words = parts.iter().all(|part| match part {
        ContentPart::Text { text } => !text.trim_start().starts_with('/'),
        ContentPart::File { .. } => false,
    });
    words
        && parts
            .iter()
            .any(|part| matches!(part, ContentPart::Text { text } if !text.trim().is_empty()))
}

impl<S: ThreadStore> ThreadCore<S> {
    /// `POST /prompts` with `now`: [`ThreadCore::submit_prompt`] for a message that may be sent to
    /// the agent while it waits. With `true` it is offered at once, unless an earlier one still
    /// waits its turn (the agent reads them in order) or this agent takes none.
    pub fn submit_prompt_now(
        &mut self,
        actor: &Actor,
        idempotency_key: &str,
        body: PromptBody,
        now: bool,
        now_ms: u64,
    ) -> Result<Reply, ApiError> {
        // First, so that the queue says it from the start.
        if let Some(task_id) = &body.task_id {
            let key = offer_key(task_id);
            if self.store.get_meta(&key)?.is_none() && fits(&body.parts) {
                self.store.put_meta(&key, &json!(true))?;
            }
        }
        let mut reply = self.submit_prompt(actor, idempotency_key, body, now_ms)?;
        if !now || reply.body["status"] != "pending" {
            return Ok(reply);
        }
        let task_id = reply.body["task_id"].as_str().unwrap_or_default();
        let Some(running) = self.takes_a_message()? else {
            return Ok(reply);
        };
        if self.store.get_meta(TAKES_NONE)? == Some(json!(running.task_id)) {
            return Ok(reply);
        }
        let mut mine = None;
        for task in self.store.tasks_with_status(TaskStatus::Pending)? {
            if task.task_id == task_id {
                mine = Some(task);
                break;
            }
            if self.offer(&task.task_id)?.is_none() {
                return Ok(reply);
            }
        }
        if let Some(task) = mine.filter(|task| fits(&task.parts)) {
            self.offer_to(&task, &running, now_ms)?;
            reply.body["sending"] = json!(true);
        }
        Ok(reply)
    }

    /// `POST /pending/{task_id}/now`: offers a waiting message to the agent now, whatever waits
    /// before it. 202, also when it is on its way already.
    pub fn send_pending_now(&mut self, task_id: &str, now_ms: u64) -> Result<Reply, ApiError> {
        let task = self
            .store
            .get_task(task_id)?
            .ok_or_else(|| ApiError::not_found(format!("no task {task_id}")))?;
        let sending = Reply::new(202, json!({ "task_id": task_id, "status": "sending" }));
        if task.status != TaskStatus::Pending {
            return Err(ApiError::new(
                409,
                "task_started",
                format!("task {task_id} does not wait any more"),
            ));
        }
        if self.offer(task_id)?.is_some() {
            return Ok(sending);
        }
        if !self.may_go_now(task_id)? {
            return Err(ApiError::invalid_request(
                "only a message of words, sent with `now`, can reach the agent while it works",
            ));
        }
        let Some(running) = self.takes_a_message()? else {
            return Err(ApiError::new(
                409,
                "not_working",
                "the agent is not working on anything that could take it",
            ));
        };
        self.offer_to(&task, &running, now_ms)?;
        Ok(sending)
    }

    /// How `task` stands in `/pending_tasks`: `sending` while it is on its way to the agent, `now`
    /// when a person may send it there.
    pub(super) fn pending_entry(&self, task: &TaskRecord) -> Result<Value, ApiError> {
        let mut entry =
            json!({ "task_id": task.task_id, "preview": task.preview, "author": task.author });
        if self.is_offered(&task.task_id)? {
            entry["sending"] = json!(true);
        } else if self.may_go_now(&task.task_id)? {
            entry["now"] = json!(true);
        }
        Ok(entry)
    }

    fn may_go_now(&self, task_id: &str) -> Result<bool, ApiError> {
        let kept = self.store.get_meta(&offer_key(task_id))?;
        Ok(kept.is_some_and(|value| !value.is_null()))
    }

    /// Whether a pending message is on its way to the agent.
    pub(super) fn is_offered(&self, task_id: &str) -> Result<bool, ApiError> {
        Ok(self.offer(task_id)?.is_some())
    }

    /// The task the agent works on, unless it is being stopped.
    fn takes_a_message(&self) -> Result<Option<TaskRecord>, ApiError> {
        let running = self.store.tasks_with_status(TaskStatus::Running)?;
        Ok(running
            .into_iter()
            .next()
            .filter(|task| !task.cancel_requested))
    }

    fn offer(&self, task_id: &str) -> Result<Option<Offer>, ApiError> {
        let kept = self.store.get_meta(&offer_key(task_id))?;
        Ok(kept.and_then(|value| serde_json::from_value(value).ok()))
    }

    fn offer_to(
        &mut self,
        task: &TaskRecord,
        running: &TaskRecord,
        now_ms: u64,
    ) -> Result<(), ApiError> {
        let offer = Offer {
            command: self.new_id("steer", now_ms)?,
            into: running.task_id.clone(),
        };
        let command = Command::Steer {
            thread_id: self.thread_id.clone(),
            task_id: running.task_id.clone(),
            message_id: task.message_id.clone(),
            parts: task.parts.clone(),
            author: task.author.clone(),
        };
        self.store
            .queue_command(&offer.command, &format_timestamp(now_ms), &command)?;
        self.store
            .put_meta(&offer_key(&task.task_id), &json!(offer))?;
        self.tell_pending(std::slice::from_ref(task), now_ms)
    }

    /// Drops the offer of `task`: it waits for its turn again, or is over.
    fn drop_offer(&mut self, task_id: &str) -> Result<(), ApiError> {
        Ok(self.store.put_meta(&offer_key(task_id), &json!(true))?)
    }

    /// Follows the answers to offers: the runner's word that the agent has a message, and the
    /// Machine DO's that a `steer` command was refused.
    pub(super) fn observe_steer(&mut self, custom: &Custom, now_ms: u64) -> Result<(), ApiError> {
        let said = |key: &str| custom.value.get(key).and_then(Value::as_str);
        let pending = || self.store.tasks_with_status(TaskStatus::Pending);
        match custom.name.as_str() {
            Custom::STEER_DELIVERED => {
                let message = said("message_id").unwrap_or_default();
                let found = pending()?.into_iter().find(|t| t.message_id == message);
                let Some(task) = found else {
                    return Ok(());
                };
                let key = offer_key(&task.task_id);
                self.store.put_meta(&key, &Value::Null)?;
                self.store.put_task(&TaskRecord {
                    status: TaskStatus::Finished,
                    // Like a started task, it keeps no raw words (M2-008g).
                    parts: redact_parts(&task.parts),
                    ..task.clone()
                })?;
                self.emit_pending_removed(&task.task_id, now_ms)
            }
            Custom::STEER_REFUSED => {
                let command = said("command").unwrap_or_default().to_owned();
                let unable = said("code") == Some("unsupported");
                for task in pending()? {
                    let Some(offer) = self.offer(&task.task_id)? else {
                        continue;
                    };
                    if offer.command != command {
                        continue;
                    }
                    if unable {
                        self.store.put_meta(TAKES_NONE, &json!(offer.into))?;
                    }
                    self.drop_offer(&task.task_id)?;
                    return self.tell_pending(&[task], now_ms);
                }
                Ok(())
            }
            _ => Ok(()),
        }
    }

    /// The running task ended: what was offered to it and not taken was not read, so it waits for
    /// its turn.
    pub(super) fn end_offers(&mut self, now_ms: u64) -> Result<(), ApiError> {
        let mut back = Vec::new();
        for task in self.store.tasks_with_status(TaskStatus::Pending)? {
            if self.offer(&task.task_id)?.is_some() {
                self.drop_offer(&task.task_id)?;
                back.push(task);
            }
        }
        self.tell_pending(&back, now_ms)
    }

    /// Says again how `tasks` wait, in the thread's `/pending_tasks`.
    fn tell_pending(&mut self, tasks: &[TaskRecord], now_ms: u64) -> Result<(), ApiError> {
        let state = self.store.state_at(StateScope::Thread, self.head)?;
        let listed = state
            .as_ref()
            .and_then(|state| state["pending_tasks"].as_array().cloned())
            .unwrap_or_default();
        let mut patch = Vec::new();
        for task in tasks {
            let at = listed.iter().position(|p| p["task_id"] == task.task_id);
            if let Some(at) = at {
                patch.push(PatchOp {
                    op: PatchOpKind::Replace,
                    path: format!("/pending_tasks/{at}"),
                    from: None,
                    value: Some(self.pending_entry(task)?),
                });
            }
        }
        if patch.is_empty() {
            return Ok(());
        }
        let scope = StateScope::Thread;
        self.append_thread_event(StateDelta { scope, patch }, now_ms)
    }
}
