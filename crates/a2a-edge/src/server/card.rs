//! Agent Cards for our fleet agents.
//!
//! A card is served at `<url>/.well-known/agent-card.json`, where `<url>` is the agent's
//! JSON-RPC endpoint. Cards name a bearer security scheme: the hub only answers a caller with
//! one of the org's A2A keys, for the card as for the calls.

use protocol::a2a::{
    AgentCapabilities, AgentCard, AgentExtension, AgentInterface, AgentProvider, AgentSkill,
    PROTOCOL_VERSION,
};
use serde_json::{Map, Value, json};

use super::EXT_TURN_EVENT;

/// The one binding we serve.
pub const BINDING_JSONRPC: &str = "JSONRPC";
/// The name of the security scheme on every card.
pub const SECURITY_SCHEME: &str = "a2aKey";

/// What the hub knows about one published agent.
#[derive(Debug, Clone, PartialEq)]
pub struct CardSpec {
    pub name: String,
    pub description: String,
    /// The JSON-RPC endpoint, e.g. `https://hub.example/a2a/agents/aa_1`.
    pub url: String,
    /// The hub's version.
    pub version: String,
    pub skills: Vec<SkillSpec>,
    /// Who runs the hub (shown as the card's provider), if set.
    pub provider: Option<(String, String)>,
    /// Whether streaming (`SendStreamingMessage`, `SubscribeToTask`) is served.
    pub streaming: bool,
    /// Whether push notification configs are served.
    pub push_notifications: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SkillSpec {
    pub id: String,
    pub name: String,
    pub description: String,
    pub tags: Vec<String>,
    pub examples: Vec<String>,
}

/// Builds the card for one agent.
pub fn build(spec: &CardSpec) -> AgentCard {
    let mut extra = Map::new();
    extra.insert(
        "securitySchemes".to_owned(),
        json!({
            SECURITY_SCHEME: {
                "httpAuthSecurityScheme": {
                    "scheme": "Bearer",
                    "description": "An A2A key of the org that publishes this agent.",
                }
            }
        }),
    );
    extra.insert(
        "securityRequirements".to_owned(),
        json!([{ "schemes": { SECURITY_SCHEME: { "list": [] } } }]),
    );
    let skills = if spec.skills.is_empty() {
        vec![AgentSkill {
            id: "chat".to_owned(),
            name: "Chat".to_owned(),
            description: spec.description.clone(),
            tags: vec!["coding".to_owned()],
            examples: Vec::new(),
            input_modes: Vec::new(),
            output_modes: Vec::new(),
            extra: Map::new(),
        }]
    } else {
        spec.skills
            .iter()
            .map(|s| AgentSkill {
                id: s.id.clone(),
                name: s.name.clone(),
                description: s.description.clone(),
                tags: s.tags.clone(),
                examples: s.examples.clone(),
                input_modes: Vec::new(),
                output_modes: Vec::new(),
                extra: Map::new(),
            })
            .collect()
    };
    AgentCard {
        name: spec.name.clone(),
        description: spec.description.clone(),
        supported_interfaces: vec![AgentInterface {
            url: spec.url.clone(),
            protocol_binding: BINDING_JSONRPC.to_owned(),
            protocol_version: PROTOCOL_VERSION.to_owned(),
            tenant: None,
        }],
        provider: spec
            .provider
            .as_ref()
            .map(|(organization, url)| AgentProvider {
                url: url.clone(),
                organization: organization.clone(),
            }),
        version: spec.version.clone(),
        documentation_url: None,
        capabilities: AgentCapabilities {
            streaming: Some(spec.streaming),
            push_notifications: Some(spec.push_notifications),
            extensions: vec![AgentExtension {
                uri: EXT_TURN_EVENT.to_owned(),
                description: Some(
                    "TurnEvent details (reasoning, tool calls, diffs, approvals) as data parts."
                        .to_owned(),
                ),
                required: Some(false),
                params: None,
            }],
            extended_agent_card: Some(false),
        },
        default_input_modes: vec!["text/plain".to_owned()],
        default_output_modes: vec!["text/plain".to_owned()],
        skills,
        icon_url: None,
        extra,
    }
}

/// The card as JSON.
pub fn to_json(card: &AgentCard) -> Value {
    serde_json::to_value(card).unwrap_or(Value::Null)
}
