//! The Loadout model (plan §4.6): what a managed or local agent session starts with.
//!
//! One YAML document per layer (org, workspace, task); [`crate::merge`] combines them.
//! Named collections are maps keyed by name so a later layer can replace one entry, or
//! remove it with `null`, without restating the rest.

use std::collections::BTreeMap;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// A named collection. `null` in a later layer removes the entry.
pub type Named<T> = BTreeMap<String, Option<T>>;

/// The current schema version.
pub const VERSION: u32 = 1;

/// One Loadout layer, or the merged result.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Loadout {
    /// Schema version; 1.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<u32>,
    /// The harness a session starts with, by its key in `harnesses` (omp by default).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub harness: Option<String>,
    /// ACP harnesses: an ACP Registry id, or a command.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub harnesses: Named<Harness>,
    /// Agent Skills (`SKILL.md` folders).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub skills: Named<Skill>,
    /// MCP servers, passed per session in ACP `session/new.mcpServers`.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub mcp_servers: Named<McpServer>,
    /// Slash commands.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub commands: Named<Command>,
    /// Saved prompt templates.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub prompts: Named<Prompt>,
    /// Subagents the harness may delegate to.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub subagents: Named<Subagent>,
    /// Lifecycle hooks.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub hooks: Named<Hook>,
    /// Harness-native plugins, per harness key (Claude marketplaces, pi packages, omp
    /// extensions), passed to that harness's renderer untouched.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub harness_plugins: BTreeMap<String, Option<Value>>,
    /// Egress for the session's workspace.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub network: Option<Network>,
    /// The approval policy.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub policy: Option<Policy>,
    /// Environment for the harness. Values are plain text; secrets come from the outbound
    /// handler, never from here.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub env: BTreeMap<String, Option<String>>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Harness {
    /// ACP Registry id, e.g. `claude-agent-acp`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub registry: Option<String>,
    /// A command that speaks ACP on stdio, e.g. `omp`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub args: Vec<String>,
    /// A pinned version (registry or package).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub env: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Skill {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// A folder in the workspace (relative to the repo root).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// A git repository holding the skill.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub git: Option<String>,
    /// A pinned commit, tag or branch for `git`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rev: Option<String>,
    /// The folder inside `git`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subdir: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "lowercase", deny_unknown_fields)]
