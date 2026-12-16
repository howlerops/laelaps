//! Flows as A2A agents (M5C-012, PLAN §1 "Our agents & flows → the world"): an org publishes a
//! flow file, and any A2A 1.0 client with one of its keys can run it.
//!
//! - `GET /a2a/flows/{id}/.well-known/agent-card.json`: the flow's card (streaming, no push).
//! - `POST /a2a/flows/{id}`: JSON-RPC with `A2A-Version: 1.0`.
//!
//! `SendMessage` starts a run of the flow. The inputs are the published defaults, then the
//! fields of the message's data parts (objects), then its text, joined, in the input the flow
//! was published with (`input`). The run id and the task id are derived from the key and the
//! `messageId`, so a retried message starts nothing new; the run id is the task's `contextId`.
//! A message with a `contextId` or a `taskId` is refused: every run is one task.
//!
//! The task is the run's state, read from the Flow DO and replayed through
//! [`FlowTurnMapper`] into [`project`]: its steps are status updates with a `flow` DataPart
//! (our extension), and every step that succeeded with an output is an artifact `step:<path>`
//! (`:<iteration>` inside a loop or map) holding one DataPart, the output. A streaming call
//! ([`FlowStream`]) reads the state about once a second and sends what changed.
//!
//! The replayed `ext/seq` numbers count from 1 on every read: a client that reconnects gets
//! the task again first, and the numbers start over. A run whose events are kept in a log
//! (with M5C-003b's agent tasks) can number them for good.
//!
//! Admin routes: `GET /v1/a2a/flows` (member), `PUT /v1/a2a/flows/{name}` (admin,
//! `a2a_flow.set`; the Flow DO checks the flow file first), `DELETE /v1/a2a/flows/{name}`
//! (admin, `a2a_flow.delete`).

use std::collections::BTreeSet;
use std::future::Future;

use a2a_edge::server::cancel::{self, Cancel};
use a2a_edge::server::card::{self, CardSpec, SkillSpec};
use a2a_edge::server::list::{Cursor, MAX_PAGE_SIZE, Query};
use a2a_edge::server::rpc::{Backend, SendParams, part_text};
use a2a_edge::server::stream::{StreamCall, frame, task_not_found};
use a2a_edge::server::task::project;
use protocol::a2a::rpc::{A2aError, Id, RpcError, codes};
use protocol::a2a::{
    Artifact, GetTaskRequest, ListTasksRequest, ListTasksResponse, Metadata, Part,
    SendMessageResponse, StreamResponse, Task, TaskArtifactUpdateEvent, TaskIdRequest,
};
use protocol::mapping::flow_turn::{FlowState, FlowTurnMapper};
use protocol::mapping::turn_a2a::TurnA2a;
use protocol::tunnel::Actor;
use protocol::turn_event::{Envelope, format_timestamp};
use serde_json::{Map, Value, json};

use super::{
    Key, MAX_DESCRIPTION, MAX_PARTS, MAX_TEXT_BYTES, bad, checked_name, db_error, derived,
    internal, invalid_params, opt_int, parse_skills, rpc_error, skill_json, skill_of,
};
use crate::audit::{self, Event};
use crate::auth::Principal;
use crate::auth::policy::OrgPolicy;
use crate::auth::token::new_id;
use crate::db::{Db, Param, Row, int, opt_text, text};
use crate::threads::ApiError;

/// The most flows one org publishes.
pub const MAX_FLOWS_PER_ORG: i64 = 50;
/// The largest flow file a published flow keeps (the A2A Worker takes 64 KiB bodies).
pub const MAX_FLOW_BYTES: usize = 48 * 1024;
/// The most bytes of default inputs, and of one message's data.
const MAX_INPUTS_BYTES: usize = 16 * 1024;

/// The Flow DOs, as a published flow drives them: the Worker's stubs, a fake in tests.
pub trait FlowHost {
    /// Checks a flow file without starting it: `{flow, description, inputs: {name: {type,
    /// required, default?, description?}}}`. A flow the engine refuses is `400`.
    fn check(&self, flow: &str) -> impl Future<Output = Result<Value, ApiError>>;
    /// Starts run `run_id` for `org_id` (whose agents its agent steps ask, M5C-003b). A run
    /// that has already started is not an error; a flow or inputs the engine refuses is `400`.
    fn start(
        &self,
        org_id: &str,
        run_id: &str,
        flow: &str,
        inputs: &Map<String, Value>,
    ) -> impl Future<Output = Result<(), ApiError>>;
    /// The run's state (`Engine::state()`), or `None` before it has started.
    fn state(&self, run_id: &str) -> impl Future<Output = Result<Option<Value>, ApiError>>;
    /// Cancels the run. A run that has ended is not an error.
    fn cancel(&self, run_id: &str) -> impl Future<Output = Result<(), ApiError>>;
}

