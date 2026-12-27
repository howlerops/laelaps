//! Asking an outside (`byo`) agent, into a thread (M2-005): `POST /v1/agents/{id}/messages`.
//!
//! A member of the org names a thread of the org and the text to send. The A2A Worker opens a
//! task there (the hub's `UserMessage`, author the caller), sends the text to the agent with
//! `SendStreamingMessage` (`a2a_edge::client::ingest`), and appends what the agent streams as
//! TurnEvents through the Thread DO's exact-once append, so a retried append or a resubscribed
//! stream adds nothing twice. The agent's URL passes the registry's SSRF guard before every
//! call (`registry_net.rs`), and redirects are refused.
//!
//! The whole ingest runs inside the one request: the answer comes when the agent's task ends,
//! pauses for input, or the stream is lost. A task longer than a request lives is for the push
//! webhooks (M2-006). When the agent fails or the stream is lost, the task ends with a
//! `RunError`, so it never stays running.

use protocol::a2a::{Message, Part, Role};
use protocol::tunnel::{Actor, ContentPart};
use protocol::turn_event::{Envelope, UserMessage, format_timestamp, is_valid_id};
use serde_json::{Value, json};

use super::{bad, db_error, derived};
use crate::auth::Principal;
use crate::db::{Db, opt_text, text};
use crate::threads::ApiError;

/// The longest text sent to an agent (bytes).
pub const MAX_TEXT_BYTES: usize = 32 * 1024;
/// How many times a dropped stream is resubscribed.
pub const MAX_RESUBSCRIBES: u8 = 3;
/// How long an interrupt the agent opens without a time of its own stays open (ms).
pub const INTERRUPT_TTL_MS: u64 = 24 * 3600 * 1000;

/// The agent of a `POST /v1/agents/{id}/messages`, if that is the route.
pub fn messages_target<'a>(method: &str, path: &'a str) -> Option<&'a str> {
    match (
        method,
        path.trim_matches('/')
            .split('/')
            .collect::<Vec<_>>()
            .as_slice(),
    ) {
        ("POST", ["v1", "agents", id, "messages"]) => Some(id),
        _ => None,
    }
}

/// What the caller asks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ask {
    pub thread_id: String,
    pub message_id: String,
    pub text: String,
}

impl Ask {
    /// `{thread_id, text, message_id?}`; a missing `message_id` is derived from the text, so a
    /// retried request is the same ask.
    pub fn parse(body: &Value) -> Result<Self, ApiError> {
        let field = |name: &str| body.get(name).and_then(Value::as_str);
        let thread_id = field("thread_id")
            .filter(|id| is_valid_id(id))
            .ok_or_else(|| bad("thread_id is a thread id"))?;
        let text = field("text")
            .filter(|text| !text.trim().is_empty())
            .ok_or_else(|| bad("text is the message to send"))?;
        if text.len() > MAX_TEXT_BYTES {
            return Err(bad(format!("text is at most {MAX_TEXT_BYTES} bytes")));
        }
        let message_id = match field("message_id") {
            Some(id) if is_valid_id(id) && id.len() <= 100 => id.to_owned(),
            Some(_) => return Err(bad("message_id is 1-100 characters of [A-Za-z0-9_:.-]")),
            None => format!("msg_{}", derived(&["a2a-ask", thread_id, text])),
        };
        Ok(Self {
            thread_id: thread_id.to_owned(),
            message_id,
            text: text.to_owned(),
        })
    }

    /// The hub task of this ask: one per org, agent and message.
    pub fn task_id(&self, org_id: &str, agent_id: &str) -> String {
        format!(
            "tk_{}",
            derived(&["a2a-ingest", org_id, agent_id, &self.message_id])
        )
    }

    /// The task's first event: the caller's message.
    pub fn user_message(&self, task_id: &str, author: Actor, now_ms: u64) -> Envelope {
        Envelope::new(
            self.thread_id.clone(),
            Some(task_id.to_owned()),
            None,
            format_timestamp(now_ms),
            UserMessage {
                message_id: self.message_id.clone(),
                parts: vec![ContentPart::Text {
                    text: self.text.clone(),
                }],
                author,
            },
        )
    }

    /// The A2A message to the agent (a new task, no context of its own).
    pub fn a2a_message(&self) -> Message {
        Message {
            message_id: self.message_id.clone(),
            context_id: None,
            task_id: None,
            role: Role::User,
            parts: vec![Part::text(self.text.clone())],
            metadata: None,
            extensions: Vec::new(),
            reference_task_ids: Vec::new(),
        }
    }
}

