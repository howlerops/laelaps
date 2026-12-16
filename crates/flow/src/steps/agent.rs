//! The `agent` step: a task on a local, managed or outside (BYO) agent, with structured
//! output (PLAN §4.9).
//!
//! The engine renders the step's `prompt` from the run's inputs and the outputs of the steps
//! before it, and hands the host a [`StartStep`] with `kind: "agent"`. The host then:
//!
//! 1. reads who gets the task from `agent` ([`selection`]: `id:<agent>`, `label:<label>`,
//!    `skill:<skill>`, or a bare agent id) and picks one from the agents it knows
//!    ([`pick`]);
//! 2. loads the output schema when the step has one ([`schema_source`]: inline JSON, or a
//!    path or id it resolves), and refuses one this module cannot check ([`check_schema`]);
//! 3. starts the child task from [`task`]. The task carries the run's link ([`FlowLink`]): the
//!    run id, the step, the attempt and the `subagent_run_id` that the run's turn events use
//!    for this attempt (`sub_` + the attempt's idempotency key, as
//!    `protocol::mapping::flow_turn` names it), so the run's `SubagentStarted` /
//!    `SubagentFinished` / `SubagentError` and the child's own events (nested as
//!    `Raw{source: child}`) belong to this attempt. The idempotency key is the task's dedupe
//!    key too, so a start sent twice makes one task;
//! 4. reads the agent's final reply with [`reply`]. A reply that does not match the schema is
//!    sent back once with what was wrong ([`Reply::Correct`]); a second miss fails the
//!    attempt, which the step's `retries` may try again with a fresh task.
//!
//! The step's result is `steps.<id>.output`: the reply's JSON when the step has a schema,
//! else the reply's text. The row also keeps `task`, the child task's link, which the run's
//! `SubagentFinished` carries.
//!
//! **Schemas.** [`validate`] checks the keywords a step's output needs (`type`, `enum`,
//! `const`, `properties`, `required`, `additionalProperties`, `items`, the length, size and
//! number limits, `allOf` / `anyOf` / `oneOf` / `not`); annotations such as `title` and
//! `format` are read and ignored. A schema with any other keyword (`$ref`, `pattern`, ...) is
//! refused when the step starts, rather than half checked.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::engine::{StartStep, StepFailure, StepOutcome};
use crate::schema::{AgentRef, OutputSpec};

/// How many times a reply that misses the schema is sent back before the attempt fails.
pub const MAX_CORRECTIONS: u32 = 1;

/// How the step names its agent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "by", content = "value", rename_all = "lowercase")]
pub enum Selector {
    Id(String),
    Label(String),
    Skill(String),
}

/// Who gets the task, as the step's `agent` asks.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Selection {
    pub selector: Selector,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_hint: Option<String>,
    /// A harness the agent must run (`omp`, `claude`, ...).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub harness: Option<String>,
}

/// Reads the step's `agent`. The checker refuses a bad one when the flow loads, so this
/// fails only for a flow that skipped it.
pub fn selection(agent: &AgentRef) -> Result<Selection, String> {
    let text = agent.select().trim();
    let selector = match text.split_once(':') {
        Some(("id", rest)) => Selector::Id(rest.to_owned()),
        Some(("label", rest)) => Selector::Label(rest.to_owned()),
        Some(("skill", rest)) => Selector::Skill(rest.to_owned()),
        Some(_) => {
            return Err(format!(
                "`{text}` does not pick an agent: write id:<agent>, label:<label> or skill:<skill>"
            ));
        }
        None => Selector::Id(text.to_owned()),
    };
    let value = match &selector {
        Selector::Id(v) | Selector::Label(v) | Selector::Skill(v) => v,
    };
    if value.is_empty() {
        return Err(format!("`{text}` names no agent"));
    }
    let (model_hint, harness) = match agent {
        AgentRef::Select(_) => (None, None),
        AgentRef::Full {
            model_hint,
            harness,
            ..
        } => (model_hint.clone(), harness.clone()),
    };
    Ok(Selection {
        selector,
        model_hint,
        harness,
    })
}

