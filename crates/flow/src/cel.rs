//! Load-time checks for CEL in flow files.
//!
//! Expressions are parsed with the `cel` crate and their syntax tree is walked with a
//! small type checker. Names resolve against what a running flow will have:
//! `inputs.<name>` for declared inputs, `steps.<id>.<field>` for the outputs of steps
//! that will have run by then, and local names (`iteration` inside a loop, the item and
//! `index` inside a map, macro variables). Each step kind has a fixed output shape, so
//! `steps.verify.exit_code == 'zero'` or `steps.plan.verdict` is caught when the flow
//! loads, not halfway through a run.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt;

use ::cel::common::ast::{EntryExpr, Expr, LiteralValue, operators as op};
use ::cel::{IdedExpr, Program};

use crate::schema::StepKind;

/// The type of a CEL value as far as the checker can tell. `Dyn` is "unknown";
/// it is compatible with everything.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ty {
    Bool,
    Int,
    Uint,
    Double,
    String,
    Bytes,
    Null,
    List,
    Map,
    Dyn,
    /// The `steps` root, before a step id is selected.
    Steps,
    /// The `inputs` root.
    Inputs,
    /// `steps.<id>`, before a field is selected.
    Step(String),
}

impl Ty {
    fn numeric(&self) -> bool {
        matches!(self, Ty::Int | Ty::Uint | Ty::Double)
    }

    /// The type a root or step reference has when it is used as a value.
    fn value(self) -> Ty {
        match self {
            Ty::Steps | Ty::Inputs | Ty::Step(_) => Ty::Map,
            t => t,
        }
    }
}

impl fmt::Display for Ty {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let s = match self {
            Ty::Bool => "bool",
            Ty::Int => "int",
            Ty::Uint => "uint",
            Ty::Double => "double",
            Ty::String => "string",
            Ty::Bytes => "bytes",
            Ty::Null => "null",
            Ty::List => "list",
            Ty::Map | Ty::Steps | Ty::Inputs | Ty::Step(_) => "map",
            Ty::Dyn => "dyn",
        };
        f.write_str(s)
    }
}

/// The fields every step of a kind produces, readable as `steps.<id>.<field>`.
pub fn output_fields(kind: StepKind) -> &'static [(&'static str, Ty)] {
    use Ty::*;
    match kind {
        StepKind::Agent | StepKind::Action | StepKind::Subflow => {
            &[("status", String), ("output", Dyn)]
        }
        StepKind::Judge => &[
            ("status", String),
            ("verdict", String),
            ("notes", String),
            ("output", Dyn),
        ],
        StepKind::Run => &[
            ("status", String),
            ("exit_code", Int),
            ("stdout", String),
            ("stderr", String),
        ],
        StepKind::Human => &[
            ("status", String),
            ("approved", Bool),
            ("response", Dyn),
            ("by", String),
        ],
        StepKind::Merge => &[("status", String), ("merged", Bool), ("conflicts", List)],
        StepKind::Ledger => &[
            ("status", String),
            ("done", Int),
            ("waiting", Int),
            ("failed", Int),
            ("items", List),
        ],
        StepKind::Loop => &[
            ("status", String),
            ("iterations", Int),
            ("stop_reason", String),
        ],
        StepKind::Parallel => &[("status", String), ("results", Map)],
        StepKind::Map => &[("status", String), ("results", List)],
        StepKind::Branch => &[("status", String), ("taken", String)],
    }
}

/// What the checker knows about one step.
#[derive(Debug, Clone)]
pub struct StepInfo {
    pub kind: StepKind,
    /// For a judge with `verdicts`, the allowed words.
    pub verdicts: Vec<String>,
    /// Inside a loop's body: `steps.<id>[i]` is the step's output in iteration `i`.
    pub in_loop: bool,
}

/// The names an expression may use at one place in the flow.
pub struct Scope<'a> {
    pub steps: &'a HashMap<String, StepInfo>,
    /// Step ids whose outputs exist here.
    pub visible: &'a HashSet<String>,
    pub inputs: &'a BTreeMap<String, Ty>,
    /// Local names, innermost last.
    pub locals: Vec<(String, Ty)>,
}

