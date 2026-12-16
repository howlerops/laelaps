//! The flow file format (PLAN §4.9): serde types, the JSON Schema, and load-time checks.
//!
//! A step is one YAML mapping with an `id`, a few shared fields, and exactly one key
//! that says what kind of step it is (`agent`, `loop`, `run`, ...). The one allowed
//! pair is `agent` + `judge`: a judge is an agent step whose output must match a
//! verdict schema. [`Flow::from_yaml`] parses and then runs every check in
//! [`validate`], so a flow that loads is one the engine can run.

mod duration;
mod validate;

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::fmt;

use schemars::{JsonSchema, Schema, SchemaGenerator, json_schema};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::Value;

pub use duration::Duration;
pub use validate::Problem;

/// A flow file.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Flow {
    /// The flow's name: lower case letters, digits, `-`, `_` and `.`.
    pub flow: String,
    /// The version of this flow definition, bumped by its author.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Named inputs, readable in expressions as `inputs.<name>`.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub inputs: BTreeMap<String, Input>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub budget: Option<Budget>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace: Option<Workspace>,
    pub steps: Vec<Step>,
}

/// A flow input: a bare type (`repo: string`) or the long form with a default.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum Input {
    Type(InputType),
    Full {
        #[serde(rename = "type")]
        ty: InputType,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        default: Option<Value>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        description: Option<String>,
    },
}

impl Input {
    pub fn ty(&self) -> InputType {
        match self {
            Input::Type(t) | Input::Full { ty: t, .. } => *t,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum InputType {
    String,
    Number,
    Integer,
    Boolean,
    List,
    Object,
}

/// Limits checked before every step (PLAN §4.9 Guardrails).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Budget {
    /// Spend limit in US dollars: container usage plus model spend.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usd: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wall_clock: Option<Duration>,
    /// Agent and judge attempts the run may start, a subflow's included.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_agent_tasks: Option<u32>,
    /// Loop iterations the run may start, across all its loops (and its subflows').
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_iterations: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Workspace {
    pub strategy: Strategy,
}

/// How parallel branches get their workspace.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum Strategy {
    /// Sequential steps on one workspace.
    Shared,
    /// One git worktree per branch on the same machine.
    WorktreePerBranch,
    /// A new sandbox per branch, restored from the parent's latest backup.
    SandboxPerBranch,
}

/// One step. Exactly one of the kind keys is set (or `agent` with `judge`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(extend("anyOf" = [
    {"required": ["agent"]}, {"required": ["parallel"]}, {"required": ["map"]},
    {"required": ["loop"]}, {"required": ["branch"]}, {"required": ["run"]},
    {"required": ["judge"]}, {"required": ["human"]}, {"required": ["merge"]},
    {"required": ["action"]}, {"required": ["ledger"]}, {"required": ["subflow"]}
]))]
pub struct Step {
    /// Unique across the whole flow; `steps.<id>` in expressions.
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// CEL guard: the step is skipped when this is false.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub when: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout: Option<Duration>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retries: Option<u32>,
    /// Prompt template for `agent` and `judge` steps; `{{ expr }}` holds CEL.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<String>,
    /// Structured output for `agent` steps, validated against a JSON Schema.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output: Option<OutputSpec>,
    /// The body of a `loop` or `map` step.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub steps: Option<Vec<Step>>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<AgentRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parallel: Option<Parallel>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub map: Option<MapSpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub r#loop: Option<LoopSpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<BranchSpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run: Option<RunSpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub judge: Option<JudgeSpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub human: Option<HumanSpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub merge: Option<MergeSpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub action: Option<ActionSpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ledger: Option<LedgerSpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subflow: Option<SubflowSpec>,
}

/// What kind of step this is, read from its kind key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StepKind {
    Agent,
    Parallel,
    Map,
    Loop,
    Branch,
    Run,
    Judge,
    Human,
    Merge,
    Action,
    Ledger,
    Subflow,
}

impl StepKind {
    pub fn key(self) -> &'static str {
        match self {
            StepKind::Agent => "agent",
            StepKind::Parallel => "parallel",
            StepKind::Map => "map",
            StepKind::Loop => "loop",
            StepKind::Branch => "branch",
            StepKind::Run => "run",
            StepKind::Judge => "judge",
            StepKind::Human => "human",
            StepKind::Merge => "merge",
            StepKind::Action => "action",
            StepKind::Ledger => "ledger",
            StepKind::Subflow => "subflow",
        }
    }
}