/// An agent the host could hand the task to: a local or managed agent, or an outside agent
/// from the registry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Candidate {
    pub id: String,
    #[serde(default)]
    pub labels: Vec<String>,
    #[serde(default)]
    pub skills: Vec<String>,
    /// The harnesses it runs; empty when it does not say.
    #[serde(default)]
    pub harnesses: Vec<String>,
    /// Whether it can take a task now (online, not paused).
    pub available: bool,
}

impl Candidate {
    fn matches(&self, selector: &Selector) -> bool {
        match selector {
            Selector::Id(id) => &self.id == id,
            Selector::Label(label) => self.labels.iter().any(|l| l == label),
            Selector::Skill(skill) => self.skills.iter().any(|s| s == skill),
        }
    }
}

fn describe(selector: &Selector) -> String {
    match selector {
        Selector::Id(id) => format!("agent `{id}`"),
        Selector::Label(label) => format!("agent with the label `{label}`"),
        Selector::Skill(skill) => format!("agent with the skill `{skill}`"),
    }
}

/// The agent that gets the task: of those the selector and the harness match, an available
/// one, the lowest id first so the same run picks the same agent. No match fails the step;
/// matches that are all unavailable fail it in a way `retries` may try again.
pub fn pick<'a>(
    selection: &Selection,
    candidates: &'a [Candidate],
) -> Result<&'a Candidate, StepFailure> {
    let mut matching: Vec<&Candidate> = candidates
        .iter()
        .filter(|c| c.matches(&selection.selector))
        .collect();
    if matching.is_empty() {
        return Err(StepFailure::new(
            format!("there is no {}", describe(&selection.selector)),
            false,
        ));
    }
    if let Some(harness) = &selection.harness {
        matching.retain(|c| c.harnesses.iter().any(|h| h == harness));
        if matching.is_empty() {
            return Err(StepFailure::new(
                format!(
                    "no {} runs the harness `{harness}`",
                    describe(&selection.selector)
                ),
                false,
            ));
        }
    }
    matching.sort_by(|a, b| a.id.cmp(&b.id));
    matching.into_iter().find(|c| c.available).ok_or_else(|| {
        StepFailure::new(
            format!("every {} is busy or offline", describe(&selection.selector)),
            true,
        )
    })
}

/// Where the output schema comes from.
#[derive(Debug, Clone, PartialEq)]
pub enum SchemaSource<'a> {
    /// The schema written in the flow file as JSON.
    Inline(Map<String, Value>),
    /// A path or id the host resolves.
    Named(&'a str),
}

/// Reads `output.schema`: JSON text that starts with `{` is the schema itself; anything else
/// names one.
pub fn schema_source(spec: &OutputSpec) -> Result<SchemaSource<'_>, String> {
    schema_source_text(&spec.schema)
}

/// [`schema_source`] for the text itself (a judge's `judge.schema` reads the same way).
pub fn schema_source_text(text: &str) -> Result<SchemaSource<'_>, String> {
    let text = text.trim();
    if !text.starts_with('{') {
        return Ok(SchemaSource::Named(text));
    }
    match serde_json::from_str::<Value>(text) {
        Ok(Value::Object(schema)) => Ok(SchemaSource::Inline(schema)),
        Ok(_) => Err("output.schema is not a JSON Schema object".to_owned()),
        Err(error) => Err(format!("output.schema is not JSON: {error}")),
    }
}

/// Keywords that change nothing about which values pass.
const ANNOTATIONS: &[&str] = &[
    "$schema",
    "$id",
    "$comment",
    "title",
    "description",
    "default",
    "examples",
    "format",
    "deprecated",
    "readOnly",
    "writeOnly",
];

/// Keywords [`validate`] checks.
const CHECKED: &[&str] = &[
    "type",
    "enum",
    "const",
    "properties",
    "required",
    "additionalProperties",
    "items",
    "minItems",
    "maxItems",
    "uniqueItems",
    "minLength",
    "maxLength",
    "minProperties",
    "maxProperties",
    "minimum",
    "maximum",
    "exclusiveMinimum",
    "exclusiveMaximum",
    "multipleOf",
    "allOf",
    "anyOf",
    "oneOf",
    "not",
];

const TYPES: &[&str] = &[
    "null", "boolean", "object", "array", "number", "integer", "string",
];