/// Parses and checks one expression; returns its type or the problems found.
pub fn check_expr(src: &str, scope: &Scope<'_>) -> Result<Ty, Vec<String>> {
    let program = Program::compile(src).map_err(|e| {
        let msg = e
            .errors
            .iter()
            .map(|err| err.msg.clone())
            .collect::<Vec<_>>()
            .join("; ");
        vec![format!("`{src}` is not valid CEL: {msg}")]
    })?;
    let mut checker = Checker {
        scope,
        locals: scope.locals.clone(),
        errors: Vec::new(),
    };
    let ty = checker.infer(program.expression()).value();
    if checker.errors.is_empty() {
        Ok(ty)
    } else {
        let mut errs = checker.errors;
        errs.dedup();
        Err(errs
            .into_iter()
            .map(|e| format!("in `{src}`: {e}"))
            .collect())
    }
}

/// Checks a condition: it must be a bool (or something the checker can't type).
pub fn check_condition(src: &str, scope: &Scope<'_>) -> Vec<String> {
    match check_expr(src, scope) {
        Ok(Ty::Bool | Ty::Dyn) => Vec::new(),
        Ok(other) => vec![format!(
            "`{src}` must be true or false, but it is a {other}"
        )],
        Err(errs) => errs,
    }
}

/// Checks every `{{ expression }}` in a template.
pub fn check_template(text: &str, scope: &Scope<'_>) -> Vec<String> {
    let mut errs = Vec::new();
    let mut rest = text;
    while let Some(start) = rest.find("{{") {
        let after = &rest[start + 2..];
        let Some(end) = after.find("}}") else {
            errs.push("a `{{` has no closing `}}`".to_owned());
            break;
        };
        let inner = after[..end].trim();
        if inner.is_empty() {
            errs.push("`{{}}` is empty".to_owned());
        } else if let Err(e) = check_expr(inner, scope) {
            errs.extend(e);
        }
        rest = &after[end + 2..];
    }
    errs
}

struct Checker<'s, 'a> {
    scope: &'s Scope<'a>,
    locals: Vec<(String, Ty)>,
    errors: Vec<String>,
}

/// Functions whose result type is known. Anything else is `Dyn`.
fn function_result(name: &str) -> Option<Ty> {
    Some(match name {
        "size" | "int" => Ty::Int,
        "uint" => Ty::Uint,
        "double" => Ty::Double,
        "string" => Ty::String,
        "bytes" => Ty::Bytes,
        "contains" | "startsWith" | "endsWith" | "matches" | op::IN => Ty::Bool,
        _ => return None,
    })
}

impl Checker<'_, '_> {
    fn err(&mut self, msg: String) {
        self.errors.push(msg);
    }

    fn infer(&mut self, e: &IdedExpr) -> Ty {
        match &e.expr {
            Expr::Unspecified => Ty::Dyn,
            Expr::Literal(l) => match l {
                LiteralValue::Boolean(_) => Ty::Bool,
                LiteralValue::Bytes(_) => Ty::Bytes,
                LiteralValue::Double(_) => Ty::Double,
                LiteralValue::Int(_) => Ty::Int,
                LiteralValue::Null => Ty::Null,
                LiteralValue::String(_) => Ty::String,
                LiteralValue::UInt(_) => Ty::Uint,
            },
            Expr::Ident(name) => self.ident(name),
            Expr::Select(sel) => {
                let operand = self.infer(&sel.operand);
                let ty = self.select(operand, &sel.field);
                if sel.test { Ty::Bool } else { ty }
            }
            Expr::List(list) => {
                for el in &list.elements {
                    self.infer(el);
                }
                Ty::List
            }
            Expr::Map(map) => {
                for entry in &map.entries {
                    if let EntryExpr::MapEntry(m) = &entry.expr {
                        self.infer(&m.key);
                        self.infer(&m.value);
                    }
                }
                Ty::Map
            }
            Expr::Struct(st) => {
                for entry in &st.entries {
                    if let EntryExpr::StructField(f) = &entry.expr {
                        self.infer(&f.value);
                    }
                }
                Ty::Dyn
            }
            Expr::Comprehension(c) => {
                self.infer(&c.iter_range);
                let accu = self.infer(&c.accu_init).value();
                let depth = self.locals.len();
                self.locals.push((c.iter_var.clone(), Ty::Dyn));
                if let Some(v2) = &c.iter_var2 {
                    self.locals.push((v2.clone(), Ty::Dyn));
                }
                self.locals.push((c.accu_var.clone(), accu));
                self.infer(&c.loop_cond);
                self.infer(&c.loop_step);
                let result = self.infer(&c.result).value();
                self.locals.truncate(depth);
                result
            }
            Expr::Call(call) => {
                let target = call.target.as_ref().map(|t| self.infer(t).value());
                let raw: Vec<Ty> = call.args.iter().map(|a| self.infer(a)).collect();
                if let (op::INDEX | op::OPT_INDEX, [Ty::Step(id), index]) =
                    (call.func_name.as_str(), raw.as_slice())
                {
                    return self.iteration_of(id, &index.clone().value());
                }
                let args: Vec<Ty> = raw.into_iter().map(Ty::value).collect();
                self.call(&call.func_name, target, &args, &call.args)
            }
        }
    }

