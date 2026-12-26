//! Steering: one more message for an agent whose prompt still runs.
//!
//! ACP v1 has no such call, so this is an extension that Teumi speaks (its docs/CONFIG.md): the
//! agent says `com.howlerops.teumi/steer: true` in the `_meta` of its `agentCapabilities`, and
//! takes `_com.howlerops.teumi/steer` with the session and the message. It answers once it knows
//! what became of the message, which may be long after the call. An agent without the extension
//! is never asked.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll, ready};

use protocol::acp::{AgentCapabilities, ContentBlock, SessionId};
use serde::Deserialize;
use serde_json::json;
use tokio::sync::oneshot;

use super::client::{AcpClient, Asked, ClientError, ClientHandler};
use super::sessions::lock;

const CAPABILITY: &str = "com.howlerops.teumi/steer";
const METHOD: &str = "_com.howlerops.teumi/steer";

/// What became of a message sent with [`AcpClient::steer`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SteerOutcome {
    /// The running prompt has the message.
    Delivered,
    /// No prompt was running; the agent did nothing with it.
    Idle,
    /// The prompt ended before it took the message.
    Dropped,
}

#[derive(Deserialize)]
struct Answer {
    outcome: SteerOutcome,
}

/// Whether the agent takes a message while it works, as its `initialize` response says.
pub fn can_steer(capabilities: &AgentCapabilities) -> bool {
    let said = capabilities
        .meta
        .as_ref()
        .and_then(|meta| meta.get(CAPABILITY));
    said.and_then(serde_json::Value::as_bool).unwrap_or(false)
}

/// The agent's answer to a steer, once it comes. Answers are ready in the order the agent gave
/// them, so of two steers of which the later one is ready, the earlier one is too if it was
/// answered first.
pub struct SteerAnswer(Asked);

impl Future for SteerAnswer {
    type Output = Result<SteerOutcome, ClientError>;

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let answer = ready!(Pin::new(&mut self.0.0).poll(cx));
        let answer = answer.unwrap_or(Err(ClientError::Closed));
        Poll::Ready(answer.and_then(|value| Ok(serde_json::from_value::<Answer>(value)?.outcome)))
    }
}

impl<H: ClientHandler> AcpClient<H> {
    /// Gives `message` to the prompt that runs in `session`, in a task of its own. The agent gets
    /// the messages in the order of the calls, and after the prompt that was submitted before them.
    pub fn steer(
        &self,
        session: &SessionId,
        message: &[ContentBlock],
    ) -> Result<SteerAnswer, ClientError> {
        let (id, asked) = self.inner.expect()?;
        let inner = Arc::clone(&self.inner);
        let params = json!({ "sessionId": session, "prompt": message });
        let prompt = inner.sessions.sent_signal(session);
        let (sent, next) = oneshot::channel::<()>();
        let before = lock(&inner.last_steer).replace(next);
        tokio::spawn(async move {
            // Either wait ends as well when what it waits for is gone.
            if let Some(before) = before {
                let _ = before.await;
            }
            if let Some(mut prompt) = prompt {
                let _ = prompt.wait_for(|sent| *sent).await;
            }
            if let Err(error) = inner.write(id, METHOD, params).await {
                tracing::warn!(%error, "a message for the running prompt could not be sent");
            }
            drop(sent);
        });
        Ok(SteerAnswer(asked))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn said(capabilities: serde_json::Value) -> bool {
        can_steer(&serde_json::from_value(capabilities).expect("capabilities"))
    }

    #[test]
    fn only_an_agent_that_says_so_can_be_steered() {
        assert!(said(json!({ "_meta": { CAPABILITY: true } })));
        assert!(!said(json!({ "_meta": { CAPABILITY: false } })));
        assert!(!said(json!({ "_meta": { CAPABILITY: "yes" } })));
        assert!(!said(json!({ "_meta": { "other/steer": true } })));
        assert!(!said(json!({})));
    }
}