impl Step {
    /// Every kind key that is set, in a fixed order.
    pub fn kind_keys(&self) -> Vec<StepKind> {
        let pairs = [
            (self.agent.is_some(), StepKind::Agent),
            (self.parallel.is_some(), StepKind::Parallel),
            (self.map.is_some(), StepKind::Map),
            (self.r#loop.is_some(), StepKind::Loop),
            (self.branch.is_some(), StepKind::Branch),
            (self.run.is_some(), StepKind::Run),
            (self.judge.is_some(), StepKind::Judge),
            (self.human.is_some(), StepKind::Human),
            (self.merge.is_some(), StepKind::Merge),
            (self.action.is_some(), StepKind::Action),
            (self.ledger.is_some(), StepKind::Ledger),
            (self.subflow.is_some(), StepKind::Subflow),
        ];
        pairs
            .into_iter()
            .filter(|(set, _)| *set)
            .map(|(_, k)| k)
            .collect()
    }

    /// The step's kind, or `None` when it has no kind key or a clashing pair.
    /// `agent` + `judge` is a judge step.
    pub fn kind(&self) -> Option<StepKind> {
        match self.kind_keys().as_slice() {
            [k] => Some(*k),
            [StepKind::Agent, StepKind::Judge] => Some(StepKind::Judge),
            _ => None,
        }
    }

    /// The steps nested directly inside this one: a loop or map body, parallel
    /// branches and branch arms, in document order.
    pub fn children(&self) -> Vec<&Step> {
        let mut out: Vec<&Step> = self.steps.iter().flatten().collect();
        if let Some(p) = &self.parallel {
            out.extend(p.branches.iter().flat_map(|b| b.steps.iter()));
        }
        if let Some(b) = &self.branch {
            out.extend(b.then.iter().flatten());
            out.extend(b.r#else.iter().flatten());
            out.extend(b.cases.values().flatten());
            out.extend(b.default.iter().flatten());
        }
        out
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct OutputSpec {
    /// Path or id of the JSON Schema the output must match.
    pub schema: String,
}

/// Which agent gets the task: `id:<agent>`, `label:<label>`, `skill:<skill>`, or a bare
/// agent id; the long form adds a model hint.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum AgentRef {
    Select(String),
    Full {
        select: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        model_hint: Option<String>,
        /// Ask for a particular harness (`omp`, `claude`, ...).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        harness: Option<String>,
    },
}

impl AgentRef {
    pub fn select(&self) -> &str {
        match self {
            AgentRef::Select(s) | AgentRef::Full { select: s, .. } => s,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Parallel {
    pub branches: Vec<ParallelBranch>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub join: Option<Join>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub concurrency: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ParallelBranch {
    /// Unique across the flow, like a step id.
    pub id: String,
    pub steps: Vec<Step>,
}

/// Runs the step's `steps` once per element of a list.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MapSpec {
    /// CEL expression that yields the list.
    pub over: String,
    /// Name of the element inside the body; `index` holds its position.
    #[serde(default = "default_item", rename = "as")]
    pub r#as: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub join: Option<Join>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub concurrency: Option<u32>,
}

fn default_item() -> String {
    "item".into()
}

/// When a parallel or map step is finished: all branches, the first, or `n` of them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Join {
    All,
    Any,
    Quorum(u32),
}

impl fmt::Display for Join {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Join::All => f.write_str("all"),
            Join::Any => f.write_str("any"),
            Join::Quorum(n) => write!(f, "quorum({n})"),
        }
    }
}

impl Serialize for Join {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for Join {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let text = String::deserialize(d)?;
        let quorum = text
            .strip_prefix("quorum(")
            .and_then(|r| r.strip_suffix(')'))
            .and_then(|n| n.trim().parse::<u32>().ok())
            .filter(|n| *n > 0);
        match (text.as_str(), quorum) {
            ("all", _) => Ok(Join::All),
            ("any", _) => Ok(Join::Any),
            (_, Some(n)) => Ok(Join::Quorum(n)),
            _ => Err(serde::de::Error::custom(format!(
                "`{text}` is not a join: use all, any or quorum(n)"
            ))),
        }
    }
}

impl JsonSchema for Join {
    fn schema_name() -> Cow<'static, str> {
        "Join".into()
    }

    fn json_schema(_: &mut SchemaGenerator) -> Schema {
        json_schema!({
            "type": "string",
            "pattern": "^(all|any|quorum\\([1-9][0-9]*\\))$",
            "description": "all, any, or quorum(n)."
        })
    }
}

/// Repeats the step's `steps` while (or until) a CEL condition holds.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LoopSpec {
    #[serde(default, rename = "while", skip_serializing_if = "Option::is_none")]
    pub r#while: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub until: Option<String>,
    /// Required: every loop has a ceiling.
    pub max_iterations: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub no_progress: Option<NoProgress>,
}

/// Stop a loop early when an iteration changes nothing.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct NoProgress {
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub same_diff_twice: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub same_failing_tests: bool,
}

/// `if` / `then` / `else`, or `switch` / `cases` / `default`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BranchSpec {
    #[serde(default, rename = "if", skip_serializing_if = "Option::is_none")]
    pub r#if: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub then: Option<Vec<Step>>,
    #[serde(default, rename = "else", skip_serializing_if = "Option::is_none")]
    pub r#else: Option<Vec<Step>>,
    /// CEL expression whose value picks a case.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub switch: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub cases: BTreeMap<String, Vec<Step>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default: Option<Vec<Step>>,
}