    /// `steps.<id>[i]`: a loop body step's output in iteration `i`, with the step's fields.
    fn iteration_of(&mut self, id: &str, index: &Ty) -> Ty {
        if !self.scope.steps.get(id).is_some_and(|info| info.in_loop) {
            self.err(format!(
                "steps.{id} is not inside a loop, so steps.{id}[i] has no iterations"
            ));
            return Ty::Dyn;
        }
        if !matches!(index, Ty::Int | Ty::Uint | Ty::Dyn) {
            self.err(format!("steps.{id}[i] needs a number, not a {index}"));
        }
        Ty::Step(id.to_owned())
    }

    fn ident(&mut self, name: &str) -> Ty {
        if let Some((_, ty)) = self.locals.iter().rev().find(|(n, _)| n == name) {
            return ty.clone();
        }
        match name {
            "steps" => Ty::Steps,
            "inputs" => Ty::Inputs,
            // Type names, for `type(x) == string`.
            "int" | "uint" | "double" | "string" | "bytes" | "bool" | "list" | "map"
            | "null_type" | "type" => Ty::Dyn,
            _ => {
                self.err(format!(
                    "unknown name `{name}`: use steps.<id>.<field> or inputs.<name>"
                ));
                Ty::Dyn
            }
        }
    }

    fn select(&mut self, operand: Ty, field: &str) -> Ty {
        match operand {
            Ty::Steps => {
                if !self.scope.steps.contains_key(field) {
                    self.err(format!("there is no step `{field}`"));
                    return Ty::Dyn;
                }
                if !self.scope.visible.contains(field) {
                    self.err(format!(
                        "step `{field}` has not run yet here, so steps.{field} is not available"
                    ));
                }
                Ty::Step(field.to_owned())
            }
            Ty::Inputs => match self.scope.inputs.get(field) {
                Some(t) => t.clone(),
                None => {
                    self.err(format!("there is no input `{field}`"));
                    Ty::Dyn
                }
            },
            Ty::Step(id) => {
                let kind = self.scope.steps[&id].kind;
                match output_fields(kind).iter().find(|(f, _)| *f == field) {
                    Some((_, t)) => t.clone(),
                    None => {
                        let names: Vec<&str> =
                            output_fields(kind).iter().map(|(f, _)| *f).collect();
                        self.err(format!(
                            "a {} step has no `{field}`; steps.{id} has {}",
                            kind.key(),
                            names.join(", ")
                        ));
                        Ty::Dyn
                    }
                }
            }
            Ty::Map | Ty::Dyn => Ty::Dyn,
            other => {
                self.err(format!("cannot read `.{field}` from a {other}"));
                Ty::Dyn
            }
        }
    }