/// An outside agent as the ingest needs it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Outside {
    pub id: String,
    pub name: String,
    /// Where JSON-RPC goes: the card's `JSONRPC` interface, else the agent's URL.
    pub rpc_url: String,
    pub streaming: bool,
    /// The card says the agent pushes updates (`capabilities.pushNotifications`).
    pub push: bool,
    /// The machine that relays the agent (M2B-018), if the hub does not reach it itself.
    pub relay_machine_id: Option<String>,
}

/// The caller's `byo` agent `agent_id` (`404` for another org's alike) and that the thread is
/// the org's.
pub async fn prepare(
    db: &impl Db,
    caller: &Principal,
    agent_id: &str,
    ask: &Ask,
) -> Result<Outside, ApiError> {
    prepare_for(db, &caller.org_id, agent_id, ask).await
}

/// [`prepare`] for `org_id` (a flow run's agent step, M5C-003b, has no caller).
pub async fn prepare_for(
    db: &impl Db,
    org_id: &str,
    agent_id: &str,
    ask: &Ask,
) -> Result<Outside, ApiError> {
    let rows = db
        .query(
            "SELECT id, kind, name, url, card_json, relay_machine_id FROM agents \
             WHERE id = ? AND org_id = ?",
            &[agent_id.into(), org_id.into()],
        )
        .await
        .map_err(db_error)?;
    let row = rows
        .first()
        .ok_or_else(|| ApiError::not_found(format!("no agent {agent_id}")))?;
    if text(row, "kind").map_err(db_error)? != "byo" {
        return Err(ApiError::new(
            409,
            "not_outside",
            "only an outside (byo) agent is asked this way",
        ));
    }
    let url = opt_text(row, "url")
        .map_err(db_error)?
        .ok_or_else(|| ApiError::internal("a byo agent without a url"))?;
    let card = opt_text(row, "card_json")
        .map_err(db_error)?
        .and_then(|card| serde_json::from_str::<Value>(&card).ok());
    let thread_org = crate::db::queries::live_thread_org(db, &ask.thread_id)
        .await
        .map_err(db_error)?;
    if thread_org.as_deref() != Some(org_id) {
        return Err(ApiError::not_found(format!("no thread {}", ask.thread_id)));
    }
    let (rpc_url, streaming, push) = from_card(card.as_ref(), &url);
    Ok(Outside {
        id: agent_id.to_owned(),
        name: text(row, "name").map_err(db_error)?,
        rpc_url,
        streaming,
        push,
        relay_machine_id: opt_text(row, "relay_machine_id").map_err(db_error)?,
    })
}

/// The JSON-RPC URL, streaming flag and push flag a card gives (its `JSONRPC` interface for
/// 1.0), else the agent's URL, streaming on (the driver reads a JSON answer too) and no push.
pub fn from_card(card: Option<&Value>, url: &str) -> (String, bool, bool) {
    let Some(card) = card else {
        return (url.to_owned(), true, false);
    };
    let streaming = card["capabilities"]["streaming"].as_bool().unwrap_or(false);
    let push = card["capabilities"]["pushNotifications"]
        .as_bool()
        .unwrap_or(false);
    let interface = card["supportedInterfaces"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|interface| {
            interface["protocolBinding"] == "JSONRPC"
                && interface["protocolVersion"]
                    .as_str()
                    .is_some_and(|v| v.starts_with("1."))
        })
        .and_then(|interface| interface["url"].as_str());
    (interface.unwrap_or(url).to_owned(), streaming, push)
}

/// Whether an ask hands the agent a push config: only an agent that pushes and does not
/// stream (a streaming agent answers on the stream, which the ask reads to the end).
pub fn wants_push(outside: &Outside) -> bool {
    outside.push && !outside.streaming
}