/// Refuses a schema [`validate`] cannot check fully: an unknown keyword, or a known one of
/// the wrong shape. `path` names where it is (`""` for the top).
pub fn check_schema(schema: &Map<String, Value>) -> Result<(), String> {
    check_at(schema, "")
}

fn check_sub(value: &Value, path: &str) -> Result<(), String> {
    match value {
        Value::Object(map) => check_at(map, path),
        Value::Bool(_) => Ok(()),
        _ => Err(format!("{} is not a schema", show(path))),
    }
}

fn show(path: &str) -> String {
    if path.is_empty() {
        "the schema".to_owned()
    } else {
        format!("`{path}`")
    }
}

fn check_at(schema: &Map<String, Value>, path: &str) -> Result<(), String> {
    for (key, value) in schema {
        let here = if path.is_empty() {
            key.clone()
        } else {
            format!("{path}/{key}")
        };
        if ANNOTATIONS.contains(&key.as_str()) {
            continue;
        }
        if !CHECKED.contains(&key.as_str()) {
            return Err(format!(
                "the output schema uses `{key}`{}, which flows do not check yet",
                if path.is_empty() {
                    String::new()
                } else {
                    format!(" at `{path}`")
                }
            ));
        }
        let bad = || format!("`{here}` has the wrong shape");
        match key.as_str() {
            "type" => {
                let names: Vec<&Value> = match value {
                    Value::Array(list) if !list.is_empty() => list.iter().collect(),
                    other => vec![other],
                };
                for name in names {
                    if !name.as_str().is_some_and(|n| TYPES.contains(&n)) {
                        return Err(bad());
                    }
                }
            }
            "enum" if !value.is_array() => return Err(bad()),
            "properties" => {
                let map = value.as_object().ok_or_else(bad)?;
                for (name, sub) in map {
                    check_sub(sub, &format!("{here}/{name}"))?;
                }
            }
            "required" => {
                if !value
                    .as_array()
                    .is_some_and(|l| l.iter().all(Value::is_string))
                {
                    return Err(bad());
                }
            }
            "additionalProperties" | "items" | "not" => check_sub(value, &here)?,
            "allOf" | "anyOf" | "oneOf" => {
                let list = value.as_array().filter(|l| !l.is_empty()).ok_or_else(bad)?;
                for (i, sub) in list.iter().enumerate() {
                    check_sub(sub, &format!("{here}/{i}"))?;
                }
            }
            "uniqueItems" if !value.is_boolean() => return Err(bad()),
            "minItems" | "maxItems" | "minLength" | "maxLength" | "minProperties"
            | "maxProperties"
                if !value.is_u64() =>
            {
                return Err(bad());
            }
            "minimum" | "maximum" | "exclusiveMinimum" | "exclusiveMaximum"
                if !value.is_number() =>
            {
                return Err(bad());
            }
            "multipleOf" if !value.as_f64().is_some_and(|n| n > 0.0) => return Err(bad()),
            _ => {}
        }
    }
    Ok(())
}

/// What is wrong with `value` for `schema`, one line each with its JSON Pointer (`/` is the
/// whole reply); empty when it matches. The schema must have passed [`check_schema`].
pub fn validate(schema: &Map<String, Value>, value: &Value) -> Vec<String> {
    let mut out = Vec::new();
    check(schema, value, "", &mut out);
    out
}

fn at(pointer: &str) -> &str {
    if pointer.is_empty() { "/" } else { pointer }
}

fn type_of(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Number(n) if is_integer(n) => "integer",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}

fn is_integer(n: &serde_json::Number) -> bool {
    n.is_i64() || n.is_u64() || n.as_f64().is_some_and(|f| f.fract() == 0.0)
}

fn has_type(value: &Value, name: &str) -> bool {
    match name {
        "integer" => matches!(value, Value::Number(n) if is_integer(n)),
        "number" => value.is_number(),
        other => type_of(value) == other,
    }
}

/// JSON Schema equality: numbers compare by value, so `1` equals `1.0`.
fn same(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => x.as_f64() == y.as_f64(),
        (Value::Array(x), Value::Array(y)) => {
            x.len() == y.len() && x.iter().zip(y).all(|(a, b)| same(a, b))
        }
        (Value::Object(x), Value::Object(y)) => {
            x.len() == y.len() && x.iter().all(|(k, v)| y.get(k).is_some_and(|w| same(v, w)))
        }
        _ => a == b,
    }
}