// ---- published flows ------------------------------------------------------------------------

/// One published flow.
#[derive(Debug, Clone, PartialEq)]
pub struct FlowAgent {
    pub id: String,
    pub org_id: String,
    pub name: String,
    pub description: String,
    /// The flow file (YAML).
    pub flow: String,
    /// The name in the flow file.
    pub flow_name: String,
    /// The input a message's text fills.
    pub input: Option<String>,
    /// Defaults for the other inputs.
    pub inputs: Map<String, Value>,
    pub skills: Vec<SkillSpec>,
}

const COLUMNS: &str = "id, org_id, name, description, flow, flow_name, input, inputs_json, \
     skills_json, created_at_ms, updated_at_ms";

impl FlowAgent {
    fn from_row(row: &Row) -> Result<Self, ApiError> {
        let json_of = |column: &str| -> Result<Value, ApiError> {
            serde_json::from_str(&text(row, column).map_err(db_error)?)
                .map_err(|error| ApiError::internal(format!("a2a flows: {column}: {error}")))
        };
        let skills = json_of("skills_json")?
            .as_array()
            .map(|list| list.iter().filter_map(skill_of).collect())
            .unwrap_or_default();
        Ok(Self {
            id: text(row, "id").map_err(db_error)?,
            org_id: text(row, "org_id").map_err(db_error)?,
            name: text(row, "name").map_err(db_error)?,
            description: text(row, "description").map_err(db_error)?,
            flow: text(row, "flow").map_err(db_error)?,
            flow_name: text(row, "flow_name").map_err(db_error)?,
            input: opt_text(row, "input").map_err(db_error)?,
            inputs: json_of("inputs_json")?
                .as_object()
                .cloned()
                .unwrap_or_default(),
            skills,
        })
    }

    /// The flow's JSON-RPC endpoint.
    pub fn url(&self, origin: &str) -> String {
        format!("{}/a2a/flows/{}", origin.trim_end_matches('/'), self.id)
    }

    fn summary(&self) -> String {
        if self.description.is_empty() {
            format!("Runs the flow {} on a sprite-machine hub.", self.flow_name)
        } else {
            self.description.clone()
        }
    }

    /// The flow's card: its skills, or one skill that is the flow itself.
    pub fn card(&self, origin: &str) -> Value {
        let skills = if self.skills.is_empty() {
            vec![SkillSpec {
                id: format!("flow.{}", self.flow_name),
                name: self.flow_name.clone(),
                description: self.summary(),
                tags: vec!["flow".to_owned()],
                examples: Vec::new(),
            }]
        } else {
            self.skills.clone()
        };
        card::to_json(&card::build(&CardSpec {
            name: self.name.clone(),
            description: self.summary(),
            url: self.url(origin),
            version: env!("CARGO_PKG_VERSION").to_owned(),
            skills,
            provider: None,
            streaming: true,
            push_notifications: false,
        }))
    }

    fn view(&self, origin: &str) -> Value {
        json!({
            "id": self.id,
            "name": self.name,
            "description": self.description,
            "flow_name": self.flow_name,
            "flow": self.flow,
            "input": self.input,
            "inputs": self.inputs,
            "skills": self.skills.iter().map(skill_json).collect::<Vec<_>>(),
            "url": self.url(origin),
            "card_url": format!("{}/.well-known/agent-card.json", self.url(origin)),
        })
    }
}

/// The flow `id`, of any org.
pub async fn flow_by_id(db: &impl Db, id: &str) -> Result<Option<FlowAgent>, ApiError> {
    let rows = db
        .query(
            &format!("SELECT {COLUMNS} FROM a2a_flows WHERE id = ?"),
            &[id.into()],
        )
        .await
        .map_err(db_error)?;
    rows.first().map(FlowAgent::from_row).transpose()
}

/// The flow a key may call: `404` for an unknown flow and for another org's alike.
pub async fn flow_for(db: &impl Db, key: &Key, id: &str) -> Result<FlowAgent, ApiError> {
    match flow_by_id(db, id).await? {
        Some(flow) if flow.org_id == key.org_id => Ok(flow),
        _ => Err(ApiError::not_found(format!("no A2A flow {id}"))),
    }
}

