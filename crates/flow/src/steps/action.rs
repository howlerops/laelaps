//! The built-in actions (PLAN §4.9 `action`): a registry the Flow DO runs at once, and the
//! checker reads to know each one's fields. `plugin:<name>.<action>` and any other name run
//! elsewhere, so their result comes back through `complete`.
//!
//! An action's result is `steps.<id>.output`:
//!
//! | Action | `with` | `output` |
//! | --- | --- | --- |
//! | `flow.noop` | | none |
//! | `flow.fail` | | fails, retryable (a test aid) |
//! | `notify` | `text` (required), `title` | `{title, text}`: the host sends the push |
//! | `github.open_pr` | `title`, `head`, `base`, `body` | a stub: `{opened: false, url: null, ...}` and the request |

use serde_json::{Map, Value};

use crate::engine::{StepFailure, StepOutcome};
use crate::schema::ActionSpec;

/// One built-in action.
pub struct Action {
    pub name: &'static str,
    pub summary: &'static str,
    /// `with` fields it cannot run without.
    pub required: &'static [&'static str],
    /// `with` fields it reads; any other is refused by the checker.
    pub fields: &'static [&'static str],
    run: fn(&Map<String, Value>) -> StepOutcome,
}

impl Action {
    /// Runs the action on its rendered `with`.
    pub fn run(&self, with: &Map<String, Value>) -> StepOutcome {
        if let Some(missing) = self.required.iter().find(|f| !with.contains_key(**f)) {
            return StepOutcome::Failed(StepFailure::new(
                format!("{} needs `with.{missing}`", self.name),
                false,
            ));
        }
        (self.run)(with)
    }
}

/// Every built-in action.
pub const BUILTINS: &[Action] = &[
    Action {
        name: "flow.noop",
        summary: "succeeds at once",
        required: &[],
        fields: &[],
        run: |_| StepOutcome::Succeeded(Map::new()),
    },
    Action {
        name: "flow.fail",
        summary: "fails at once, retryable (a test aid)",
        required: &[],
        fields: &[],
        run: |_| StepOutcome::Failed(StepFailure::new("flow.fail always fails", true)),
    },
    Action {
        name: "notify",
        summary: "a push notification to the run's owner",
        required: &["text"],
        fields: &["text", "title"],
        run: notify,
    },
    Action {
        name: "github.open_pr",
        summary: "opens a pull request (a stub until the GitHub app is wired in)",
        required: &[],
        fields: &["title", "head", "base", "body"],
        run: open_pr,
    },
];

/// The built-in action of that name.
pub fn lookup(name: &str) -> Option<&'static Action> {
    BUILTINS.iter().find(|a| a.name == name)
}

/// Runs `spec` when it names a built-in; `None` for any other action.
pub fn run(spec: &ActionSpec, with: &Map<String, Value>) -> Option<StepOutcome> {
    lookup(spec.name()).map(|action| action.run(with))
}

fn text(with: &Map<String, Value>, key: &str) -> Value {
    match with.get(key) {
        Some(Value::String(s)) => Value::String(s.clone()),
        Some(other) => Value::String(other.to_string()),
        None => Value::Null,
    }
}

fn output(fields: Map<String, Value>) -> StepOutcome {
    let mut out = Map::new();
    out.insert("output".into(), Value::Object(fields));
    StepOutcome::Succeeded(out)
}

fn notify(with: &Map<String, Value>) -> StepOutcome {
    let mut out = Map::new();
    out.insert("title".into(), text(with, "title"));
    out.insert("text".into(), text(with, "text"));
    output(out)
}

fn open_pr(with: &Map<String, Value>) -> StepOutcome {
    let mut out = Map::new();
    out.insert("opened".into(), false.into());
    out.insert("url".into(), Value::Null);
    for key in ["title", "head", "base", "body"] {
        out.insert(key.into(), text(with, key));
    }
    output(out)
}
