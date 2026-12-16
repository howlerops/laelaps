//! Evaluating the flow's CEL at run time: `when` conditions, branch `if` / `switch`, and
//! `{{ }}` templates, over `inputs` and the outputs of the steps that have run.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use ::cel::objects::{Key, Map as CelMap};
use ::cel::{Context, Program, Value as Cel};
use serde_json::{Map, Number, Value};

/// What an expression can read: `inputs.<name>`, `steps.<id>.<field>`, the names a map item
/// or a loop iteration adds (`<as>` and `index`, `iteration`), and a loop body step's
/// earlier iterations as `steps.<id>[i]`.
#[derive(Debug, Clone, Default)]
pub struct Scope {
    pub inputs: Map<String, Value>,
    pub steps: Map<String, Value>,
    pub locals: Map<String, Value>,
    /// A loop body step's output per iteration (index `i` is iteration `i`).
    pub history: BTreeMap<String, Vec<Value>>,
}

impl Scope {
    fn context(&self) -> Context<'static, 'static> {
        let mut context = Context::default();
        context.add_variable_from_value("inputs", to_cel(&Value::Object(self.inputs.clone())));
        context.add_variable_from_value("steps", self.steps_value());
        for (name, value) in &self.locals {
            context.add_variable_from_value(name.clone(), to_cel(value));
        }
        context
    }

    /// `steps`: each step's fields by name, and for a loop body step also its iterations by
    /// number.
    fn steps_value(&self) -> Cel {
        let mut steps: HashMap<Key, Cel> = HashMap::new();
        for (id, output) in &self.steps {
            let value = match (self.history.get(id), output) {
                (Some(history), Value::Object(fields)) => {
                    let mut map: HashMap<Key, Cel> = fields
                        .iter()
                        .map(|(k, v)| (Key::String(Arc::new(k.clone())), to_cel(v)))
                        .collect();
                    for (i, past) in history.iter().enumerate() {
                        map.insert(Key::Int(i as i64), to_cel(past));
                    }
                    Cel::Map(CelMap { map: Arc::new(map) })
                }
                _ => to_cel(output),
            };
            steps.insert(Key::String(Arc::new(id.clone())), value);
        }
        Cel::Map(CelMap {
            map: Arc::new(steps),
        })
    }

    /// The value of one expression, as JSON.
    pub fn eval(&self, src: &str) -> Result<Value, String> {
        let program = Program::compile(src).map_err(|error| format!("{src}: {error}"))?;
        let value = program
            .execute(&self.context())
            .map_err(|error| format!("{src}: {error}"))?;
        Ok(from_cel(&value))
    }

    /// A condition: the expression must be a bool.
    pub fn condition(&self, src: &str) -> Result<bool, String> {
        match self.eval(src)? {
            Value::Bool(value) => Ok(value),
            other => Err(format!("{src}: expected a bool, got {other}")),
        }
    }

    /// Replaces each `{{ expr }}` with its value: strings as they are, anything else as JSON.
    pub fn render(&self, text: &str) -> Result<String, String> {
        self.render_with(text, |value, out| out.push_str(value))
    }

    /// As [`Self::render`], with each value put in single quotes for a POSIX shell, so a `run`
    /// command's `{{ inputs.goal }}` stays one word whatever the input holds (a published
    /// flow's inputs can come from an outside caller).
    pub fn render_shell(&self, text: &str) -> Result<String, String> {
        self.render_with(text, |value, out| {
            out.push('\'');
            out.push_str(&value.replace('\'', "'\\''"));
            out.push('\'');
        })
    }

    fn render_with(
        &self,
        text: &str,
        mut put: impl FnMut(&str, &mut String),
    ) -> Result<String, String> {
        let mut out = String::with_capacity(text.len());
        let mut rest = text;
        while let Some(start) = rest.find("{{") {
            out.push_str(&rest[..start]);
            let after = &rest[start + 2..];
            let end = after
                .find("}}")
                .ok_or_else(|| format!("unclosed {{{{ in {text:?}"))?;
            match self.eval(after[..end].trim())? {
                Value::String(s) => put(&s, &mut out),
                Value::Null => put("", &mut out),
                other => put(&other.to_string(), &mut out),
            }
            rest = &after[end + 2..];
        }
        out.push_str(rest);
        Ok(out)
    }
}