// ---- admin routes ---------------------------------------------------------------------------

/// `true` for `/v1/a2a/flows` and `/v1/a2a/flows/{name}`.
pub fn is_flows_path(path: &str) -> bool {
    let segments: Vec<&str> = path.trim_matches('/').split('/').collect();
    matches!(
        segments.as_slice(),
        ["v1", "a2a", "flows"] | ["v1", "a2a", "flows", _]
    )
}

/// Runs one gated flow route (`super::a2a_policy` has its role).
#[allow(clippy::too_many_arguments)]
pub async fn handle(
    db: &impl Db,
    host: &impl FlowHost,
    caller: &Principal,
    policy: &OrgPolicy,
    method: &str,
    body: &Value,
    origin: &str,
    now_ms: i64,
    request_id: &str,
) -> Result<(u16, Value), ApiError> {
    let target = policy.target.as_deref().unwrap_or_default();
    match method {
        "GET" => Ok((200, list(db, caller, origin).await?)),
        "PUT" => put(db, host, caller, target, body, origin, now_ms, request_id).await,
        "DELETE" => Ok((200, delete(db, caller, target, request_id).await?)),
        _ => Err(ApiError::not_found(format!("no route for {method} flows"))),
    }
}

async fn list(db: &impl Db, caller: &Principal, origin: &str) -> Result<Value, ApiError> {
    let rows = db
        .query(
            &format!("SELECT {COLUMNS} FROM a2a_flows WHERE org_id = ? ORDER BY name"),
            &[caller.org_id.as_str().into()],
        )
        .await
        .map_err(db_error)?;
    let flows = rows
        .iter()
        .map(|row| FlowAgent::from_row(row).map(|flow| flow.view(origin)))
        .collect::<Result<Vec<_>, _>>()?;
    Ok(json!({ "flows": flows }))
}

