//! pi (pi.dev, `@mariozechner/pi-coding-agent`) through the pinned `pi-acp` adapter.
//! Project layout under `.pi/`: `skills/<name>/`, `prompts/<name>.md` (prompt
//! templates, which are pi's slash commands), `extensions/*.ts` and `settings.json`,
//! whose `packages` list is where pi.dev packages go.
//!
//! pi has no built-in MCP or subagents. MCP works through the `pi-mcp-adapter`
//! package, which reads the project `.mcp.json`; `pi-acp` does not pass
//! `session/new.mcpServers` on to pi.

use serde_json::{Value, json};

use super::omp::{prompts, settings};
use super::{Kind, Launch, Level, Rendered, hook_module, markdown, mcp_json};
use crate::schema::{Harness, Loadout};

pub const DIR: &str = ".pi";
/// The ACP adapter, pinned. npm package `pi-acp` (unscoped; pi itself is the scoped
/// `@mariozechner/pi-coding-agent`). Checked on npm 2026-12-16.
pub const ADAPTER: &str = "pi-acp";
pub const ADAPTER_VERSION: &str = "0.0.36";
/// The package that gives pi MCP support.
pub const MCP_PACKAGE: &str = "pi-mcp-adapter";

pub fn render(l: &Loadout, h: &Harness) -> Rendered {
    let launch = match h.command.as_deref() {
        None | Some("pi-acp" | "pi-acpinator" | "pi") => {
            let pkg = match h.command.as_deref() {
                Some("pi-acpinator") => "pi-acpinator",
                _ => ADAPTER,
            };
            let version = h.version.as_deref().unwrap_or(ADAPTER_VERSION);
            Launch {
                command: "npx".into(),
                args: vec!["-y".into(), format!("{pkg}@{version}")],
            }
        }
        Some(cmd) => Launch {
            command: cmd.into(),
            args: h.args.clone(),
        },
    };
    let mut r = Rendered::new(Kind::Pi, launch, l, h);
    // pi checks npm for a newer version on every session/new; a sandbox may not reach it.
    r.env
        .entry("PI_SKIP_VERSION_CHECK".into())
        .or_insert_with(|| "1".into());
    r.place_skills(l, &format!("{DIR}/skills"));

    for (name, c) in Loadout::present(&l.commands) {
        r.files.insert(
            format!("{DIR}/prompts/{name}.md"),
            markdown(
                &[
                    ("description", c.description.as_ref().map(|d| json!(d))),
                    ("argument-hint", c.argument_hint.as_ref().map(|d| json!(d))),
                ],
                &c.prompt,
            ),
        );
        r.report(
            Level::Adapted,
            "commands",
            name,
            "rendered as a pi prompt template, which pi offers as a slash command",
        );
    }
    let before: Vec<String> = r.files.keys().cloned().collect();
    let mut tmp = Rendered {
        files: Default::default(),
        reports: vec![],
        ..r.clone()
    };
    prompts(l, &mut tmp, &format!("{DIR}/prompts"));
    for (path, body) in tmp.files {
        let name = path
            .trim_start_matches(&format!("{DIR}/prompts/"))
            .trim_end_matches(".md")
            .to_owned();
        if before.contains(&path) {
            r.report(
                Level::Unsupported,
                "prompts",
                &name,
                "a command of the same name already uses this prompt template; rename one",
            );
        } else {
            r.files.insert(path, body);
        }
    }
    r.reports.extend(tmp.reports);

    for (name, _) in Loadout::present(&l.subagents) {
        r.report(
            Level::Unsupported,
            "subagents",
            name,
            "pi has no subagents; use omp or claude, or a pi package that adds them",
        );
    }

    let packages = match l.harness_plugins.get("pi") {
        Some(Some(Value::Object(m))) => m.get("packages").cloned(),
        _ => None,
    };
    let has_mcp_package = packages
        .as_ref()
        .and_then(Value::as_array)
        .is_some_and(|ps| ps.iter().any(|p| package_name(p) == Some(MCP_PACKAGE)));
    if let Some(m) = mcp_json(l) {
        if has_mcp_package {
            r.files.insert(".mcp.json".into(), m);
        } else {
            for (name, _) in Loadout::present(&l.mcp_servers) {
                r.report(
                    Level::Unsupported,
                    "mcp_servers",
                    name,
                    "pi has no built-in MCP; add npm:pi-mcp-adapter to harness_plugins.pi.packages",
                );
            }
        }
    }
    if let Some(module) = hook_module(l, &mut r) {
        r.files
            .insert(format!("{DIR}/extensions/sm-loadout.ts"), module);
    }
    settings(l, &mut r, "pi", &format!("{DIR}/settings.json"), None);
    r
}

/// `npm:pi-mcp-adapter@1.2` or `{ "source": "npm:pi-mcp-adapter" }` → `pi-mcp-adapter`.
fn package_name(p: &Value) -> Option<&str> {
    let s = match p {
        Value::String(s) => s.as_str(),
        Value::Object(o) => o.get("source")?.as_str()?,
        _ => return None,
    };
    let s = s.strip_prefix("npm:").unwrap_or(s);
    if s.is_empty() {
        return None;
    }
    // Keep a scope's leading @ but drop a trailing @version.
    match s[1..].find('@') {
        Some(i) => Some(&s[..i + 1]),
        None => Some(s),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn package_names() {
        assert_eq!(
            package_name(&json!("npm:pi-mcp-adapter")),
            Some("pi-mcp-adapter")
        );
        assert_eq!(
            package_name(&json!("npm:pi-mcp-adapter@7.0.1")),
            Some("pi-mcp-adapter")
        );
        assert_eq!(package_name(&json!("npm:@org/pkg@1")), Some("@org/pkg"));
        assert_eq!(
            package_name(&json!({"source": "npm:pi-mcp-adapter"})),
            Some("pi-mcp-adapter")
        );
    }
}
