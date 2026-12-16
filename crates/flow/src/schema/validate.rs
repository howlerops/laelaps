//! Load-time checks on a parsed flow.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt;

use serde_json::Value;

use super::{ActionSpec, AgentRef, Flow, InputType, Join, OnConflict, Step, StepKind, SubflowSpec};
use crate::cel::{self, Scope, StepInfo, Ty};

/// One thing wrong with a flow, with where it is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Problem {
    /// Dotted path: `steps` ids from the top (`implement.code.prompt`), or a top-level
    /// key (`inputs.repo`). Empty for the file as a whole.
    pub path: String,
    pub message: String,
}

impl fmt::Display for Problem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.path.is_empty() {
            f.write_str(&self.message)
        } else {
            write!(f, "{}: {}", self.path, self.message)
        }
    }
}

/// The highest `max_iterations` a loop may ask for.
pub const MAX_LOOP_ITERATIONS: u32 = 1_000;

const KINDS: &str =
    "agent, parallel, map, loop, branch, run, judge, human, merge, action, ledger or subflow";

pub(crate) fn check(flow: &Flow) -> Vec<Problem> {
    let mut v = Validator::default();
    v.top(flow);
    let mut seen = HashMap::new();
    v.ids(&flow.steps, "", &mut seen, false);
    let mut visible = HashSet::new();
    v.walk(&flow.steps, "", &mut visible, &[]);
    v.problems
}

#[derive(Default)]
struct Validator {
    problems: Vec<Problem>,
    infos: HashMap<String, StepInfo>,
    inputs: BTreeMap<String, Ty>,
}

fn join(parent: &str, part: &str) -> String {
    if parent.is_empty() {
        part.to_owned()
    } else {
        format!("{parent}.{part}")
    }
}

fn is_ident(s: &str) -> bool {
    let mut chars = s.chars();
    matches!(chars.next(), Some(c) if c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
        && s.len() <= 64
}

fn is_name(s: &str) -> bool {
    let mut chars = s.chars();
    matches!(chars.next(), Some(c) if c.is_ascii_lowercase() || c.is_ascii_digit())
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || "._-".contains(c))
}

fn is_action_name(s: &str) -> bool {
    let body = s.strip_prefix("plugin:").unwrap_or(s);
    !body.is_empty()
        && body.split('.').all(|part| {
            let mut chars = part.chars();
            matches!(chars.next(), Some(c) if c.is_ascii_lowercase())
                && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || "_-".contains(c))
        })
}

fn descendant_ids(step: &Step, out: &mut HashSet<String>) {
    for kid in step.children() {
        out.insert(kid.id.clone());
        descendant_ids(kid, out);
    }
}

fn input_ty(t: InputType) -> Ty {
    match t {
        InputType::String => Ty::String,
        InputType::Number => Ty::Double,
        InputType::Integer => Ty::Int,
        InputType::Boolean => Ty::Bool,
        InputType::List => Ty::List,
        InputType::Object => Ty::Map,
    }
}

fn default_fits(t: InputType, v: &Value) -> bool {
    match t {
        InputType::String => v.is_string(),
        InputType::Number => v.is_number(),
        InputType::Integer => v.is_i64() || v.is_u64(),
        InputType::Boolean => v.is_boolean(),
        InputType::List => v.is_array(),
        InputType::Object => v.is_object(),
    }
}

impl Validator {
    fn problem(&mut self, path: impl Into<String>, message: impl Into<String>) {
        self.problems.push(Problem {
            path: path.into(),
            message: message.into(),
        });
    }

    fn problems_at(&mut self, path: &str, messages: Vec<String>) {
        for m in messages {
            self.problem(path, m);
        }
    }

    fn top(&mut self, flow: &Flow) {
        if !is_name(&flow.flow) {
            self.problem(
                "flow",
                format!(
                    "`{}` is not a flow name: use lower case letters, digits, `.`, `_` and `-`",
                    flow.flow
                ),
            );
        }
        for (name, input) in &flow.inputs {
            let path = format!("inputs.{name}");
            if !is_ident(name) {
                self.problem(
                    &path,
                    "an input name must be letters, digits and `_`, starting with a letter",
                );
            }
            if let super::Input::Full {
                ty,
                default: Some(d),
                ..
            } = input
                && !default_fits(*ty, d)
            {
                self.problem(
                    &path,
                    format!("the default {d} is not a {ty:?}").to_lowercase(),
                );
            }
            self.inputs.insert(name.clone(), input_ty(input.ty()));
        }
        if let Some(b) = &flow.budget {
            if b.usd.is_some_and(|u| !(u > 0.0 && u.is_finite())) {
                self.problem("budget.usd", "must be more than 0");
            }
            if b.max_agent_tasks == Some(0) {
                self.problem("budget.max_agent_tasks", "must be at least 1");
            }
            if b.max_iterations == Some(0) {
                self.problem("budget.max_iterations", "must be at least 1");
            }
        }
        if flow.steps.is_empty() {
            self.problem("steps", "a flow needs at least one step");
        }
    }