#[allow(clippy::too_many_arguments)]
async fn put(
    db: &impl Db,
    host: &impl FlowHost,
    caller: &Principal,
    name: &str,
    body: &Value,
    origin: &str,
    now_ms: i64,
    request_id: &str,
) -> Result<(u16, Value), ApiError> {
    let name = checked_name(name)?;
    let Some(object) = body.as_object() else {
        return Err(bad("the body is a JSON object"));
    };
    const FIELDS: &[&str] = &["flow", "description", "input", "inputs", "skills"];
    if let Some(field) = object.keys().find(|k| !FIELDS.contains(&k.as_str())) {
        return Err(bad(format!("unknown field {field}")));
    }
    let flow = object
        .get("flow")
        .and_then(Value::as_str)
        .filter(|flow| !flow.trim().is_empty())
        .ok_or_else(|| bad("flow (the flow file, YAML) is required"))?;
    if flow.len() > MAX_FLOW_BYTES {
        return Err(bad(format!("flow is over {MAX_FLOW_BYTES} bytes")));
    }
    let description = match object.get("description") {
        None | Some(Value::Null) => None,
        Some(Value::String(text)) if text.len() <= MAX_DESCRIPTION => Some(text.as_str()),
        Some(_) => {
            return Err(bad(format!(
                "description is text of at most {MAX_DESCRIPTION} bytes"
            )));
        }
    };
    let input = match object.get("input") {
        None | Some(Value::Null) => None,
        Some(Value::String(input)) => Some(input.as_str()),
        Some(_) => return Err(bad("input is the name of one of the flow's inputs")),
    };
    let defaults = match object.get("inputs") {
        None | Some(Value::Null) => Map::new(),
        Some(Value::Object(map)) => map.clone(),
        Some(_) => return Err(bad("inputs is an object")),
    };
    if Value::Object(defaults.clone()).to_string().len() > MAX_INPUTS_BYTES {
        return Err(bad(format!("inputs is over {MAX_INPUTS_BYTES} bytes")));
    }
    let skills = parse_skills(object.get("skills"))?;

    // The Flow DO parses the file and runs its load-time checks.
    let checked = host.check(flow).await.map_err(|error| {
        if (400..500).contains(&error.status) {
            bad(format!("the flow file is refused: {}", error.message))
        } else {
            error
        }
    })?;
    let flow_name = checked["flow"]
        .as_str()
        .ok_or_else(|| ApiError::internal("a2a flows: the check named no flow"))?
        .to_owned();
    let declared = checked["inputs"].as_object().cloned().unwrap_or_default();
    if let Some(input) = input {
        match declared.get(input) {
            Some(spec) if spec["type"] == "string" => {}
            Some(_) => return Err(bad(format!("input {input} is not a string input"))),
            None => return Err(bad(format!("the flow has no input {input}"))),
        }
    }
    if let Some(unknown) = defaults.keys().find(|key| !declared.contains_key(*key)) {
        return Err(bad(format!("the flow has no input {unknown}")));
    }
    if let Some(input) = input
        && defaults.contains_key(input)
    {
        return Err(bad(format!(
            "input {input} is filled by a message's text; leave it out of inputs"
        )));
    }
    let description = description
        .map(str::to_owned)
        .or_else(|| checked["description"].as_str().map(str::to_owned))
        .unwrap_or_default();

    let existing = db
        .query(
            "SELECT id FROM a2a_flows WHERE org_id = ? AND name = ?",
            &[caller.org_id.as_str().into(), name.into()],
        )
        .await
        .map_err(db_error)?;
    let (id, status) = match existing.first() {
        Some(row) => (text(row, "id").map_err(db_error)?, 200),
        None => {
            let count = db
                .query(
                    "SELECT COUNT(*) AS n FROM a2a_flows WHERE org_id = ?",
                    &[caller.org_id.as_str().into()],
                )
                .await
                .map_err(db_error)?;
            if count.first().and_then(|r| opt_int(r, "n")).unwrap_or(0) >= MAX_FLOWS_PER_ORG {
                return Err(ApiError::new(
                    409,
                    "limit_reached",
                    format!("an org publishes at most {MAX_FLOWS_PER_ORG} A2A flows"),
                ));
            }
            (new_id("afl")?, 201)
        }
    };
    db.execute(
        "INSERT INTO a2a_flows (id, org_id, name, description, flow, flow_name, input, \
         inputs_json, skills_json, created_by_user_id, created_at_ms, updated_at_ms) \
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?) \
         ON CONFLICT (id) DO UPDATE SET description = excluded.description, \
         flow = excluded.flow, flow_name = excluded.flow_name, input = excluded.input, \
         inputs_json = excluded.inputs_json, skills_json = excluded.skills_json, \
         updated_at_ms = excluded.updated_at_ms",
        &[
            id.as_str().into(),
            caller.org_id.as_str().into(),
            name.into(),
            description.as_str().into(),
            flow.into(),
            flow_name.as_str().into(),
            input.map_or(Param::Null, Param::from),
            Value::Object(defaults).to_string().into(),
            skills.to_string().into(),
            caller.user_id.as_str().into(),
            now_ms.into(),
            now_ms.into(),
        ],
    )
    .await
    .map_err(db_error)?;
    audit::record(
        db,
        &Event::by(
            caller,
            "a2a_flow.set",
            "a2a_flow",
            &id,
            request_id,
            json!({ "name": name, "flow": flow_name }),
        ),
    )
    .await?;
    let stored = flow_by_id(db, &id)
        .await?
        .ok_or_else(|| ApiError::internal("a2a flows: the flow was not stored"))?;
    Ok((status, json!({ "flow": stored.view(origin) })))
}

async fn delete(
    db: &impl Db,
    caller: &Principal,
    name: &str,
    request_id: &str,
) -> Result<Value, ApiError> {
    let rows = db
        .query(
            "SELECT id FROM a2a_flows WHERE org_id = ? AND name = ?",
            &[caller.org_id.as_str().into(), name.into()],
        )
        .await
        .map_err(db_error)?;
    let Some(row) = rows.first() else {
        return Err(ApiError::not_found(format!("no A2A flow {name}")));
    };
    let id = text(row, "id").map_err(db_error)?;
    db.execute("DELETE FROM a2a_flows WHERE id = ?", &[id.as_str().into()])
        .await
        .map_err(db_error)?;
    audit::record(
        db,
        &Event::by(
            caller,
            "a2a_flow.delete",
            "a2a_flow",
            &id,
            request_id,
            json!({ "name": name }),
        ),
    )
    .await?;
    Ok(json!({ "deleted": name }))
}

// ---- the task a run is ----------------------------------------------------------------------

/// The artifact id of a step's output.
fn artifact_id(path: &str, iteration: u32) -> String {
    if iteration == 0 {
        format!("step:{path}")
    } else {
        format!("step:{path}:{iteration}")
    }
}

