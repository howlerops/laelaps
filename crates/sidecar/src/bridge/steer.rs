//! `steer` (tunnel.md §3.5): one more message for an agent that works on a task.
//!
//! The person must never lose a message, nor have the agent read it twice. So every steer gets
//! exactly one answer: `Custom{steer_delivered}` once the agent has the message, always before the
//! end of its task, or `command_result` when it does not and the message waits for its turn as if
//! it had not been sent. The agent answers when it knows, which may be long after the call,
//! so the bridge goes on meanwhile.

use std::future::{Future, poll_fn};
use std::pin::Pin;
use std::task::Poll;
use std::time::Duration;

use protocol::acp::ContentBlock;
use protocol::tunnel::{Actor, CommandErrorCode, ContentPart};
use protocol::turn_event::{Custom, Envelope, MAX_ENVELOPE_BYTES};
use serde_json::{Map, Value, json};

use super::io::{CommandSource, EventSink};
use super::{Bridge, BridgeError};
use crate::acp::client::ClientError;
use crate::acp::steer::{SteerAnswer, SteerOutcome};

/// How long the end of a task waits for the agent to say what became of its steers. An agent
/// answers them before or right after its prompt, so this passes only when one never answers.
const LAST_WORD: Duration = Duration::from_secs(2);
/// Room in the envelope for everything but the event's `value`.
const ENVELOPE_ROOM: usize = 4096;
/// JSON-RPC "method not found".
const METHOD_NOT_FOUND: i64 = -32601;

pub(super) type Answer = Result<SteerOutcome, ClientError>;

/// A steer the agent has not answered yet.
pub(super) struct OpenSteer {
    key: String,
    thread_id: String,
    /// The `value` of its [`Custom::STEER_DELIVERED`].
    value: Map<String, Value>,
    answer: SteerAnswer,
}

/// The next steer the agent has answered, taken out of `open`; pends while there is none. Of
/// several, it is the one that was sent first, which keeps the thread in order when the agent took
/// them together. Dropping the future loses nothing.
pub(super) async fn answered(open: &mut Vec<OpenSteer>) -> (OpenSteer, Answer) {
    let (index, answer) = poll_fn(|cx| {
        for (index, steer) in open.iter_mut().enumerate() {
            if let Poll::Ready(answer) = Pin::new(&mut steer.answer).poll(cx) {
                return Poll::Ready((index, answer));
            }
        }
        Poll::Pending
    })
    .await;
    (open.remove(index), answer)
}

impl<S: EventSink, C: CommandSource> Bridge<S, C> {
    /// Applies a `steer` command: checks it and hands the message to the agent.
    pub(super) async fn steer(
        &mut self,
        key: &str,
        thread_id: &str,
        task_id: &str,
        message_id: &str,
        parts: &[ContentPart],
        author: &Actor,
    ) -> Result<(), BridgeError> {
        let Some(thread) = self.threads.get(thread_id) else {
            let message = format!("unknown thread {thread_id}");
            return self
                .reject(key, CommandErrorCode::UnknownThread, message)
                .await;
        };
        let working = thread.mapper.task_id() == Some(task_id);
        let Some(session) = thread.session.clone().filter(|_| working) else {
            let message = format!("the agent is not working on {task_id}");
            return self.reject(key, CommandErrorCode::Invalid, message).await;
        };
        if !self.agent_steers {
            let message = "this agent cannot take a message while it works yet";
            return self
                .reject(key, CommandErrorCode::Unsupported, message)
                .await;
        }
        let mut blocks: Vec<ContentBlock> = Vec::new();
        for part in parts {
            match part {
                ContentPart::Text { text } if text.trim().is_empty() => {}
                ContentPart::Text { text } => blocks.push(text.as_str().into()),
                ContentPart::File { .. } => {
                    let message = "an agent cannot take files while it works yet";
                    return self
                        .reject(key, CommandErrorCode::Unsupported, message)
                        .await;
                }
            }
        }
        let value = json!({
            "task_id": task_id,
            "message_id": message_id,
            "parts": parts,
            "author": author,
        });
        // The hub could not store the event that says the agent has it.
        let fits = value.to_string().len() <= MAX_ENVELOPE_BYTES - ENVELOPE_ROOM;
        if blocks.is_empty() || !fits {
            let message = "the message is empty or too long to take while the agent works";
            return self.reject(key, CommandErrorCode::Invalid, message).await;
        }
        let answer = match self.client.steer(&session, &blocks) {
            Ok(answer) => answer,
            Err(error) => {
                let message = format!("the agent did not take the message: {error}");
                return self.reject(key, CommandErrorCode::Invalid, message).await;
            }
        };
        self.steers.push(OpenSteer {
            key: key.to_owned(),
            thread_id: thread_id.to_owned(),
            value: value.as_object().cloned().unwrap_or_default(),
            answer,
        });
        Ok(())
    }

    /// Tells what became of every steer still open in `thread_id`, whose task ends now: the end
    /// must be the last thing said of the task, so that whoever reads it knows that a message
    /// with no word of it by then was not delivered.
    pub(super) async fn settle_steers(&mut self, thread_id: &str) -> Result<(), BridgeError> {
        let deadline = tokio::time::Instant::now() + LAST_WORD;
        while let Some(index) = self
            .steers
            .iter()
            .position(|steer| steer.thread_id == thread_id)
        {
            let mut steer = self.steers.remove(index);
            let answer = tokio::time::timeout_at(deadline, &mut steer.answer).await;
            self.tell_steer(steer, answer.ok()).await?;
        }
        Ok(())
    }

    /// Sends the one answer of a steer. `None` is an agent that did not say.
    pub(super) async fn tell_steer(
        &mut self,
        steer: OpenSteer,
        answer: Option<Answer>,
    ) -> Result<(), BridgeError> {
        let (code, message) = match answer {
            Some(Ok(SteerOutcome::Delivered)) => {
                let event = Custom {
                    name: Custom::STEER_DELIVERED.to_owned(),
                    value: steer.value,
                };
                let envelope = Envelope::new(steer.thread_id, None, None, self.ts(), event);
                self.sink.send(vec![envelope]).await?;
                return Ok(());
            }
            Some(Ok(SteerOutcome::Idle | SteerOutcome::Dropped)) => (
                CommandErrorCode::Invalid,
                "the agent finished before it took the message".to_owned(),
            ),
            Some(Err(ClientError::Rpc { code, .. })) if code == METHOD_NOT_FOUND => (
                CommandErrorCode::Unsupported,
                "this agent cannot take a message while it works yet".to_owned(),
            ),
            Some(Err(error)) => (
                CommandErrorCode::Invalid,
                format!("the agent did not take the message: {error}"),
            ),
            None => (
                CommandErrorCode::Invalid,
                "the agent did not say whether it took the message".to_owned(),
            ),
        };
        self.reject(&steer.key, code, message).await
    }
}