/// JSON to a CEL value. Integers stay integers; objects become string-keyed maps.
pub fn to_cel(value: &Value) -> Cel {
    match value {
        Value::Null => Cel::Null,
        Value::Bool(b) => Cel::Bool(*b),
        Value::Number(n) => match (n.as_i64(), n.as_u64(), n.as_f64()) {
            (Some(i), _, _) => Cel::Int(i),
            (None, Some(u), _) => Cel::UInt(u),
            (_, _, f) => Cel::Float(f.unwrap_or(f64::NAN)),
        },
        Value::String(s) => Cel::String(Arc::new(s.clone())),
        Value::Array(items) => Cel::List(Arc::new(items.iter().map(to_cel).collect())),
        Value::Object(map) => {
            let map: HashMap<String, Cel> =
                map.iter().map(|(k, v)| (k.clone(), to_cel(v))).collect();
            Cel::Map(CelMap::from(map))
        }
    }
}

/// A CEL value back to JSON (bytes as a list of numbers, other non-JSON values as null).
pub fn from_cel(value: &Cel) -> Value {
    match value {
        Cel::Null => Value::Null,
        Cel::Bool(b) => Value::Bool(*b),
        Cel::Int(i) => Value::from(*i),
        Cel::UInt(u) => Value::from(*u),
        Cel::Float(f) => Number::from_f64(*f).map_or(Value::Null, Value::Number),
        Cel::String(s) => Value::String(s.as_str().to_owned()),
        Cel::Bytes(b) => Value::from(b.as_slice().to_vec()),
        Cel::List(items) => Value::Array(items.iter().map(from_cel).collect()),
        Cel::Map(map) => {
            let mut out = Map::new();
            let mut entries: Vec<_> = map.map.iter().collect();
            entries.sort_by_key(|(k, _)| key_string(k));
            for (k, v) in entries {
                out.insert(key_string(k), from_cel(v));
            }
            Value::Object(out)
        }
        _ => Value::Null,
    }
}

fn key_string(key: &Key) -> String {
    match key {
        Key::Int(i) => i.to_string(),
        Key::Uint(u) => u.to_string(),
        Key::Bool(b) => b.to_string(),
        Key::String(s) => s.as_str().to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn scope() -> Scope {
        let Value::Object(inputs) = json!({"goal": "ship", "n": 3}) else {
            unreachable!()
        };
        let Value::Object(steps) = json!({
            "verify": {"status": "succeeded", "exit_code": 0, "stdout": "ok"},
            "review": {"status": "succeeded", "verdict": "approve", "output": {"items": [1, 2]}},
        }) else {
            unreachable!()
        };
        Scope {
            inputs,
            steps,
            locals: Map::new(),
            history: BTreeMap::new(),
        }
    }

    #[test]
    fn conditions_read_inputs_and_step_outputs() {
        let s = scope();
        assert!(
            s.condition("steps.verify.exit_code == 0 && steps.review.verdict == 'approve'")
                .unwrap()
        );
        assert!(s.condition("inputs.n > 2").unwrap());
        assert!(s.condition("size(steps.review.output.items) == 2").unwrap());
        assert!(s.condition("inputs.goal").is_err(), "not a bool");
        assert!(s.condition("steps.missing.status == 'x'").is_err());
    }

    #[test]
    fn templates_render_strings_raw_and_the_rest_as_json() {
        let s = scope();
        assert_eq!(
            s.render("Goal: {{inputs.goal}}, items {{ steps.review.output.items }}.")
                .unwrap(),
            "Goal: ship, items [1,2]."
        );
        assert_eq!(s.render("no templates").unwrap(), "no templates");
        assert!(s.render("{{ inputs.goal").is_err());
    }
}