/// One artifact per step that succeeded with an output, in the order of the run's rows.
pub fn step_artifacts(state: &FlowState) -> Vec<Artifact> {
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for row in &state.steps {
        let Some(output) = row.output.as_ref().filter(|o| !o.is_null()) else {
            continue;
        };
        if row.status != "succeeded" {
            continue;
        }
        let path = state
            .graph
            .iter()
            .find(|node| node.id == row.step_id)
            .map_or(row.step_id.as_str(), |node| node.path.as_str());
        let id = artifact_id(path, row.iteration);
        if !seen.insert(id.clone()) {
            continue;
        }
        let mut metadata = Metadata::new();
        metadata.insert("stepId".to_owned(), json!(row.step_id));
        metadata.insert("iteration".to_owned(), json!(row.iteration));
        metadata.insert("attempt".to_owned(), json!(row.attempt));
        out.push(Artifact {
            artifact_id: id,
            name: Some(path.to_owned()),
            description: None,
            parts: vec![Part::data(output.clone())],
            metadata: Some(metadata),
            extensions: Vec::new(),
        });
    }
    out
}

fn numbered(mut envelopes: Vec<Envelope>, seq: &mut u64) -> Vec<Envelope> {
    for envelope in &mut envelopes {
        *seq += 1;
        envelope.seq = *seq;
    }
    envelopes
}

/// The time of the run's last change, for the replayed events.
fn state_ts(state: &Value) -> String {
    let ms = state["updated_ms"]
        .as_u64()
        .or_else(|| state["created_ms"].as_u64())
        .unwrap_or(0);
    format_timestamp(ms)
}

/// The task a run is: its replayed events, projected, and its step outputs as artifacts.
pub fn flow_task(
    task_id: &str,
    run_id: &str,
    state: &FlowState,
    author: Actor,
    ts: &str,
    history_length: Option<i32>,
) -> Task {
    let mut mapper = FlowTurnMapper::new(run_id, task_id);
    let mut seq = 0;
    let envelopes = numbered(mapper.start(state, author, ts), &mut seq);
    let mut task = project(task_id, run_id, &envelopes, &[], history_length);
    task.artifacts = step_artifacts(state);
    task
}

/// A run's state as the Flow DO answers it, read.
fn parse_state(value: Value) -> Result<FlowState, RpcError> {
    serde_json::from_value(value)
        .map_err(|error| RpcError::new(codes::INTERNAL_ERROR, format!("flow state: {error}")))
}

/// One streaming call's view of a run: the task first, then what changed on every read.
pub struct FlowStream {
    id: Id,
    task_id: String,
    run_id: String,
    author: Actor,
    history_length: Option<i32>,
    extensions: bool,
    mapper: FlowTurnMapper,
    /// After the first read.
    a2a: Option<TurnA2a>,
    seq: u64,
    sent: BTreeSet<String>,
    done: bool,
}

impl FlowStream {
    pub fn new(
        id: Id,
        task_id: impl Into<String>,
        run_id: impl Into<String>,
        author: Actor,
        history_length: Option<i32>,
    ) -> Self {
        let task_id = task_id.into();
        let run_id = run_id.into();
        Self {
            mapper: FlowTurnMapper::new(run_id.clone(), task_id.clone()),
            id,
            task_id,
            run_id,
            author,
            history_length,
            extensions: true,
            a2a: None,
            seq: 0,
            sent: BTreeSet::new(),
            done: false,
        }
    }

    /// Leaves our extension's content out unless `on` (`a2a_edge::server::ext`).
    pub fn with_extensions(mut self, on: bool) -> Self {
        self.extensions = on;
        self
    }

    /// `true` when the stream sends our extension's content.
    pub fn extensions(&self) -> bool {
        self.extensions
    }

    /// The run the stream reads.
    pub fn run_id(&self) -> &str {
        &self.run_id
    }

    /// `true` once the stream has said all it will: the run ended or waits on a gate.
    pub fn done(&self) -> bool {
        self.done
    }

    fn send(&self, item: StreamResponse) -> String {
        let item = if self.extensions {
            Some(item)
        } else {
            a2a_edge::server::ext::item(item)
        };
        item.map(|item| frame(&self.id, &item)).unwrap_or_default()
    }