fn check_value(schema: &Value, value: &Value, pointer: &str, out: &mut Vec<String>) {
    match schema {
        Value::Bool(true) => {}
        Value::Bool(false) => out.push(format!("{}: nothing is allowed here", at(pointer))),
        Value::Object(map) => check(map, value, pointer, out),
        _ => {}
    }
}

fn passes(schema: &Value, value: &Value, pointer: &str) -> bool {
    let mut errors = Vec::new();
    check_value(schema, value, pointer, &mut errors);
    errors.is_empty()
}

fn escape(name: &str) -> String {
    name.replace('~', "~0").replace('/', "~1")
}

fn check(schema: &Map<String, Value>, value: &Value, pointer: &str, out: &mut Vec<String>) {
    let here = at(pointer);
    if let Some(types) = schema.get("type") {
        let names: Vec<&str> = match types {
            Value::Array(list) => list.iter().filter_map(Value::as_str).collect(),
            Value::String(name) => vec![name.as_str()],
            _ => Vec::new(),
        };
        if !names.iter().any(|n| has_type(value, n)) {
            out.push(format!(
                "{here}: is {}, but must be {}",
                type_of(value),
                names.join(" or ")
            ));
            return;
        }
    }
    if let Some(Value::Array(allowed)) = schema.get("enum")
        && !allowed.iter().any(|a| same(a, value))
    {
        let list: Vec<String> = allowed.iter().map(Value::to_string).collect();
        out.push(format!("{here}: must be one of {}", list.join(", ")));
    }
    if let Some(expected) = schema.get("const")
        && !same(expected, value)
    {
        out.push(format!("{here}: must be {expected}"));
    }
    match value {
        Value::Object(fields) => check_object(schema, fields, pointer, out),
        Value::Array(items) => check_array(schema, items, pointer, out),
        Value::String(text) => {
            let len = text.chars().count() as u64;
            if let Some(min) = schema.get("minLength").and_then(Value::as_u64)
                && len < min
            {
                out.push(format!("{here}: must be at least {min} characters"));
            }
            if let Some(max) = schema.get("maxLength").and_then(Value::as_u64)
                && len > max
            {
                out.push(format!("{here}: must be at most {max} characters"));
            }
        }
        Value::Number(n) => check_number(schema, n.as_f64().unwrap_or(0.0), here, out),
        _ => {}
    }
    if let Some(Value::Array(all)) = schema.get("allOf") {
        for sub in all {
            check_value(sub, value, pointer, out);
        }
    }
    if let Some(Value::Array(any)) = schema.get("anyOf")
        && !any.iter().any(|sub| passes(sub, value, pointer))
    {
        out.push(format!("{here}: matches none of anyOf"));
    }
    if let Some(Value::Array(one)) = schema.get("oneOf") {
        let count = one.iter().filter(|sub| passes(sub, value, pointer)).count();
        if count != 1 {
            out.push(format!(
                "{here}: must match exactly one of oneOf, and matches {count}"
            ));
        }
    }
    if let Some(sub) = schema.get("not")
        && passes(sub, value, pointer)
    {
        out.push(format!("{here}: matches the schema under `not`"));
    }
}

fn check_number(schema: &Map<String, Value>, n: f64, here: &str, out: &mut Vec<String>) {
    let limit = |key: &str| schema.get(key).and_then(Value::as_f64);
    if let Some(min) = limit("minimum")
        && n < min
    {
        out.push(format!("{here}: must be at least {min}"));
    }
    if let Some(max) = limit("maximum")
        && n > max
    {
        out.push(format!("{here}: must be at most {max}"));
    }
    if let Some(min) = limit("exclusiveMinimum")
        && n <= min
    {
        out.push(format!("{here}: must be more than {min}"));
    }
    if let Some(max) = limit("exclusiveMaximum")
        && n >= max
    {
        out.push(format!("{here}: must be less than {max}"));
    }
    if let Some(step) = limit("multipleOf") {
        let ratio = n / step;
        if (ratio - ratio.round()).abs() > 1e-9 {
            out.push(format!("{here}: must be a multiple of {step}"));
        }
    }
}