    /// Pass 1: ids are well formed and unique across the whole flow (branch ids too),
    /// and every step with a kind is recorded for the expression checker.
    fn ids(
        &mut self,
        steps: &[Step],
        parent: &str,
        seen: &mut HashMap<String, String>,
        in_loop: bool,
    ) {
        for step in steps {
            let path = join(parent, &step.id);
            self.id(&step.id, &path, seen);
            if let Some(kind) = step.kind() {
                let verdicts = step
                    .judge
                    .as_ref()
                    .map(|j| j.verdicts.clone())
                    .unwrap_or_default();
                self.infos.entry(step.id.clone()).or_insert(StepInfo {
                    kind,
                    verdicts,
                    in_loop,
                });
            }
            if let Some(p) = &step.parallel {
                for b in &p.branches {
                    let bpath = join(&path, &b.id);
                    self.id(&b.id, &bpath, seen);
                    self.ids(&b.steps, &bpath, seen, in_loop);
                }
            }
            if let Some(body) = &step.steps {
                let in_loop = in_loop || step.kind() == Some(StepKind::Loop);
                self.ids(body, &path, seen, in_loop);
            }
            if let Some(b) = &step.branch {
                for arm in [&b.then, &b.r#else, &b.default].into_iter().flatten() {
                    self.ids(arm, &path, seen, in_loop);
                }
                for arm in b.cases.values() {
                    self.ids(arm, &path, seen, in_loop);
                }
            }
        }
    }

    fn id(&mut self, id: &str, path: &str, seen: &mut HashMap<String, String>) {
        if !is_ident(id) {
            self.problem(
                path,
                format!(
                    "`{id}` is not a step id: use letters, digits and `_`, starting with a letter, \
                     so it can be written as steps.{id} in expressions"
                ),
            );
        }
        if let Some(first) = seen.get(id) {
            self.problem(
                path,
                format!("the id `{id}` is already used at {first}; step ids must be unique"),
            );
        } else {
            seen.insert(id.to_owned(), path.to_owned());
        }
    }