    /// One read of the run's state in, the SSE text to send out (may be empty).
    pub fn read(&mut self, state: &FlowState, ts: &str) -> String {
        if self.done {
            return String::new();
        }
        let artifacts = step_artifacts(state);
        let Some(a2a) = self.a2a.as_mut() else {
            let envelopes = numbered(
                self.mapper.start(state, self.author.clone(), ts),
                &mut self.seq,
            );
            let mut task = project(
                &self.task_id,
                &self.run_id,
                &envelopes,
                &[],
                self.history_length,
            );
            let mut a2a = TurnA2a::new(&self.task_id, &self.run_id);
            for envelope in &envelopes {
                a2a.push(envelope);
            }
            self.sent = artifacts.iter().map(|a| a.artifact_id.clone()).collect();
            task.artifacts = artifacts;
            self.done = task.status.state.is_terminal();
            self.a2a = Some(a2a);
            return self.send(StreamResponse::Task(task));
        };
        let envelopes = numbered(self.mapper.observe(state, ts), &mut self.seq);
        let mut items = Vec::new();
        for artifact in artifacts {
            if self.sent.insert(artifact.artifact_id.clone()) {
                items.push(StreamResponse::ArtifactUpdate(TaskArtifactUpdateEvent {
                    task_id: self.task_id.clone(),
                    context_id: self.run_id.clone(),
                    artifact,
                    append: None,
                    last_chunk: Some(true),
                    metadata: None,
                }));
            }
        }
        let mut done = false;
        for envelope in &envelopes {
            let pushed = a2a.push(envelope);
            if !pushed.is_empty() && a2a.ended() {
                done = true;
            }
            items.extend(pushed);
        }
        self.done = done;
        items.into_iter().map(|item| self.send(item)).collect()
    }

    /// [`Self::read`] over the Flow DO's answer (`None`: the run has not started yet).
    pub fn read_value(&mut self, state: Option<Value>) -> Result<String, RpcError> {
        match state {
            None => Ok(String::new()),
            Some(value) => {
                let ts = state_ts(&value);
                let state = parse_state(value)?;
                Ok(self.read(&state, &ts))
            }
        }
    }
}

// ---- the JSON-RPC methods -------------------------------------------------------------------

/// One flow task's row.
struct Run {
    run_id: String,
}

/// The JSON-RPC methods of one published flow, for one key.
pub struct FlowBackend<'a, D, H> {
    pub db: &'a D,
    pub host: &'a H,
    pub key: &'a Key,
    pub flow: &'a FlowAgent,
    pub now_ms: i64,
}

