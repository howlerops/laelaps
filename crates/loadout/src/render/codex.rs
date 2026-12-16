//! Codex CLI through the `codex-acp` adapter. Project layout: skills in
//! `.agents/skills/<name>/`, everything else in `.codex/config.toml` (MCP servers,
//! hooks, `[agents.<name>]` roles whose instructions live in `.codex/agents/<name>.toml`).
//!
//! Codex reads `.codex/config.toml` only for a project the user has trusted, so the
//! runner also passes the MCP servers in `session/new`. Codex has no project slash
//! commands or saved prompts; both become skills, which Codex runs as `$name`.

use serde_json::{Map, Value, json};

use super::claude::hooks;
use super::{
    Kind, Launch, Level, MODEL_KEY_PLACEHOLDER, Rendered, SkillPlacement, markdown, positional,
    sorted,
};
use crate::schema::{Harness, Loadout, McpServer};

pub const DIR: &str = ".codex";
pub const SKILLS: &str = ".agents/skills";
/// npm package behind the `codex-acp` registry id.
pub const ADAPTER_PACKAGE: &str = "@zed-industries/codex-acp";

pub fn render(l: &Loadout, h: &Harness) -> Rendered {
    let launch = match (&h.command, &h.version) {
        (Some(cmd), _) => Launch {
            command: cmd.clone(),
            args: h.args.clone(),
        },
        (None, Some(v)) => Launch {
            command: "npx".into(),
            args: vec!["-y".into(), format!("{ADAPTER_PACKAGE}@{v}")],
        },
        (None, None) => Launch {
            command: "codex-acp".into(),
            args: vec![],
        },
    };
    let mut r = Rendered::new(Kind::Codex, launch, l, h);
    r.env
        .entry("OPENAI_API_KEY".into())
        .or_insert_with(|| MODEL_KEY_PLACEHOLDER.into());
    r.place_skills(l, SKILLS);

    as_skills(
        l,
        &mut r,
        SKILLS,
        "Codex has no project slash commands; rendered as a skill, run as $name (no $ARGUMENTS)",
        "Codex has no saved prompts; rendered as a skill, run as $name",
    );

    let mut config = match l.harness_plugins.get("codex") {
        Some(Some(Value::Object(m))) => m.clone(),
        Some(Some(_)) => {
            r.report(
                Level::Unsupported,
                "harness_plugins",
                "codex",
                "expected an object of config.toml keys",
            );
            Map::new()
        }
        _ => Map::new(),
    };

    let mut servers = Map::new();
    for (name, s) in Loadout::present(&l.mcp_servers) {
        let v = match s {
            McpServer::Stdio { command, args, env } => {
                let mut v = json!({"command": command});
                if !args.is_empty() {
                    v["args"] = json!(args);
                }
                if !env.is_empty() {
                    v["env"] = json!(env);
                }
                v
            }
            McpServer::Http { url, headers } => {
                let mut v = json!({"url": url});
                if !headers.is_empty() {
                    v["http_headers"] = json!(headers);
                }
                v
            }
            McpServer::Sse { .. } => {
                r.report(
                    Level::Unsupported,
                    "mcp_servers",
                    name,
                    "Codex speaks stdio and streamable HTTP MCP only, not SSE",
                );
                continue;
            }
        };
        servers.insert(name.clone(), v);
    }
    // codex-acp takes the same transports in session/new.
    r.session_mcp
        .retain(|s| s.get("type").and_then(Value::as_str) != Some("sse"));
    if !servers.is_empty() {
        merge_table(&mut config, "mcp_servers", servers);
    }

    let hooks = hooks(l);
    if !hooks.is_empty() {
        merge_table(&mut config, "hooks", hooks);
        merge_table(
            &mut config,
            "features",
            Map::from_iter([("hooks".to_owned(), json!(true))]),
        );
    }

    let mut agents = Map::new();
    for (name, a) in Loadout::present(&l.subagents) {
        let path = format!("{DIR}/agents/{name}.toml");
        r.files.insert(
            path,
            toml_text(&json!({ "developer_instructions": a.prompt })),
        );
        agents.insert(
            name.clone(),
            json!({"description": a.description, "config_file": format!("agents/{name}.toml")}),
        );
        if a.model_hint.is_some() || !a.tools.is_empty() {
            r.report(
                Level::Adapted,
                "subagents",
                name,
                "Codex roles take no model hint or tool list; both were left out",
            );
        }
    }
    if !agents.is_empty() {
        merge_table(&mut config, "agents", agents);
    }

    if !config.is_empty() {
        r.report(
            Level::Adapted,
            "harness",
            "codex",
            "Codex reads .codex/config.toml only in a project the user trusts; MCP servers also go in session/new",
        );
        r.files.insert(
            format!("{DIR}/config.toml"),
            toml_text(&Value::Object(config)),
        );
    }
    r
}

/// Add `entries` under `config[key]`, keeping what the passthrough already put there.
fn merge_table(config: &mut Map<String, Value>, key: &str, entries: Map<String, Value>) {
    let slot = config
        .entry(key)
        .or_insert_with(|| Value::Object(Map::new()));
    if let Value::Object(m) = slot {
        m.extend(entries);
    } else {
        *slot = Value::Object(entries);
    }
}

fn toml_text(v: &Value) -> String {
    toml::to_string(&sorted(v)).expect("a rendered codex config is valid TOML")
}

/// Commands and prompts as skills under `dir`, for harnesses with neither. A name
/// already taken by a skill or an earlier entry is reported.
pub(crate) fn as_skills(
    l: &Loadout,
    r: &mut Rendered,
    dir: &str,
    command_why: &str,
    prompt_why: &str,
) {
    let skill_names: Vec<String> = r
        .skills
        .iter()
        .map(|s: &SkillPlacement| s.name.clone())
        .collect();
    let mut one = |section: &'static str, name: &str, desc: Option<&str>, body: &str, why: &str| {
        let path = format!("{dir}/{name}/SKILL.md");
        if skill_names.iter().any(|n| n == name) || r.files.contains_key(&path) {
            r.report(
                Level::Unsupported,
                section,
                name,
                "a skill of the same name already exists; rename one",
            );
            return;
        }
        let description = desc
            .map(str::to_owned)
            .unwrap_or_else(|| format!("The {name} {section} entry"));
        r.files.insert(
            path,
            markdown(
                &[
                    ("name", Some(json!(name))),
                    ("description", Some(json!(description))),
                ],
                body,
            ),
        );
        r.report(Level::Adapted, section, name, why);
    };
    for (name, c) in Loadout::present(&l.commands) {
        one(
            "commands",
            name,
            c.description.as_deref(),
            &c.prompt,
            command_why,
        );
    }
    for (name, p) in Loadout::present(&l.prompts) {
        let (body, _) = positional(&p.template);
        one("prompts", name, p.description.as_deref(), &body, prompt_why);
    }
}