/// A command in the flow's workspace; exit code, stdout and stderr become the output.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum RunSpec {
    Command(String),
    Full {
        command: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cwd: Option<String>,
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        env: BTreeMap<String, String>,
    },
}

impl RunSpec {
    pub fn command(&self) -> &str {
        match self {
            RunSpec::Command(c) | RunSpec::Full { command: c, .. } => c,
        }
    }
}

/// The verdict an agent step must return: `{verdict, notes}` by default.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct JudgeSpec {
    pub schema: String,
    /// The allowed verdicts; when set, comparisons with other words are rejected.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub verdicts: Vec<String>,
}

/// An approval or form gate, sent as an `Interrupt` with a push notification.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct HumanSpec {
    pub prompt: String,
    /// JSON Schema of a form to fill in instead of a yes/no answer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub form: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout: Option<Duration>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on_timeout: Option<OnTimeout>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum OnTimeout {
    /// Stop the flow.
    Stop,
    /// Treat as approved.
    Approve,
    /// Treat as rejected and carry on.
    Reject,
}

/// Merges branch worktrees or sandboxes back into the main workspace.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MergeSpec {
    /// The `parallel` or `map` steps whose branches to merge.
    pub from: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on_conflict: Option<OnConflict>,
}

/// Who resolves a merge conflict.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum OnConflict {
    Named(ConflictPolicy),
    Agent { agent: AgentRef },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum ConflictPolicy {
    Human,
    Stop,
}

/// A built-in action (`github.open_pr`, `notify`, ...) or a plugin's (`plugin:<name>.<action>`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum ActionSpec {
    Name(String),
    Full {
        name: String,
        #[serde(default, rename = "with", skip_serializing_if = "BTreeMap::is_empty")]
        with: BTreeMap<String, Value>,
    },
}

impl ActionSpec {
    pub fn name(&self) -> &str {
        match self {
            ActionSpec::Name(n) | ActionSpec::Full { name: n, .. } => n,
        }
    }
}

/// The built-in leader / worker / review pattern.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LedgerSpec {
    /// Template: what the ledger should achieve.
    pub goal: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub leader: Option<AgentRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workers: Option<AgentRef>,
    /// Command every item must pass before review.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verify: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_workers: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_attempts: Option<u32>,
}

/// Calls another flow by name.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum SubflowSpec {
    Name(String),
    Full {
        flow: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        version: Option<u32>,
        /// Input values as templates.
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        inputs: BTreeMap<String, String>,
    },
}

impl SubflowSpec {
    pub fn flow(&self) -> &str {
        match self {
            SubflowSpec::Name(n) | SubflowSpec::Full { flow: n, .. } => n,
        }
    }
}

/// Why a flow file was refused.
#[derive(Debug, thiserror::Error)]
pub enum FlowError {
    #[error("flow file is not valid YAML for a flow: {0}")]
    Parse(String),
    #[error("flow is invalid:\n{}", list(.0))]
    Invalid(Vec<Problem>),
}

fn list(problems: &[Problem]) -> String {
    problems
        .iter()
        .map(|p| format!("- {p}"))
        .collect::<Vec<_>>()
        .join("\n")
}

impl FlowError {
    /// The individual problems; a parse error is one problem at the top.
    pub fn problems(&self) -> Vec<Problem> {
        match self {
            FlowError::Parse(m) => vec![Problem {
                path: String::new(),
                message: m.clone(),
            }],
            FlowError::Invalid(p) => p.clone(),
        }
    }
}

impl Flow {
    /// Parses a flow file and runs every load-time check.
    pub fn from_yaml(text: &str) -> Result<Self, FlowError> {
        let flow: Flow =
            serde_yaml_ng::from_str(text).map_err(|e| FlowError::Parse(e.to_string()))?;
        flow.validate()?;
        Ok(flow)
    }

    /// Runs the load-time checks: step kinds, unique ids, loop ceilings, and CEL
    /// expressions and templates checked against step outputs and inputs.
    pub fn validate(&self) -> Result<(), FlowError> {
        let problems = validate::check(self);
        if problems.is_empty() {
            Ok(())
        } else {
            Err(FlowError::Invalid(problems))
        }
    }

    /// Every step in the flow, nested ones included, in document order.
    pub fn all_steps(&self) -> Vec<&Step> {
        fn walk<'a>(steps: impl IntoIterator<Item = &'a Step>, out: &mut Vec<&'a Step>) {
            for s in steps {
                out.push(s);
                walk(s.children(), out);
            }
        }
        let mut out = Vec::new();
        walk(&self.steps, &mut out);
        out
    }
}

/// The JSON Schema for flow files.
pub fn json_schema() -> Value {
    serde_json::to_value(schemars::schema_for!(Flow)).expect("schema serializes")
}