impl<D: Db, H: FlowHost> FlowBackend<'_, D, H> {
    /// The caller's org's task of this flow, or `TaskNotFoundError`.
    async fn own_task(&self, task_id: &str) -> Result<Run, RpcError> {
        let rows = self
            .db
            .query(
                "SELECT thread_id FROM a2a_tasks WHERE task_id = ? AND org_id = ? AND agent_id = ?",
                &[
                    task_id.into(),
                    self.key.org_id.as_str().into(),
                    self.flow.id.as_str().into(),
                ],
            )
            .await
            .map_err(|error| internal(db_error(error)))?;
        match rows.first() {
            Some(row) => Ok(Run {
                run_id: text(row, "thread_id").map_err(|e| internal(db_error(e)))?,
            }),
            None => Err(task_not_found(task_id)),
        }
    }

    async fn project(
        &self,
        task_id: &str,
        run: &Run,
        history_length: Option<i32>,
    ) -> Result<Task, RpcError> {
        let state = self.host.state(&run.run_id).await.map_err(internal)?;
        Ok(match state {
            // Recorded, not started yet: submitted.
            None => project(task_id, &run.run_id, &[], &[], history_length),
            Some(value) => {
                let ts = state_ts(&value);
                let state = parse_state(value)?;
                flow_task(
                    task_id,
                    &run.run_id,
                    &state,
                    self.key.actor(),
                    &ts,
                    history_length,
                )
            }
        })
    }

    /// The run's inputs from a message: defaults, data parts, then the text.
    fn inputs(&self, message: &SendParams) -> Result<Map<String, Value>, RpcError> {
        if message.role != "ROLE_USER" {
            return Err(invalid_params("the message must have role ROLE_USER"));
        }
        if message.message_id.is_empty() || message.message_id.len() > 128 {
            return Err(invalid_params("messageId must be 1-128 characters"));
        }
        if message.parts.is_empty() || message.parts.len() > MAX_PARTS {
            return Err(invalid_params(format!("a message has 1-{MAX_PARTS} parts")));
        }
        let mut inputs = self.flow.inputs.clone();
        let mut texts = Vec::new();
        let mut data = false;
        for part in &message.parts {
            if let Some(text) = part_text(part)? {
                texts.push(text);
                continue;
            }
            match part.get("data") {
                Some(Value::Object(fields)) => {
                    data = true;
                    for (name, value) in fields {
                        if self.flow.input.as_deref() == Some(name.as_str()) {
                            return Err(invalid_params(format!(
                                "input {name} is the message's text"
                            )));
                        }
                        inputs.insert(name.clone(), value.clone());
                    }
                }
                Some(_) => {
                    return Err(invalid_params(
                        "a data part holds an object: the flow's inputs by name",
                    ));
                }
                None => {
                    return Err(RpcError::a2a(
                        A2aError::ContentTypeNotSupported,
                        "a flow takes text and data parts only",
                    ));
                }
            }
        }
        let text = texts.join("\n\n");
        if text.len() > MAX_TEXT_BYTES {
            return Err(invalid_params(format!(
                "the message's text is at most {MAX_TEXT_BYTES} bytes"
            )));
        }
        if !text.trim().is_empty() {
            let Some(input) = self.flow.input.as_deref() else {
                return Err(invalid_params(
                    "this flow takes its inputs in a data part; it has no text input",
                ));
            };
            inputs.insert(input.to_owned(), Value::String(text));
        } else if !data {
            return Err(invalid_params("the message has no text or data"));
        }
        if Value::Object(inputs.clone()).to_string().len() > MAX_INPUTS_BYTES + MAX_TEXT_BYTES {
            return Err(invalid_params("the message's inputs are too large"));
        }
        Ok(inputs)
    }

    /// The task a message makes: `(task id, run id)`. Started like `SendMessage`, so a retry
    /// starts nothing new.
    async fn start(&self, request: &SendParams) -> Result<(String, String), RpcError> {
        if request.push.is_some() {
            return Err(RpcError::a2a(
                A2aError::PushNotificationNotSupported,
                "a flow sends no push notifications; stream or poll its task",
            ));
        }
        if let Some(task_id) = request.task_id.as_deref() {
            self.own_task(task_id).await?;
            return Err(RpcError::a2a(
                A2aError::UnsupportedOperation,
                "a flow run takes no more input; send a new message",
            ));
        }
        if request.context_id.is_some() {
            return Err(RpcError::a2a(
                A2aError::UnsupportedOperation,
                "every message starts a new run of the flow; leave out contextId",
            ));
        }
        let inputs = self.inputs(request)?;
        let run_id = format!(
            "fr_{}",
            derived(&["a2a-flow", &self.key.id, &request.message_id])
        );
        let task_id = format!(
            "tk_{}",
            derived(&["a2a-flow-task", &self.key.id, &request.message_id])
        );
        let inserted = self
            .db
            .execute(
                "INSERT OR IGNORE INTO a2a_tasks (task_id, org_id, agent_id, thread_id, key_id, \
                 prev_task_id, created_at_ms) VALUES (?, ?, ?, ?, ?, NULL, ?)",
                &[
                    task_id.as_str().into(),
                    self.key.org_id.as_str().into(),
                    self.flow.id.as_str().into(),
                    run_id.as_str().into(),
                    self.key.id.as_str().into(),
                    self.now_ms.into(),
                ],
            )
            .await
            .map_err(|error| internal(db_error(error)))?
            > 0;
        if !inserted {
            // A retry: the same task, if it is this flow's.
            self.own_task(&task_id).await?;
        }
        if let Err(error) = self
            .host
            .start(&self.key.org_id, &run_id, &self.flow.flow, &inputs)
            .await
        {
            if inserted {
                let _ = self
                    .db
                    .execute(
                        "DELETE FROM a2a_tasks WHERE task_id = ?",
                        &[task_id.as_str().into()],
                    )
                    .await;
            }
            return Err(rpc_error(error));
        }
        Ok((task_id, run_id))
    }

    /// The task a streaming call reads, and its stream: for `SendStreamingMessage` the task
    /// the message makes, for `SubscribeToTask` the caller's task of this flow.
    pub async fn stream_target(
        &mut self,
        id: Id,
        call: StreamCall,
    ) -> Result<FlowStream, RpcError> {
        let (task_id, run_id, history_length) = match call {
            StreamCall::Send(params) => {
                let (task_id, run_id) = self.start(&params).await?;
                (task_id, run_id, params.history_length)
            }
            StreamCall::Subscribe(task_id) => {
                let run = self.own_task(&task_id).await?;
                (task_id, run.run_id, None)
            }
        };
        Ok(FlowStream::new(
            id,
            task_id,
            run_id,
            self.key.actor(),
            history_length,
        ))
    }
}