/// The answer to the caller.
pub fn answer(
    task_id: &str,
    report: Result<&a2a_edge::client::ingest::Report, &str>,
    push: bool,
) -> Value {
    match report {
        Ok(report) => json!({
            "task_id": task_id,
            "remote_task_id": report.remote_task_id,
            "state": if report.ended { "ended" } else if report.paused { "waiting" } else { "open" },
            "events": report.appended,
            "resubscribes": report.resubscribes,
            "push": push && !report.ended,
        }),
        Err(code) => json!({ "task_id": task_id, "state": "failed", "error": code }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_route_and_its_policy() {
        assert_eq!(
            messages_target("POST", "/v1/agents/agt_1/messages"),
            Some("agt_1")
        );
        assert_eq!(messages_target("GET", "/v1/agents/agt_1/messages"), None);
        assert_eq!(messages_target("POST", "/v1/agents/agt_1"), None);
        let policy = super::super::a2a_policy("POST", "/v1/agents/agt_1/messages").unwrap();
        assert_eq!(policy.role, crate::db::Role::Member);
        assert_eq!(policy.target.as_deref(), Some("agt_1"));
    }

    #[test]
    fn an_ask_is_read_and_its_ids_are_stable() {
        let ask = Ask::parse(&json!({"thread_id": "th_1", "text": "review PR 4"})).unwrap();
        let again = Ask::parse(&json!({"thread_id": "th_1", "text": "review PR 4"})).unwrap();
        assert_eq!(ask, again, "a retried ask is the same ask");
        assert!(ask.message_id.starts_with("msg_"));
        assert_eq!(
            ask.task_id("org_1", "agt_1"),
            again.task_id("org_1", "agt_1")
        );
        assert_ne!(ask.task_id("org_1", "agt_1"), ask.task_id("org_1", "agt_2"));
        let given = Ask::parse(&json!({"thread_id": "th_1", "text": "x", "message_id": "m_1"}));
        assert_eq!(given.unwrap().message_id, "m_1");
        for bad in [
            json!({"text": "x"}),
            json!({"thread_id": "th 1", "text": "x"}),
            json!({"thread_id": "th_1", "text": "  "}),
            json!({"thread_id": "th_1", "text": "x", "message_id": "a b"}),
            json!({"thread_id": "th_1", "text": "x".repeat(MAX_TEXT_BYTES + 1)}),
        ] {
            assert!(Ask::parse(&bad).is_err(), "{bad}");
        }
        let message = ask.a2a_message();
        assert_eq!(message.role, Role::User);
        assert_eq!(message.message_id, ask.message_id);
        let opened = ask.user_message("tk_1", crate::threads::auth::dev_actor(), 0);
        assert_eq!(opened.task_id.as_deref(), Some("tk_1"));
        assert_eq!(opened.event.type_name(), "UserMessage");
    }

    #[test]
    fn the_card_picks_the_json_rpc_url_and_streaming() {
        let card = json!({
            "capabilities": {"streaming": true},
            "supportedInterfaces": [
                {"url": "https://a.example/grpc", "protocolBinding": "GRPC", "protocolVersion": "1.0"},
                {"url": "https://a.example/old", "protocolBinding": "JSONRPC", "protocolVersion": "0.3"},
                {"url": "https://a.example/rpc", "protocolBinding": "JSONRPC", "protocolVersion": "1.0"}
            ]
        });
        assert_eq!(
            from_card(Some(&card), "https://a.example"),
            ("https://a.example/rpc".to_owned(), true, false)
        );
        let plain = json!({"capabilities": {}, "supportedInterfaces": []});
        assert_eq!(
            from_card(Some(&plain), "https://a.example"),
            ("https://a.example".to_owned(), false, false)
        );
        assert_eq!(
            from_card(None, "https://a.example"),
            ("https://a.example".to_owned(), true, false)
        );
        let pushes = json!({"capabilities": {"pushNotifications": true}});
        let (_, streaming, push) = from_card(Some(&pushes), "https://a.example");
        let outside = Outside {
            id: "agt_1".into(),
            name: "a".into(),
            rpc_url: "https://a.example".into(),
            streaming,
            push,
            relay_machine_id: None,
        };
        assert!(wants_push(&outside));
        assert!(!wants_push(&Outside {
            streaming: true,
            ..outside
        }));
    }
}

#[cfg(target_arch = "wasm32")]
pub use wasm::{Asker, ask_outside, run};
#[cfg(target_arch = "wasm32")]
pub(crate) use wasm::{Guarded, ThreadSink};

#[cfg(target_arch = "wasm32")]
mod wasm {
    use std::pin::pin;
    use std::time::Duration;

    use a2a_edge::client::ingest::{self, Answer, Body, Request, Sink, Transport};
    use a2a_edge::client::registry::{NetError, UrlPolicy, check_url, resolve_public};
    use futures_util::StreamExt;
    use futures_util::future::{Either, select};
    use protocol::mapping::a2a_turn::{A2aTurn, Ingested};
    use protocol::tunnel::{Actor, ActorKind};
    use protocol::turn_event::{Envelope, format_timestamp};
    use serde_json::{Value, json};
    use worker::wasm_bindgen::JsValue;
    use worker::{
        AbortController, ByteStream, Delay, Env, Fetch, Headers, Method, RequestInit,
        RequestRedirect,
    };

    use super::super::push_in;
    use super::super::registry_net::WorkerNet;
    use super::{Ask, INTERRUPT_TTL_MS, MAX_RESUBSCRIBES, Outside, answer, wants_push};
    use crate::agents::relay::{RelayCall, covering};
    use crate::audit::{self, Event};
    use crate::auth::Principal;
    use crate::db::Db;
    use crate::machines::internal::THREAD_BINDING;
    use crate::threads::ApiError;
    use base64::Engine;
    use base64::engine::general_purpose::STANDARD as B64;

    /// No chunk for this long and the stream counts as lost (ms).
    const IDLE_MS: u64 = 120_000;

    fn other(error: worker::Error) -> NetError {
        NetError::Other(error.to_string())
    }

    /// `fetch` after the SSRF guard, never following a redirect (push notifications use it
    /// too, M1A-008).
    pub(crate) struct Guarded<'a> {
        pub(crate) urls: &'a UrlPolicy,
        /// How long the agent has to answer (ms).
        pub(crate) timeout_ms: u64,
    }

    pub(crate) struct FetchBody(Option<ByteStream>);

    impl Body for FetchBody {
        async fn chunk(&mut self) -> Result<Option<Vec<u8>>, NetError> {
            let Some(stream) = self.0.as_mut() else {
                return Ok(None);
            };
            let timer = Delay::from(Duration::from_millis(IDLE_MS));
            match select(pin!(stream.next()), pin!(timer)).await {
                Either::Left((Some(chunk), _)) => chunk.map(Some).map_err(other),
                Either::Left((None, _)) => Ok(None),
                Either::Right(_) => Err(NetError::Timeout),
            }
        }
    }

    impl Transport for Guarded<'_> {
        type Body = FetchBody;
        async fn post(
            &self,
            url: &str,
            headers: &[(&str, &str)],
            body: String,
        ) -> Result<Answer<FetchBody>, NetError> {
            // Checked again before every call: the name may answer differently now.
            let target = check_url(url, self.urls).map_err(|e| NetError::Other(e.to_string()))?;
            resolve_public(&WorkerNet, &target)
                .await
                .map_err(|e| NetError::Other(e.to_string()))?;
            let sent = Headers::new();
            for (name, value) in headers {
                sent.set(name, value).map_err(other)?;
            }
            let mut init = RequestInit::new();
            init.with_method(Method::Post)
                .with_headers(sent)
                .with_redirect(RequestRedirect::Manual)
                .with_body(Some(JsValue::from_str(&body)));
            let request = worker::Request::new_with_init(url, &init).map_err(other)?;
            let controller = AbortController::default();
            let signal = controller.signal();
            let timer = Delay::from(Duration::from_millis(self.timeout_ms));
            let fetch = Fetch::Request(request);
            let mut response =
                match select(pin!(fetch.send_with_signal(&signal)), pin!(timer)).await {
                    Either::Left((response, _)) => response.map_err(other)?,
                    Either::Right(_) => {
                        controller.abort();
                        return Err(NetError::Timeout);
                    }
                };
            let status = response.status_code();
            let content_type = response.headers().get("content-type").ok().flatten();
            // A redirect is answered as it is (a non-2xx status), never followed.
            let body = if (200..300).contains(&status) {
                Some(response.stream().map_err(other)?)
            } else {
                None
            };
            Ok(Answer {
                status,
                content_type,
                body: FetchBody(body),
            })
        }
    }

    /// `POST` to a relayed agent (M2B-018), through the runner of its machine. The machine's
    /// runner checks its list again, and never follows a redirect either.
    pub(crate) struct Relayed<'a> {
        pub(crate) env: &'a Env,
        pub(crate) machine_id: &'a str,
        pub(crate) urls: &'a UrlPolicy,
        pub(crate) timeout_ms: u64,
    }

    impl Transport for Relayed<'_> {
        type Body = FetchBody;
        async fn post(
            &self,
            url: &str,
            headers: &[(&str, &str)],
            body: String,
        ) -> Result<Answer<FetchBody>, NetError> {
            check_url(url, self.urls).map_err(|e| NetError::Other(e.to_string()))?;
            let call = RelayCall {
                method: "POST".to_owned(),
                url: url.to_owned(),
                headers: headers
                    .iter()
                    .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
                    .collect(),
                body: Some(B64.encode(body.as_bytes())),
                timeout_ms: self.timeout_ms,
                max_bytes: protocol::tunnel::relay::MAX_RESPONSE_BYTES,
            };
            let (status, headers, mut response) =
                crate::agents::relay_net::send(self.env, self.machine_id, &call).await?;
            let content_type = headers
                .iter()
                .find(|(name, _)| name == "content-type")
                .map(|(_, value)| value.clone());
            let body = if (200..300).contains(&status) {
                Some(response.stream().map_err(other)?)
            } else {
                None
            };
            Ok(Answer {
                status,
                content_type,
                body: FetchBody(body),
            })
        }
    }

    /// The Thread DO's exact-once append (the push consumer uses it too).
    pub(crate) struct ThreadSink<'a> {
        pub(crate) env: &'a Env,
        pub(crate) thread_id: &'a str,
        pub(crate) task_id: &'a str,
    }

    impl ThreadSink<'_> {
        /// Appends each at most once; `Ok(n)` is how many were new.
        pub(crate) async fn append_once(
            &self,
            events: Vec<(String, Envelope)>,
        ) -> Result<usize, String> {
            let body = json!({
                "events": events
                    .into_iter()
                    .map(|(event_id, envelope)| json!({ "event_id": event_id, "envelope": envelope }))
                    .collect::<Vec<_>>()
            });
            let namespace = self
                .env
                .durable_object(THREAD_BINDING)
                .map_err(|e| e.to_string())?;
            let stub = namespace
                .id_from_name(self.thread_id)
                .and_then(|id| id.get_stub())
                .map_err(|e| e.to_string())?;
            let headers = Headers::new();
            headers
                .set("content-type", "application/json")
                .map_err(|e| e.to_string())?;
            let mut init = RequestInit::new();
            init.with_method(Method::Post)
                .with_headers(headers)
                .with_body(Some(JsValue::from_str(&body.to_string())));
            let url = format!(
                "https://do.internal/internal/threads/{}/events",
                self.thread_id
            );
            let request = worker::Request::new_with_init(&url, &init).map_err(|e| e.to_string())?;
            let mut response = stub
                .fetch_with_request(request)
                .await
                .map_err(|e| e.to_string())?;
            let status = response.status_code();
            if (200..300).contains(&status) {
                let answer: Value = response.json().await.map_err(|e| e.to_string())?;
                Ok(answer["stored"].as_array().map_or(0, Vec::len))
            } else {
                let text = response.text().await.unwrap_or_default();
                Err(format!("thread: status {status}: {text}"))
            }
        }

        fn envelope(&self, ingested: Ingested) -> (String, Envelope) {
            let now = worker::Date::now().as_millis();
            let envelope = Envelope::new(
                self.thread_id.to_owned(),
                Some(self.task_id.to_owned()),
                ingested.run_id,
                format_timestamp(now),
                ingested.event,
            );
            (ingested.key, envelope)
        }
    }

    impl Sink for ThreadSink<'_> {
        async fn append(&mut self, events: Vec<Ingested>) -> Result<(), String> {
            let events = events.into_iter().map(|e| self.envelope(e)).collect();
            self.append_once(events).await.map(|_| ())
        }
    }

    /// Runs one ask: the task opens, the agent answers into it.
    #[allow(clippy::too_many_arguments)]
    pub async fn run(
        env: &Env,
        db: &impl Db,
        urls: &UrlPolicy,
        origin: &str,
        caller: &Principal,
        agent_id: &str,
        body: &Value,
        now_ms: i64,
        request_id: &str,
    ) -> Result<(u16, Value), ApiError> {
        let ask = Ask::parse(body)?;
        let outside: Outside = super::prepare(db, caller, agent_id, &ask).await?;
        let task_id = ask.task_id(&caller.org_id, agent_id);
        let asker = Asker {
            org_id: &caller.org_id,
            author: caller.actor(),
            audit: Some((caller, request_id)),
        };
        ask_outside(
            env, db, urls, origin, &asker, &outside, &ask, &task_id, now_ms,
        )
        .await
    }

    /// Who asks: the org, the author of the task's `UserMessage`, and the caller to audit
    /// (`agent.message`) when a person asks. A flow's agent step (M5C-003b) asks as the run.
    pub struct Asker<'a> {
        pub org_id: &'a str,
        pub author: Actor,
        pub audit: Option<(&'a Principal, &'a str)>,
    }

    /// Asks `outside` into `ask.thread_id` as task `task_id`: the `UserMessage` once, then what
    /// the agent streams, until its task ends, pauses or is lost. The same ask again answers
    /// `already_asked` and does not call the agent.
    #[allow(clippy::too_many_arguments)]
    pub async fn ask_outside(
        env: &Env,
        db: &impl Db,
        urls: &UrlPolicy,
        origin: &str,
        asker: &Asker<'_>,
        outside: &Outside,
        ask: &Ask,
        task_id: &str,
        now_ms: i64,
    ) -> Result<(u16, Value), ApiError> {
        let agent_id = outside.id.as_str();
        let task_id = task_id.to_owned();
        let now = u64::try_from(now_ms).unwrap_or(0);
        let mut sink = ThreadSink {
            env,
            thread_id: &ask.thread_id,
            task_id: &task_id,
        };
        let opened = format!("a2a.ask.{task_id}");
        let new = sink
            .append_once(vec![(
                opened,
                ask.user_message(&task_id, asker.author.clone(), now),
            )])
            .await
            .map_err(|error| ApiError::new(409, "thread_busy", error))?;
        if new == 0 {
            // The same ask again: its task is there already, and the agent is not asked twice.
            return Ok((200, json!({ "task_id": task_id, "state": "already_asked" })));
        }
        if let Some((caller, request_id)) = asker.audit {
            audit::record(
                db,
                &Event::by(
                    caller,
                    "agent.message",
                    "agent",
                    agent_id,
                    request_id,
                    json!({ "thread_id": ask.thread_id, "task_id": task_id, "name": outside.name }),
                ),
            )
            .await?;
        }
        let agent = Actor {
            kind: ActorKind::Agent,
            id: outside.id.clone(),
            name: Some(outside.name.clone()),
            device_id: None,
        };
        let mut mapper = A2aTurn::new(&task_id, agent, format_timestamp(now + INTERRUPT_TTL_MS));
        // An agent that pushes and does not stream gets a push config for this one task.
        let push = if wants_push(outside) {
            Some(
                push_in::create(
                    db,
                    asker.org_id,
                    agent_id,
                    &ask.thread_id,
                    &task_id,
                    &mapper,
                    now_ms,
                )
                .await?,
            )
        } else {
            None
        };
        // A relayed agent (M2B-018) is asked through its machine, if it still lists the URL.
        let relayed = match &outside.relay_machine_id {
            Some(machine) => Some((
                machine.as_str(),
                UrlPolicy::relayed(covering(db, asker.org_id, machine, &outside.rpc_url).await?),
            )),
            None => None,
        };
        let request = Request {
            push: push
                .as_ref()
                .map(|config| a2a_edge::client::push::config(origin, &config.id, &config.token)),
            url: &outside.rpc_url,
            headers: &[],
            message: ask.a2a_message(),
            max_resubscribes: if outside.streaming {
                MAX_RESUBSCRIBES
            } else {
                0
            },
            streaming: outside.streaming,
        };
        let result = match &relayed {
            None => {
                let transport = Guarded {
                    urls,
                    timeout_ms: 30_000,
                };
                let result: std::pin::Pin<Box<dyn std::future::Future<Output = _> + '_>> =
                    Box::pin(ingest::ingest(&transport, &mut sink, &mut mapper, request));
                result.await
            }
            Some((machine_id, policy)) => {
                let transport = Relayed {
                    env,
                    machine_id,
                    urls: policy,
                    timeout_ms: 30_000,
                };
                let result: std::pin::Pin<Box<dyn std::future::Future<Output = _> + '_>> =
                    Box::pin(ingest::ingest(&transport, &mut sink, &mut mapper, request));
                result.await
            }
        };
        let done = i64::try_from(worker::Date::now().as_millis()).unwrap_or(now_ms);
        match result {
            Ok(report) => {
                if let Some(config) = &push {
                    push_in::ready(db, &config.id, &mapper, done).await?;
                }
                Ok((200, answer(&task_id, Ok(&report), push.is_some())))
            }
            Err(error) => {
                if let Some(config) = &push {
                    let _ = push_in::close(db, &config.id, done).await;
                }
                // The task ends here, so it never stays running.
                let close = mapper.fail(&format!("the agent could not be read: {}", error.code()));
                if !close.is_empty() {
                    let _ = sink.append(close).await;
                }
                Ok((502, answer(&task_id, Err(error.code()), false)))
            }
        }
    }
}
