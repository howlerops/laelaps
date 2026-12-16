//! Renderers: write a merged [`Loadout`] into one harness's native project layout.
//!
//! A renderer returns a [`Rendered`] plan and touches no disk: the files to write
//! (relative to the project root), where each skill goes, the MCP servers to pass in
//! ACP `session/new.mcpServers`, the session env, how to launch the harness, and a
//! report of everything it had to adapt or could not carry. Plan §4.6: unsupported
//! features are reported, never silently dropped.
//!
//! `network` and `policy` are not harness-native: the workspace outbound handler and
//! the runner's permission responder apply them, so renderers leave them alone.
//!
//! Harnesses done so far: omp (the default, rev 7), pi, claude, codex, opencode, gemini, goose.

pub mod claude;
pub mod codex;
pub mod gemini;
pub mod goose;
pub mod omp;
pub mod opencode;
pub mod pi;

use std::collections::BTreeMap;
use std::fmt::Write as _;

use serde_json::{Value, json};

use crate::schema::{Harness, HookEvent, Loadout, McpServer, Skill};

/// The model key a rendered tree carries. The workspace outbound handler swaps in the
/// real key on the way out, so no key ever enters the sandbox.
pub const MODEL_KEY_PLACEHOLDER: &str = "sm-placeholder-injected-by-outbound-handler";

/// Which renderer a harness entry uses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Omp,
    Pi,
    Claude,
    Codex,
    Opencode,
    Gemini,
    Goose,
}

impl Kind {
    /// Pick the renderer from the harness entry's name, command or registry id.
    pub fn detect(name: &str, h: &Harness) -> Option<Self> {
        let probe = h
            .command
            .as_deref()
            .or(h.registry.as_deref())
            .unwrap_or(name);
        let base = probe.rsplit('/').next().unwrap_or(probe);
        match (name, base) {
            ("omp", _) | (_, "omp") => Some(Kind::Omp),
            ("pi", _) | (_, "pi" | "pi-acp" | "pi-acpinator") => Some(Kind::Pi),
            ("claude", _) | (_, "claude" | "claude-agent-acp" | "claude-code-acp") => {
                Some(Kind::Claude)
            }
            ("codex", _) | (_, "codex" | "codex-acp") => Some(Kind::Codex),
            ("opencode", _) | (_, "opencode" | "opencode-ai") => Some(Kind::Opencode),
            ("gemini", _) | (_, "gemini" | "gemini-cli") => Some(Kind::Gemini),
            ("goose", _) | (_, "goose") => Some(Kind::Goose),
            _ => None,
        }
    }
}

/// How a renderer treated something the Loadout asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    /// Carried, but in a different shape (say a saved prompt as a slash command).
    Adapted,
    /// Not carried. The reason says what to do instead.
    Unsupported,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Report {
    pub level: Level,
    pub section: &'static str,
    pub name: String,
    pub reason: String,
}