fn check_object(
    schema: &Map<String, Value>,
    fields: &Map<String, Value>,
    pointer: &str,
    out: &mut Vec<String>,
) {
    let here = at(pointer);
    if let Some(Value::Array(required)) = schema.get("required") {
        for name in required.iter().filter_map(Value::as_str) {
            if !fields.contains_key(name) {
                out.push(format!("{here}: is missing the required field `{name}`"));
            }
        }
    }
    let properties = schema.get("properties").and_then(Value::as_object);
    for (name, value) in fields {
        let child = format!("{pointer}/{}", escape(name));
        match properties.and_then(|p| p.get(name)) {
            Some(sub) => check_value(sub, value, &child, out),
            None => match schema.get("additionalProperties") {
                Some(Value::Bool(false)) => {
                    out.push(format!(
                        "{here}: has the field `{name}`, which is not allowed"
                    ));
                }
                Some(sub) => check_value(sub, value, &child, out),
                None => {}
            },
        }
    }
    let count = fields.len() as u64;
    if let Some(min) = schema.get("minProperties").and_then(Value::as_u64)
        && count < min
    {
        out.push(format!("{here}: must have at least {min} fields"));
    }
    if let Some(max) = schema.get("maxProperties").and_then(Value::as_u64)
        && count > max
    {
        out.push(format!("{here}: must have at most {max} fields"));
    }
}

fn check_array(schema: &Map<String, Value>, items: &[Value], pointer: &str, out: &mut Vec<String>) {
    let here = at(pointer);
    if let Some(sub) = schema.get("items") {
        for (i, item) in items.iter().enumerate() {
            check_value(sub, item, &format!("{pointer}/{i}"), out);
        }
    }
    let count = items.len() as u64;
    if let Some(min) = schema.get("minItems").and_then(Value::as_u64)
        && count < min
    {
        out.push(format!("{here}: must have at least {min} items"));
    }
    if let Some(max) = schema.get("maxItems").and_then(Value::as_u64)
        && count > max
    {
        out.push(format!("{here}: must have at most {max} items"));
    }
    if schema.get("uniqueItems") == Some(&Value::Bool(true)) {
        for (i, a) in items.iter().enumerate() {
            if items[..i].iter().any(|b| same(a, b)) {
                out.push(format!("{here}: item {i} is a repeat"));
                break;
            }
        }
    }
}

/// The child task's place in the flow run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FlowLink {
    pub run_id: String,
    pub step_id: String,
    pub iteration: u32,
    pub attempt: u32,
    /// The attempt's id in the run's turn events (`sub_` + the idempotency key).
    pub subagent_run_id: String,
    /// The attempt's idempotency key: the task's dedupe key.
    pub idempotency_key: String,
}

/// The attempt's `subagent_run_id` in the run's turn events.
pub fn subagent_run_id(idempotency_key: &str) -> String {
    format!("sub_{idempotency_key}")
}

/// The child task the host starts for an agent step's attempt.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AgentTask {
    pub agent_id: String,
    /// The first message: the rendered prompt, then the output schema when there is one.
    pub prompt: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_hint: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub harness: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schema: Option<Map<String, Value>>,
    pub link: FlowLink,
}

/// The task for `start` on `agent`, with the output schema already loaded (and checked with
/// [`check_schema`]).
pub fn task(
    start: &StartStep,
    selection: &Selection,
    agent: &Candidate,
    schema: Option<&Map<String, Value>>,
) -> Result<AgentTask, String> {
    let prompt = start
        .prompt
        .as_deref()
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .ok_or_else(|| format!("step {} has no prompt to send", start.step_ref.step_id))?;
    if let Some(schema) = schema {
        check_schema(schema)?;
    }
    Ok(AgentTask {
        agent_id: agent.id.clone(),
        prompt: match schema {
            Some(schema) => format!("{prompt}\n\n{}", schema_instructions(schema)),
            None => prompt.to_owned(),
        },
        model_hint: selection.model_hint.clone(),
        harness: selection.harness.clone(),
        schema: schema.cloned(),
        link: FlowLink {
            run_id: start.run_id.clone(),
            step_id: start.step_ref.step_id.clone(),
            iteration: start.step_ref.iteration,
            attempt: start.step_ref.attempt,
            subagent_run_id: subagent_run_id(&start.idempotency_key),
            idempotency_key: start.idempotency_key.clone(),
        },
    })
}