    fn selector(&mut self, path: &str, agent: &AgentRef) {
        let sel = agent.select();
        let (prefix, rest) = match sel.split_once(':') {
            Some((p, r)) => (Some(p), r),
            None => (None, sel),
        };
        let prefix_ok = matches!(prefix, None | Some("id" | "label" | "skill"));
        let rest_ok = !rest.is_empty()
            && rest
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "_-./".contains(c));
        if !prefix_ok || !rest_ok {
            self.problem(
                path,
                format!("`{sel}` does not pick an agent: write id:<agent>, label:<label> or skill:<skill>"),
            );
        }
    }

    /// Pass 2: each step's shape and expressions, with the steps visible at its place.
    fn walk(
        &mut self,
        steps: &[Step],
        parent: &str,
        visible: &mut HashSet<String>,
        locals: &[(String, Ty)],
    ) {
        for step in steps {
            let path = join(parent, &step.id);
            self.step(step, &path, visible, locals);
            visible.insert(step.id.clone());
        }
    }

    fn scope<'a>(&'a self, visible: &'a HashSet<String>, locals: &[(String, Ty)]) -> Scope<'a> {
        Scope {
            steps: &self.infos,
            visible,
            inputs: &self.inputs,
            locals: locals.to_vec(),
        }
    }

    fn template(
        &mut self,
        path: &str,
        text: &str,
        visible: &HashSet<String>,
        locals: &[(String, Ty)],
    ) {
        let errs = cel::check_template(text, &self.scope(visible, locals));
        self.problems_at(path, errs);
    }

    fn condition(
        &mut self,
        path: &str,
        src: &str,
        visible: &HashSet<String>,
        locals: &[(String, Ty)],
    ) {
        let errs = cel::check_condition(src, &self.scope(visible, locals));
        self.problems_at(path, errs);
    }

    fn step(
        &mut self,
        step: &Step,
        path: &str,
        visible: &mut HashSet<String>,
        locals: &[(String, Ty)],
    ) {
        let keys = step.kind_keys();
        let Some(kind) = step.kind() else {
            if keys.is_empty() {
                self.problem(path, format!("a step needs a kind: add one of {KINDS}"));
            } else {
                let names: Vec<&str> = keys.iter().map(|k| k.key()).collect();
                self.problem(
                    path,
                    format!(
                        "a step has one kind, but this one sets {}; agent with judge is the one allowed pair",
                        names.join(" and ")
                    ),
                );
            }
            return;
        };

        // Shared fields that only some kinds take.
        let talks = matches!(kind, StepKind::Agent | StepKind::Judge);
        if step.prompt.is_some() && !talks {
            self.problem(path, format!("a {} step takes no prompt", kind.key()));
        }
        if !step.attachments.is_empty() && !talks {
            self.problem(path, format!("a {} step takes no attachments", kind.key()));
        }
        if step.output.is_some() && kind != StepKind::Agent {
            self.problem(
                path,
                format!(
                    "only agent steps take `output`; a {} step's output is fixed",
                    kind.key()
                ),
            );
        }
        let has_body = matches!(kind, StepKind::Loop | StepKind::Map);
        match (&step.steps, has_body) {
            (Some(body), true) if body.is_empty() => self.problem(
                path,
                format!("a {} step needs at least one step in `steps`", kind.key()),
            ),
            (None, true) => self.problem(
                path,
                format!("a {} step needs `steps` to repeat", kind.key()),
            ),
            (Some(_), false) => self.problem(
                path,
                format!(
                    "only loop and map steps have their own `steps`, not a {} step",
                    kind.key()
                ),
            ),
            _ => {}
        }
        if step.retries.is_some_and(|r| r > 10) {
            self.problem(path, "retries can be at most 10");
        }
        if let Some(w) = &step.when {
            self.condition(&join(path, "when"), w, visible, locals);
        }
        if let Some(p) = &step.prompt {
            self.template(&join(path, "prompt"), p, visible, locals);
        }
        for a in &step.attachments {
            self.template(&join(path, "attachments"), a, visible, locals);
        }
        if let Some(o) = &step.output
            && o.schema.trim().is_empty()
        {
            self.problem(join(path, "output.schema"), "names no schema");
        }

        match kind {
            StepKind::Agent => {
                if let Some(a) = &step.agent {
                    self.selector(&join(path, "agent"), a);
                }
            }
            StepKind::Judge => {
                match &step.agent {
                    Some(a) => self.selector(&join(path, "agent"), a),
                    None => self.problem(path, "a judge step needs an `agent` to ask"),
                }
                let judge = step.judge.as_ref().expect("judge kind");
                if judge.schema.trim().is_empty() {
                    self.problem(join(path, "judge.schema"), "names no verdict schema");
                }
                let unique: HashSet<&String> = judge.verdicts.iter().collect();
                if unique.len() != judge.verdicts.len() {
                    self.problem(join(path, "judge.verdicts"), "lists a verdict twice");
                }
            }
            StepKind::Run => {
                let cmd = step.run.as_ref().expect("run kind").command();
                if cmd.trim().is_empty() {
                    self.problem(join(path, "run"), "the command is empty");
                }
                self.template(&join(path, "run"), cmd, visible, locals);
            }
            StepKind::Human => {
                let h = step.human.as_ref().expect("human kind");
                if h.prompt.trim().is_empty() {
                    self.problem(join(path, "human.prompt"), "is empty");
                }
                self.template(&join(path, "human.prompt"), &h.prompt, visible, locals);
                if let Some(Err(error)) = crate::steps::human::form_schema(h) {
                    self.problem(join(path, "human.form"), error);
                }
            }
            StepKind::Action => {
                let a = step.action.as_ref().expect("action kind");
                if !is_action_name(a.name()) {
                    self.problem(
                        join(path, "action"),
                        format!(
                            "`{}` is not an action name: write a built-in like github.open_pr, \
                             or plugin:<name>.<action>",
                            a.name()
                        ),
                    );
                }
                if let Some(builtin) = crate::steps::action::lookup(a.name()) {
                    let with = match a {
                        ActionSpec::Full { with, .. } => with.keys().map(String::as_str).collect(),
                        ActionSpec::Name(_) => Vec::new(),
                    };
                    for missing in builtin.required.iter().filter(|f| !with.contains(f)) {
                        self.problem(
                            join(path, "action"),
                            format!("{} needs `with.{missing}`", builtin.name),
                        );
                    }
                    for extra in with.iter().filter(|f| !builtin.fields.contains(f)) {
                        self.problem(
                            join(path, &format!("action.with.{extra}")),
                            format!(
                                "{} has no field `{extra}`; it takes {}",
                                builtin.name,
                                if builtin.fields.is_empty() {
                                    "none".to_owned()
                                } else {
                                    builtin.fields.join(", ")
                                }
                            ),
                        );
                    }
                }
                if let ActionSpec::Full { with, .. } = a {
                    for (k, val) in with {
                        if let Value::String(text) = val {
                            self.template(
                                &join(path, &format!("action.with.{k}")),
                                text,
                                visible,
                                locals,
                            );
                        }
                    }
                }
            }
            StepKind::Ledger => {
                let l = step.ledger.as_ref().expect("ledger kind");
                if l.goal.trim().is_empty() {
                    self.problem(join(path, "ledger.goal"), "is empty");
                }
                self.template(&join(path, "ledger.goal"), &l.goal, visible, locals);
                for (name, a) in [("leader", &l.leader), ("workers", &l.workers)] {
                    if let Some(a) = a {
                        self.selector(&join(path, &format!("ledger.{name}")), a);
                    }
                }
                if l.verify.as_ref().is_some_and(|v| v.trim().is_empty()) {
                    self.problem(join(path, "ledger.verify"), "the command is empty");
                }
                for (name, n) in [
                    ("max_workers", l.max_workers),
                    ("max_attempts", l.max_attempts),
                ] {
                    if n == Some(0) {
                        self.problem(join(path, &format!("ledger.{name}")), "must be at least 1");
                    }
                }
            }
            StepKind::Subflow => {
                let s = step.subflow.as_ref().expect("subflow kind");
                if !is_name(s.flow()) {
                    self.problem(
                        join(path, "subflow"),
                        format!("`{}` is not a flow name", s.flow()),
                    );
                }
                if let SubflowSpec::Full { inputs, .. } = s {
                    for (k, text) in inputs {
                        self.template(
                            &join(path, &format!("subflow.inputs.{k}")),
                            text,
                            visible,
                            locals,
                        );
                    }
                }
            }
            StepKind::Merge => {
                let m = step.merge.as_ref().expect("merge kind");
                if m.from.is_empty() {
                    self.problem(join(path, "merge.from"), "names no parallel or map step");
                }
                for from in &m.from {
                    match self.infos.get(from).map(|i| i.kind) {
                        Some(StepKind::Parallel | StepKind::Map) if visible.contains(from) => {}
                        Some(StepKind::Parallel | StepKind::Map) => self.problem(
                            join(path, "merge.from"),
                            format!("`{from}` has not run yet here"),
                        ),
                        Some(k) => self.problem(
                            join(path, "merge.from"),
                            format!(
                                "`{from}` is a {} step; merge takes parallel or map steps",
                                k.key()
                            ),
                        ),
                        None => self.problem(
                            join(path, "merge.from"),
                            format!("there is no step `{from}`"),
                        ),
                    }
                }
                if let Some(OnConflict::Agent { agent }) = &m.on_conflict {
                    self.selector(&join(path, "merge.on_conflict.agent"), agent);
                }
            }
            StepKind::Loop => {
                let l = step.r#loop.as_ref().expect("loop kind");
                if l.max_iterations == 0 || l.max_iterations > MAX_LOOP_ITERATIONS {
                    self.problem(
                        join(path, "loop.max_iterations"),
                        format!("must be between 1 and {MAX_LOOP_ITERATIONS}"),
                    );
                }
                let mut inner = visible.clone();
                let mut body_ids = HashSet::new();
                descendant_ids(step, &mut body_ids);
                inner.extend(body_ids.iter().cloned());
                let mut locals = locals.to_vec();
                locals.push(("iteration".into(), Ty::Int));
                match (&l.r#while, &l.until) {
                    (Some(c), None) => {
                        self.condition(&join(path, "loop.while"), c, &inner, &locals)
                    }
                    (None, Some(c)) => {
                        self.condition(&join(path, "loop.until"), c, &inner, &locals)
                    }
                    (Some(_), Some(_)) => {
                        self.problem(join(path, "loop"), "set `while` or `until`, not both")
                    }
                    (None, None) => {
                        self.problem(join(path, "loop"), "needs a `while` or `until` condition")
                    }
                }
                if let Some(body) = &step.steps {
                    self.walk(body, path, &mut inner, &locals);
                }
                visible.extend(body_ids);
            }
            StepKind::Map => {
                let m = step.map.as_ref().expect("map kind");
                match cel::check_expr(&m.over, &self.scope(visible, locals)) {
                    Ok(Ty::List | Ty::Map | Ty::Dyn) => {}
                    Ok(t) => self.problem(
                        join(path, "map.over"),
                        format!("`{}` must be a list, but it is a {t}", m.over),
                    ),
                    Err(errs) => self.problems_at(&join(path, "map.over"), errs),
                }
                if !is_ident(&m.r#as)
                    || ["steps", "inputs", "index", "iteration"].contains(&m.r#as.as_str())
                {
                    self.problem(
                        join(path, "map.as"),
                        format!(
                            "`{}` cannot name the item; pick a plain name such as item",
                            m.r#as
                        ),
                    );
                }
                check_join(self, path, "map", m.join, None, m.concurrency);
                let mut locals = locals.to_vec();
                locals.push((m.r#as.clone(), Ty::Dyn));
                locals.push(("index".into(), Ty::Int));
                if let Some(body) = &step.steps {
                    // Each item's steps see the outside, not each other's results; after
                    // the map, read them through steps.<map>.results.
                    self.walk(body, path, &mut visible.clone(), &locals);
                }
            }
            StepKind::Parallel => {
                let p = step.parallel.as_ref().expect("parallel kind");
                if p.branches.is_empty() {
                    self.problem(
                        join(path, "parallel.branches"),
                        "a parallel step needs at least one branch",
                    );
                }
                check_join(
                    self,
                    path,
                    "parallel",
                    p.join,
                    Some(p.branches.len()),
                    p.concurrency,
                );
                for b in &p.branches {
                    let bpath = join(path, &b.id);
                    if b.steps.is_empty() {
                        self.problem(&bpath, "a branch needs at least one step");
                    }
                    // Branches run at the same time, so one cannot read another's steps.
                    self.walk(&b.steps, &bpath, &mut visible.clone(), locals);
                }
                descendant_ids(step, visible);
            }
            StepKind::Branch => {
                let b = step.branch.as_ref().expect("branch kind");
                let if_form = b.r#if.is_some() || b.then.is_some() || b.r#else.is_some();
                let switch_form = b.switch.is_some() || !b.cases.is_empty() || b.default.is_some();
                if if_form && switch_form {
                    self.problem(
                        join(path, "branch"),
                        "use if/then/else or switch/cases, not both",
                    );
                } else if if_form {
                    match &b.r#if {
                        Some(c) => self.condition(&join(path, "branch.if"), c, visible, locals),
                        None => self.problem(join(path, "branch"), "`then` needs an `if`"),
                    }
                    if b.then.as_ref().is_none_or(|t| t.is_empty()) {
                        self.problem(join(path, "branch.then"), "needs at least one step");
                    }
                } else if switch_form {
                    match &b.switch {
                        Some(c) => {
                            if let Err(errs) = cel::check_expr(c, &self.scope(visible, locals)) {
                                self.problems_at(&join(path, "branch.switch"), errs);
                            }
                        }
                        None => self.problem(join(path, "branch"), "`cases` need a `switch`"),
                    }
                    if b.cases.is_empty() {
                        self.problem(join(path, "branch.cases"), "needs at least one case");
                    }
                } else {
                    self.problem(
                        join(path, "branch"),
                        "needs `if` and `then`, or `switch` and `cases`",
                    );
                }
                for arm in [&b.then, &b.r#else, &b.default].into_iter().flatten() {
                    self.walk(arm, path, &mut visible.clone(), locals);
                }
                for arm in b.cases.values() {
                    self.walk(arm, path, &mut visible.clone(), locals);
                }
                descendant_ids(step, visible);
            }
        }
    }
}

fn check_join(
    v: &mut Validator,
    path: &str,
    key: &str,
    join_: Option<Join>,
    branches: Option<usize>,
    concurrency: Option<u32>,
) {
    if let (Some(Join::Quorum(n)), Some(count)) = (join_, branches)
        && n as usize > count
    {
        v.problem(
            join(path, &format!("{key}.join")),
            format!("quorum({n}) needs more branches than the {count} there are"),
        );
    }
    if concurrency == Some(0) {
        v.problem(
            join(path, &format!("{key}.concurrency")),
            "must be at least 1",
        );
    }
}