/// Where a skill comes from. The runner copies or fetches it into [`SkillPlacement::dest`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SkillSource {
    Path(String),
    Git {
        url: String,
        rev: Option<String>,
        subdir: Option<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillPlacement {
    pub name: String,
    pub dest: String,
    pub source: SkillSource,
}

/// How to start the harness as an ACP agent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Launch {
    pub command: String,
    pub args: Vec<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Rendered {
    pub kind: Kind,
    pub launch: Launch,
    /// Project-relative path to file contents.
    pub files: BTreeMap<String, String>,
    pub skills: Vec<SkillPlacement>,
    /// ACP `session/new.mcpServers`, the primary way MCP reaches a harness.
    pub session_mcp: Vec<Value>,
    pub env: BTreeMap<String, String>,
    pub reports: Vec<Report>,
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum RenderError {
    #[error("the Loadout names no harness and has no default harness")]
    NoHarness,
    #[error("harness {0:?} is not in the Loadout")]
    Missing(String),
    #[error("no renderer for harness {0:?} yet")]
    NoRenderer(String),
}

/// Render `loadout` for `harness`, or for its default harness when `None`.
pub fn render(loadout: &Loadout, harness: Option<&str>) -> Result<Rendered, RenderError> {
    let name = harness
        .or(loadout.harness.as_deref())
        .ok_or(RenderError::NoHarness)?;
    let h = match loadout.harnesses.get(name) {
        Some(Some(h)) => h,
        _ => return Err(RenderError::Missing(name.to_owned())),
    };
    let kind = Kind::detect(name, h).ok_or_else(|| RenderError::NoRenderer(name.to_owned()))?;
    let mut r = match kind {
        Kind::Omp => omp::render(loadout, h),
        Kind::Pi => pi::render(loadout, h),
        Kind::Claude => claude::render(loadout, h),
        Kind::Codex => codex::render(loadout, h),
        Kind::Opencode => opencode::render(loadout, h),
        Kind::Gemini => gemini::render(loadout, h),
        Kind::Goose => goose::render(loadout, h),
    };
    r.reports.sort();
    Ok(r)
}

impl Rendered {
    pub(crate) fn new(kind: Kind, launch: Launch, l: &Loadout, h: &Harness) -> Self {
        let mut env: BTreeMap<String, String> = l
            .env
            .iter()
            .filter_map(|(k, v)| v.clone().map(|v| (k.clone(), v)))
            .collect();
        env.extend(h.env.clone());
        Rendered {
            kind,
            launch,
            files: BTreeMap::new(),
            skills: Vec::new(),
            session_mcp: session_mcp(l),
            env,
            reports: Vec::new(),
        }
    }

    pub(crate) fn report(&mut self, level: Level, section: &'static str, name: &str, why: &str) {
        self.reports.push(Report {
            level,
            section,
            name: name.to_owned(),
            reason: why.to_owned(),
        });
    }

    pub(crate) fn place_skills(&mut self, l: &Loadout, dir: &str) {
        for (name, s) in Loadout::present(&l.skills) {
            self.skills.push(SkillPlacement {
                name: name.clone(),
                dest: format!("{dir}/{name}"),
                source: skill_source(s),
            });
        }
    }

    /// A stable text dump for snapshot tests.
    pub fn snapshot(&self) -> String {
        let mut o = String::new();
        let _ = writeln!(o, "kind: {:?}", self.kind);
        let _ = writeln!(
            o,
            "launch: {} {}",
            self.launch.command,
            self.launch.args.join(" ")
        );
        let _ = writeln!(o, "\n== env");
        for (k, v) in &self.env {
            let _ = writeln!(o, "{k}={v}");
        }
        let _ = writeln!(o, "\n== skills");
        for s in &self.skills {
            let _ = writeln!(o, "{} -> {} from {:?}", s.name, s.dest, s.source);
        }
        let _ = writeln!(o, "\n== session/new.mcpServers");
        let _ = writeln!(
            o,
            "{}",
            serde_json::to_string_pretty(&sorted(&Value::Array(self.session_mcp.clone())))
                .expect("json")
        );
        let _ = writeln!(o, "\n== reports");
        for r in &self.reports {
            let _ = writeln!(o, "{:?} {} {:?}: {}", r.level, r.section, r.name, r.reason);
        }
        for (path, body) in &self.files {
            let _ = writeln!(o, "\n== file {path}");
            o.push_str(body);
            if !body.ends_with('\n') {
                o.push('\n');
            }
        }
        o
    }
}

fn skill_source(s: &Skill) -> SkillSource {
    match (&s.path, &s.git) {
        (Some(p), _) => SkillSource::Path(p.clone()),
        (None, Some(url)) => SkillSource::Git {
            url: url.clone(),
            rev: s.rev.clone(),
            subdir: s.subdir.clone(),
        },
        // validate() guarantees one of the two.
        (None, None) => SkillSource::Path(String::new()),
    }
}

fn pairs(m: &BTreeMap<String, String>) -> Vec<Value> {
    m.iter()
        .map(|(k, v)| json!({"name": k, "value": v}))
        .collect()
}

/// MCP servers in the ACP `session/new` shape (env and headers as name/value lists).
fn session_mcp(l: &Loadout) -> Vec<Value> {
    Loadout::present(&l.mcp_servers)
        .map(|(name, s)| match s {
            McpServer::Stdio { command, args, env } => {
                json!({"name": name, "command": command, "args": args, "env": pairs(env)})
            }
            McpServer::Http { url, headers } => {
                json!({"type": "http", "name": name, "url": url, "headers": pairs(headers)})
            }
            McpServer::Sse { url, headers } => {
                json!({"type": "sse", "name": name, "url": url, "headers": pairs(headers)})
            }
        })
        .collect()
}

/// MCP servers in the `{"mcpServers": {...}}` file shape that omp and Claude Code read.
pub(crate) fn mcp_json(l: &Loadout) -> Option<String> {
    let mut servers = serde_json::Map::new();
    for (name, s) in Loadout::present(&l.mcp_servers) {
        let v = match s {
            McpServer::Stdio { command, args, env } => {
                let mut v = json!({"type": "stdio", "command": command});
                if !args.is_empty() {
                    v["args"] = json!(args);
                }
                if !env.is_empty() {
                    v["env"] = json!(env);
                }
                v
            }
            McpServer::Http { url, headers } | McpServer::Sse { url, headers } => {
                let t = if matches!(s, McpServer::Http { .. }) {
                    "http"
                } else {
                    "sse"
                };
                let mut v = json!({"type": t, "url": url});
                if !headers.is_empty() {
                    v["headers"] = json!(headers);
                }
                v
            }
        };
        servers.insert(name.clone(), v);
    }
    (!servers.is_empty()).then(|| pretty(&json!({ "mcpServers": servers })))
}

/// `v` with every object's keys in sorted order, so output does not depend on whether
/// serde_json's preserve_order feature is on in this build.
pub(crate) fn sorted(v: &Value) -> Value {
    match v {
        Value::Object(m) => {
            let mut keys: Vec<&String> = m.keys().collect();
            keys.sort();
            Value::Object(
                keys.into_iter()
                    .map(|k| (k.clone(), sorted(&m[k])))
                    .collect(),
            )
        }
        Value::Array(a) => Value::Array(a.iter().map(sorted).collect()),
        other => other.clone(),
    }
}

pub(crate) fn pretty(v: &Value) -> String {
    let mut s = serde_json::to_string_pretty(&sorted(v)).expect("json");
    s.push('\n');
    s
}

/// A markdown file with YAML frontmatter. `fields` keep their order; `None` is skipped.
pub(crate) fn markdown(fields: &[(&str, Option<Value>)], body: &str) -> String {
    let mut m = serde_yaml_ng::Mapping::new();
    for (k, v) in fields {
        if let Some(v) = v {
            m.insert((*k).into(), serde_yaml_ng::to_value(v).expect("yaml"));
        }
    }
    let mut out = String::new();
    if !m.is_empty() {
        out.push_str("---\n");
        out.push_str(&serde_yaml_ng::to_string(&m).expect("yaml"));
        out.push_str("---\n\n");
    }
    out.push_str(body.trim_end());
    out.push('\n');
    out
}

/// Turn `{{name}}` placeholders into pi/omp prompt-template arguments (`$1`, `$2`, …,
/// in order of first use). Returns the new text and the names in order.
pub(crate) fn positional(template: &str) -> (String, Vec<String>) {
    let mut names: Vec<String> = Vec::new();
    let mut out = String::new();
    let mut rest = template;
    while let Some(start) = rest.find("{{") {
        let Some(len) = rest[start + 2..].find("}}") else {
            break;
        };
        let name = rest[start + 2..start + 2 + len].trim();
        if name.is_empty()
            || !name
                .chars()
                .all(|c| c.is_alphanumeric() || c == '_' || c == '-')
        {
            out.push_str(&rest[..start + 2]);
            rest = &rest[start + 2..];
            continue;
        }
        let i = match names.iter().position(|n| n == name) {
            Some(i) => i,
            None => {
                names.push(name.to_owned());
                names.len() - 1
            }
        };
        out.push_str(&rest[..start]);
        let _ = write!(out, "${}", i + 1);
        rest = &rest[start + 2 + len + 2..];
    }
    out.push_str(rest);
    (out, names)
}

/// The TypeScript hook module shared by omp (`hooks/`) and pi (`extensions/`): both run
/// the same `pi.on(event, handler)` API. A `pre_tool_use` hook that exits non-zero
/// blocks the tool call, as in Claude Code.
pub(crate) fn hook_module(l: &Loadout, r: &mut Rendered) -> Option<String> {
    let mut entries = Vec::new();
    for (name, h) in Loadout::present(&l.hooks) {
        let event = match h.event {
            HookEvent::SessionStart => "session_start",
            HookEvent::UserPromptSubmit => "before_agent_start",
            HookEvent::PreToolUse => "tool_call",
            HookEvent::PostToolUse => "tool_result",
            HookEvent::Stop => "agent_end",
            HookEvent::SubagentStop => {
                r.report(
                    Level::Unsupported,
                    "hooks",
                    name,
                    "this harness has no subagent-stop event; run it on stop instead",
                );
                continue;
            }
        };
        if h.matcher.is_some() && !matches!(h.event, HookEvent::PreToolUse | HookEvent::PostToolUse)
        {
            r.report(
                Level::Adapted,
                "hooks",
                name,
                "matcher ignored: it only applies to tool events",
            );
        }
        entries.push(json!({
            "name": name,
            "event": event,
            "matcher": h.matcher,
            "command": h.command,
            "timeoutMs": u64::from(h.timeout_secs.unwrap_or(60)) * 1000,
        }));
    }
    if entries.is_empty() {
        return None;
    }
    let hooks = serde_json::to_string_pretty(&sorted(&Value::Array(entries))).expect("json");
    Some(format!(
        r#"// Generated by sprite-machine from the Loadout's hooks. Do not edit: changes are
// overwritten on the next render.
import {{ spawnSync }} from "node:child_process";

const HOOKS = {hooks};

function run(hook: (typeof HOOKS)[number], payload: unknown, cwd: string | undefined) {{
	return spawnSync(hook.command, {{
		shell: true,
		cwd,
		input: JSON.stringify(payload),
		timeout: hook.timeoutMs,
		encoding: "utf8",
	}});
}}

// Tool names differ by harness ("Edit" in Claude Code, "edit" here), so matchers
// compare without case.
function matches(hook: (typeof HOOKS)[number], tool: string | undefined) {{
	if (!hook.matcher || !tool) return true;
	return new RegExp(`^(?:${{hook.matcher}})$`, "i").test(tool);
}}

export default function (pi: any) {{
	for (const hook of HOOKS) {{
		pi.on(hook.event, async (event: any, ctx: any) => {{
			if (!matches(hook, event?.toolName)) return undefined;
			const res = run(hook, event, ctx?.cwd);
			if (hook.event === "tool_call" && res.status !== 0) {{
				return {{ block: true, reason: (res.stderr || res.stdout || `hook ${{hook.name}} failed`).trim() }};
			}}
			return undefined;
		}});
	}}
}}
"#
    ))
}