    fn call(&mut self, name: &str, target: Option<Ty>, args: &[Ty], exprs: &[IdedExpr]) -> Ty {
        let either_dyn = |a: &Ty, b: &Ty| *a == Ty::Dyn || *b == Ty::Dyn;
        match name {
            op::LOGICAL_AND | op::LOGICAL_OR | op::LOGICAL_NOT | op::NOT_STRICTLY_FALSE => {
                for a in args {
                    if !matches!(a, Ty::Bool | Ty::Dyn) {
                        self.err(format!("`&&`, `||` and `!` need true or false, not a {a}"));
                    }
                }
                Ty::Bool
            }
            op::EQUALS | op::NOT_EQUALS => {
                if let [a, b] = args {
                    let ok = a == b
                        || either_dyn(a, b)
                        || *a == Ty::Null
                        || *b == Ty::Null
                        || (a.numeric() && b.numeric());
                    if !ok {
                        self.err(format!("compares a {a} with a {b}"));
                    }
                    self.check_verdict(exprs);
                }
                Ty::Bool
            }
            op::LESS | op::LESS_EQUALS | op::GREATER | op::GREATER_EQUALS => {
                if let [a, b] = args {
                    let ok = either_dyn(a, b)
                        || (a.numeric() && b.numeric())
                        || (a == b && matches!(a, Ty::String | Ty::Bytes));
                    if !ok {
                        self.err(format!("cannot order a {a} against a {b}"));
                    }
                }
                Ty::Bool
            }
            op::ADD => match args {
                [a, b] if either_dyn(a, b) => Ty::Dyn,
                [a, b] if a == b && matches!(a, Ty::String | Ty::Bytes | Ty::List) => a.clone(),
                [a, b] if a == b && a.numeric() => a.clone(),
                [a, b] => {
                    self.err(format!("cannot add a {a} and a {b}"));
                    Ty::Dyn
                }
                _ => Ty::Dyn,
            },
            op::SUBSTRACT | op::MULTIPLY | op::DIVIDE | op::MODULO | op::NEGATE => {
                for a in args {
                    if !(a.numeric() || *a == Ty::Dyn) {
                        self.err(format!("arithmetic needs numbers, not a {a}"));
                    }
                }
                match args {
                    [a, b] if a == b => a.clone(),
                    [a] => a.clone(),
                    _ => Ty::Dyn,
                }
            }
            op::CONDITIONAL => match args {
                [c, a, b] => {
                    if !matches!(c, Ty::Bool | Ty::Dyn) {
                        self.err(format!("`?:` needs a true or false condition, not a {c}"));
                    }
                    if a == b { a.clone() } else { Ty::Dyn }
                }
                _ => Ty::Dyn,
            },
            op::INDEX | op::OPT_INDEX => {
                if let Some(a) = args.first()
                    && !matches!(a, Ty::List | Ty::Map | Ty::Dyn)
                {
                    self.err(format!("cannot index into a {a}"));
                }
                Ty::Dyn
            }
            _ => {
                if let (Some(t), "size" | "contains" | "startsWith" | "endsWith" | "matches") =
                    (&target, name)
                    && !matches!(t, Ty::String | Ty::Bytes | Ty::List | Ty::Map | Ty::Dyn)
                {
                    self.err(format!("`{name}()` does not work on a {t}"));
                }
                function_result(name).unwrap_or(Ty::Dyn)
            }
        }
    }

    /// `steps.review.verdict == 'aprove'` against a judge whose verdicts are listed.
    fn check_verdict(&mut self, exprs: &[IdedExpr]) {
        let [a, b] = exprs else { return };
        for (side, other) in [(a, b), (b, a)] {
            let Expr::Select(sel) = &side.expr else {
                continue;
            };
            if sel.field != "verdict" {
                continue;
            }
            let Expr::Select(step) = &sel.operand.expr else {
                continue;
            };
            if !matches!(&step.operand.expr, Expr::Ident(n) if n == "steps") {
                continue;
            }
            let Some(info) = self.scope.steps.get(&step.field) else {
                continue;
            };
            if info.verdicts.is_empty() {
                continue;
            }
            if let Expr::Literal(LiteralValue::String(word)) = &other.expr {
                let word = word.inner();
                if !info.verdicts.iter().any(|v| v == word) {
                    self.err(format!(
                        "judge `{}` never returns `{word}`; its verdicts are {}",
                        step.field,
                        info.verdicts.join(", ")
                    ));
                }
            }
        }
    }
}