impl<D: Db, H: FlowHost> Backend for FlowBackend<'_, D, H> {
    async fn send_message(&mut self, request: SendParams) -> Result<SendMessageResponse, RpcError> {
        let (task_id, run_id) = self.start(&request).await?;
        let task = self
            .project(&task_id, &Run { run_id }, request.history_length)
            .await?;
        Ok(SendMessageResponse::Task(task))
    }

    async fn get_task(&mut self, request: GetTaskRequest) -> Result<Task, RpcError> {
        if request.history_length.is_some_and(|n| n < 0) {
            return Err(invalid_params("historyLength is at least 0"));
        }
        let run = self.own_task(&request.id).await?;
        self.project(&request.id, &run, request.history_length)
            .await
    }

    async fn list_tasks(
        &mut self,
        request: ListTasksRequest,
    ) -> Result<ListTasksResponse, RpcError> {
        let query = Query::new(request)?;
        let scan = if query.counts_rows() {
            query.page_size
        } else {
            MAX_PAGE_SIZE
        };
        let db_err = |error| internal(db_error(error));
        let mut sql = String::from(
            "SELECT task_id, thread_id, created_at_ms FROM a2a_tasks \
             WHERE org_id = ? AND agent_id = ?",
        );
        let mut params: Vec<Param> = vec![
            self.key.org_id.as_str().into(),
            self.flow.id.as_str().into(),
        ];
        if let Some(context) = query.context_id.as_deref() {
            sql.push_str(" AND thread_id = ?");
            params.push(context.into());
        }
        let total = if query.counts_rows() {
            let rows = self
                .db
                .query(
                    &sql.replacen("task_id, thread_id, created_at_ms", "COUNT(*) AS n", 1),
                    &params,
                )
                .await
                .map_err(db_err)?;
            rows.first()
                .and_then(|row| int(row, "n").ok())
                .and_then(|n| i32::try_from(n).ok())
        } else {
            None
        };
        if let Some(after) = &query.after {
            sql.push_str(" AND (created_at_ms < ? OR (created_at_ms = ? AND task_id < ?))");
            params.push(after.created_at_ms.into());
            params.push(after.created_at_ms.into());
            params.push(after.task_id.as_str().into());
        }
        sql.push_str(" ORDER BY created_at_ms DESC, task_id DESC LIMIT ?");
        params.push(i64::try_from(scan + 1).unwrap_or(i64::MAX).into());
        let rows = self.db.query(&sql, &params).await.map_err(db_err)?;
        let mut tasks = Vec::new();
        let mut last: Option<Cursor> = None;
        let mut more = rows.len() > scan;
        for (at, row) in rows.iter().take(scan).enumerate() {
            let task_id = text(row, "task_id").map_err(db_err)?;
            let run = Run {
                run_id: text(row, "thread_id").map_err(db_err)?,
            };
            let task = self.project(&task_id, &run, None).await?;
            last = Some(Cursor {
                created_at_ms: int(row, "created_at_ms").map_err(db_err)?,
                task_id,
            });
            if let Some(task) = query.keep(task) {
                tasks.push(task);
                if tasks.len() == query.page_size {
                    more = more || at + 1 < rows.len().min(scan);
                    break;
                }
            }
        }
        Ok(ListTasksResponse {
            tasks,
            next_page_token: match (more, last) {
                (true, Some(cursor)) => cursor.token(),
                _ => String::new(),
            },
            page_size: i32::try_from(query.page_size).ok(),
            total_size: total,
        })
    }

    async fn cancel_task(&mut self, request: TaskIdRequest) -> Result<Task, RpcError> {
        let run = self.own_task(&request.id).await?;
        let task = self.project(&request.id, &run, None).await?;
        if cancel::decide(&request.id, task.status.state)? == Cancel::AlreadyCanceled {
            return Ok(task);
        }
        self.host.cancel(&run.run_id).await.map_err(rpc_error)?;
        let task = self.project(&request.id, &run, None).await?;
        // It may have ended on its own meanwhile.
        cancel::decide(&request.id, task.status.state)?;
        Ok(task)
    }
}