fn schema_instructions(schema: &Map<String, Value>) -> String {
    let text = serde_json::to_string_pretty(schema).unwrap_or_default();
    format!(
        "End with your answer as one JSON value that matches this JSON Schema, in a ```json \
         block or on its own:\n```json\n{text}\n```"
    )
}

/// The JSON in a reply: the whole text, else its last ```json (or bare ```) block, else the
/// span from its first `{` to its last `}`.
pub fn extract(text: &str) -> Result<Value, String> {
    let trimmed = text.trim();
    if let Ok(value) = serde_json::from_str(trimmed) {
        return Ok(value);
    }
    let mut last = None;
    let mut rest = trimmed;
    while let Some(start) = rest.find("```") {
        let after = &rest[start + 3..];
        let Some(end) = after.find("```") else { break };
        let block = &after[..end];
        let body = match block.split_once('\n') {
            Some((lang, body)) if lang.trim().is_empty() || lang.trim() == "json" => body,
            _ => "",
        };
        if !body.trim().is_empty() {
            last = Some(body);
        }
        rest = &after[end + 3..];
    }
    if let Some(body) = last {
        return serde_json::from_str(body.trim())
            .map_err(|error| format!("the ```json block is not JSON: {error}"));
    }
    if let (Some(open), Some(close)) = (trimmed.find('{'), trimmed.rfind('}'))
        && open < close
        && let Ok(value) = serde_json::from_str(&trimmed[open..=close])
    {
        return Ok(value);
    }
    Err("the reply holds no JSON".to_owned())
}

/// What the host does with the agent's final reply.
#[derive(Debug, Clone, PartialEq)]
pub enum Reply {
    /// Complete the attempt with this.
    Done(StepOutcome),
    /// Send `message` to the same task and read its next reply with `corrections + 1`.
    Correct { message: String },
}

/// Reads the agent's final reply. `corrections` is how many times this attempt's task has
/// already been sent back.
pub fn reply(task: &AgentTask, text: &str, corrections: u32) -> Reply {
    let output = match &task.schema {
        None => Ok(Value::String(text.to_owned())),
        Some(schema) => extract(text).and_then(|value| {
            let errors = validate(schema, &value);
            if errors.is_empty() {
                Ok(value)
            } else {
                Err(errors.join("\n"))
            }
        }),
    };
    match output {
        Ok(value) => Reply::Done(succeeded(task, value)),
        Err(problem) if corrections < MAX_CORRECTIONS => Reply::Correct {
            message: format!(
                "Your answer does not match the output schema:\n{problem}\n\nReply again with \
                 only the corrected JSON."
            ),
        },
        Err(problem) => Reply::Done(StepOutcome::Failed(StepFailure::new(
            format!(
                "the agent's answer still did not match the output schema after {MAX_CORRECTIONS} correction: {}",
                problem.replace('\n', "; ")
            ),
            true,
        ))),
    }
}

/// The child task's ids, once the host has made it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChildTask {
    pub agent_id: String,
    pub thread_id: String,
    pub task_id: String,
}

fn succeeded(task: &AgentTask, output: Value) -> StepOutcome {
    let mut fields = Map::new();
    fields.insert("output".into(), output);
    fields.insert(
        "subagent_run_id".into(),
        task.link.subagent_run_id.clone().into(),
    );
    StepOutcome::Succeeded(fields)
}

/// Adds the child task's ids to a finished attempt's fields (`task`), so the step row and the
/// run's `SubagentFinished` link to it.
pub fn with_child(outcome: StepOutcome, child: &ChildTask) -> StepOutcome {
    match outcome {
        StepOutcome::Succeeded(mut fields) => {
            fields.insert(
                "task".into(),
                serde_json::to_value(child).unwrap_or(Value::Null),
            );
            StepOutcome::Succeeded(fields)
        }
        failed => failed,
    }
}
