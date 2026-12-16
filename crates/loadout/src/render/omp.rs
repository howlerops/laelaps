//! oh-my-pi (`omp`), the default harness (rev 7). Project layout under `.omp/`, as
//! omp 19.x discovers it: `skills/<name>/`, `commands/<name>.md`, `prompts/<name>.md`,
//! `agents/<name>.md` (task subagents), `hooks/pre|post/*.ts` (modules on the
//! `pi.on(event)` hook API), `mcp.json` and `settings.json`.

use serde_json::{Value, json};

use super::{Kind, Launch, Level, Rendered, hook_module, markdown, mcp_json, positional, pretty};
use crate::schema::{Harness, Loadout};

pub const DIR: &str = ".omp";

pub fn render(l: &Loadout, h: &Harness) -> Rendered {
    let launch = Launch {
        command: h.command.clone().unwrap_or_else(|| "omp".into()),
        args: if h.command.is_some() {
            h.args.clone()
        } else {
            vec!["acp".into()]
        },
    };
    let mut r = Rendered::new(Kind::Omp, launch, l, h);
    if h.registry.is_some() {
        r.report(
            Level::Adapted,
            "harnesses",
            "omp",
            "omp is not in the ACP Registry; launched as `omp acp`",
        );
    }
    r.place_skills(l, &format!("{DIR}/skills"));
    shared(l, &mut r, DIR);

    for (name, a) in Loadout::present(&l.subagents) {
        let tools: Vec<String> = a.tools.iter().map(|t| t.to_lowercase()).collect();
        r.files.insert(
            format!("{DIR}/agents/{name}.md"),
            markdown(
                &[
                    ("name", Some(json!(name))),
                    ("description", Some(json!(a.description))),
                    ("tools", (!tools.is_empty()).then(|| json!(tools))),
                    ("model", a.model_hint.as_ref().map(|m| json!(m))),
                ],
                &a.prompt,
            ),
        );
        if !a.tools.is_empty() {
            r.report(
                Level::Adapted,
                "subagents",
                name,
                "tool names lower-cased to omp's built-in names",
            );
        }
    }
    if let Some(m) = mcp_json(l) {
        r.files.insert(format!("{DIR}/mcp.json"), m);
    }
    if let Some(module) = hook_module(l, &mut r) {
        r.files
            .insert(format!("{DIR}/hooks/pre/sm-loadout.ts"), module);
    }
    settings(l, &mut r, "omp", &format!("{DIR}/settings.json"), None);
    r
}

/// Commands and saved prompts, laid out the same way by omp and pi.
pub(crate) fn shared(l: &Loadout, r: &mut Rendered, dir: &str) {
    for (name, c) in Loadout::present(&l.commands) {
        r.files.insert(
            format!("{dir}/commands/{name}.md"),
            markdown(
                &[
                    ("description", c.description.as_ref().map(|d| json!(d))),
                    ("argument-hint", c.argument_hint.as_ref().map(|d| json!(d))),
                ],
                &c.prompt,
            ),
        );
    }
    prompts(l, r, &format!("{dir}/prompts"));
}

pub(crate) fn prompts(l: &Loadout, r: &mut Rendered, dir: &str) {
    for (name, p) in Loadout::present(&l.prompts) {
        let (body, args) = positional(&p.template);
        let hint = (!args.is_empty()).then(|| {
            json!(
                args.iter()
                    .map(|a| format!("<{a}>"))
                    .collect::<Vec<_>>()
                    .join(" ")
            )
        });
        r.files.insert(
            format!("{dir}/{name}.md"),
            markdown(
                &[
                    ("description", p.description.as_ref().map(|d| json!(d))),
                    ("argument-hint", hint),
                ],
                &body,
            ),
        );
        if !args.is_empty() {
            r.report(
                Level::Adapted,
                "prompts",
                name,
                &format!(
                    "named placeholders become positional arguments: {}",
                    args.iter()
                        .enumerate()
                        .map(|(i, a)| format!("{a}=${}", i + 1))
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
            );
        }
    }
}

/// `harness_plugins.<key>` is copied untouched into the harness's settings file. When
/// `packages` is set, it is merged in under that key first (pi only).
pub(crate) fn settings(
    l: &Loadout,
    r: &mut Rendered,
    key: &str,
    path: &str,
    packages: Option<Value>,
) {
    let mut out = serde_json::Map::new();
    match l.harness_plugins.get(key) {
        Some(Some(Value::Object(m))) => out.extend(m.clone()),
        Some(Some(other)) if packages.is_none() => {
            r.report(
                Level::Unsupported,
                "harness_plugins",
                key,
                &format!(
                    "expected an object of settings keys, got {}",
                    kind_of(other)
                ),
            );
        }
        _ => {}
    }
    if let Some(p) = packages {
        out.insert("packages".into(), p);
    }
    if !out.is_empty() {
        r.files.insert(path.to_owned(), pretty(&Value::Object(out)));
    }
}

fn kind_of(v: &Value) -> &'static str {
    match v {
        Value::Null => "null",
        Value::Bool(_) => "a boolean",
        Value::Number(_) => "a number",
        Value::String(_) => "a string",
        Value::Array(_) => "a list",
        Value::Object(_) => "an object",
    }
}