pub enum McpServer {
    Stdio {
        command: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        args: Vec<String>,
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        env: BTreeMap<String, String>,
    },
    /// Streamable HTTP. Auth headers for managed agents are injected by the outbound
    /// handler, so they are usually left out here.
    Http {
        url: String,
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        headers: BTreeMap<String, String>,
    },
    Sse {
        url: String,
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        headers: BTreeMap<String, String>,
    },
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Command {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Shown after the command name, e.g. `<issue number>`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub argument_hint: Option<String>,
    /// The prompt; `$ARGUMENTS` stands for what follows the command.
    pub prompt: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Prompt {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// The template; `{{name}}` placeholders are filled when it is used.
    pub template: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Subagent {
    pub description: String,
    /// The subagent's system prompt.
    pub prompt: String,
    /// e.g. `opus`, `haiku`; harnesses map it to a model they have.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_hint: Option<String>,
    /// Tools it may use; empty means the harness default.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tools: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum HookEvent {
    SessionStart,
    UserPromptSubmit,
    PreToolUse,
    PostToolUse,
    Stop,
    SubagentStop,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Hook {
    pub event: HookEvent,
    /// Tool name pattern for the tool events (e.g. `Bash`, `Edit|Write`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub matcher: Option<String>,
    /// A shell command run in the workspace.
    pub command: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_secs: Option<u32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum NetProfile {
    Public,
    Tailnet,
    Wireguard,
    CloudflareTunnel,
    Gateway,
}

/// Egress. Each field overrides the one before it when set; lists replace, never append.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Network {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<NetProfile>,
    /// Allowed hostnames (`*.example.com` for subdomains).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allow: Option<Vec<String>>,
    /// Denied hostnames, checked before `allow`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deny: Option<Vec<String>>,
    /// The profile's own settings (a tailnet tag, a gateway host), by profile.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub settings: Option<Value>,
    /// When true, later layers may not change `network`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub locked: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum PolicyPreset {
    /// Ask for every tool call that writes or runs.
    Ask,
    /// Reads are allowed without asking.
    AutoRead,
    /// Reads and file edits in the workspace are allowed.
    AutoEdit,
    /// Everything is allowed (sandboxes only).
    AutoAll,
}

/// The approval policy. Fields override like [`Network`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Policy {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preset: Option<PolicyPreset>,
    /// Tool patterns allowed without asking, on top of the preset.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allow: Option<Vec<String>>,
    /// Tool patterns always refused.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deny: Option<Vec<String>>,
    /// When true, later layers may not change `policy`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub locked: bool,
}

/// A Loadout that does not parse or does not hold together.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum LoadoutError {
    #[error("loadout YAML: {0}")]
    Parse(String),
    #[error("loadout: {0}")]
    Invalid(String),
}

impl Loadout {
    /// Parse one layer from YAML. Unknown keys are errors (they are usually typos).
    pub fn from_yaml(text: &str) -> Result<Self, LoadoutError> {
        let l: Loadout =
            serde_yaml_ng::from_str(text).map_err(|e| LoadoutError::Parse(e.to_string()))?;
        if let Some(v) = l.version
            && v != VERSION
        {
            return Err(LoadoutError::Invalid(format!(
                "version {v} is not supported (expected {VERSION})"
            )));
        }
        Ok(l)
    }

    pub fn to_yaml(&self) -> String {
        serde_yaml_ng::to_string(self).expect("a Loadout always serializes")
    }

    /// Entries of a named collection that are present (not removed).
    pub fn present<T>(map: &Named<T>) -> impl Iterator<Item = (&String, &T)> {
        map.iter().filter_map(|(k, v)| v.as_ref().map(|v| (k, v)))
    }

    /// Check a merged Loadout holds together: the default harness exists, every harness
    /// and skill names exactly one source, and names are safe to use as file names.
    pub fn validate(&self) -> Result<(), LoadoutError> {
        let bad = |m: String| Err(LoadoutError::Invalid(m));
        if let Some(h) = &self.harness
            && !matches!(self.harnesses.get(h), Some(Some(_)))
        {
            return bad(format!("the default harness {h:?} is not in harnesses"));
        }
        for (name, h) in Self::present(&self.harnesses) {
            if h.registry.is_some() == h.command.is_some() {
                return bad(format!(
                    "harness {name:?} needs exactly one of registry, command"
                ));
            }
        }
        for (name, s) in Self::present(&self.skills) {
            if s.path.is_some() == s.git.is_some() {
                return bad(format!("skill {name:?} needs exactly one of path, git"));
            }
            if s.git.is_none() && (s.rev.is_some() || s.subdir.is_some()) {
                return bad(format!("skill {name:?} has rev or subdir without git"));
            }
        }
        let names = self
            .harnesses
            .keys()
            .chain(self.skills.keys())
            .chain(self.mcp_servers.keys())
            .chain(self.commands.keys())
            .chain(self.prompts.keys())
            .chain(self.subagents.keys())
            .chain(self.hooks.keys());
        for name in names {
            let ok = !name.is_empty()
                && name.len() <= 64
                && name
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
                && !name.starts_with('.');
            if !ok {
                return bad(format!(
                    "{name:?} is not a valid name (letters, digits, - _ . ; up to 64)"
                ));
            }
        }
        Ok(())
    }
}

/// The JSON Schema of a Loadout layer (draft 2020-12), as checked in at
/// `crates/loadout/schema/loadout.schema.json`.
pub fn json_schema() -> Value {
    serde_json::to_value(schemars::schema_for!(Loadout)).expect("schema serializes")
}
