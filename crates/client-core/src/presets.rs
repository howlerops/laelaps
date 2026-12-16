//! Workspace approval presets: `GET/POST /v1/presets`, `DELETE /v1/presets/{id}`
//! (client-api.md §5.10, M3-011b).
//!
//! A preset allows, without asking, the approvals in one workspace of one tool kind, one tool
//! call title, or both. A client adds one when someone picks an `allow_always` option
//! ([`preset_for_answer`] builds the body); the runner's auto-allow (M4-008) reads them.

use protocol::turn_event::{Interrupt, PermissionOptionKind, ToolKind};
use serde::{Deserialize, Serialize};

use crate::prompts::{HubRequestError, call};

/// A preset as the hub stores it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApprovalPreset {
    pub id: String,
    pub workspace: String,
    #[serde(default)]
    pub machine_id: Option<String>,
    #[serde(default)]
    pub tool_kind: Option<String>,
    #[serde(default)]
    pub title: Option<String>,
    pub decision: String,
    #[serde(default)]
    pub created_by: Option<String>,
    pub created_at_ms: i64,
}

/// The `POST /v1/presets` body: a workspace and a tool kind, a title or both.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NewPreset {
    pub workspace: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub machine_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_kind: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
}

/// The preset that picking `option_id` on `interrupt` asks for, or `None` when that option is not
/// `allow_always` (or is not one of the interrupt's). With the tool call's `tool_kind` the preset
/// covers that kind; without, the tool call's title.
pub fn preset_for_answer(
    interrupt: &Interrupt,
    option_id: &str,
    tool_kind: Option<ToolKind>,
    workspace: &str,
    machine_id: Option<&str>,
) -> Option<NewPreset> {
    let option = interrupt
        .options
        .as_deref()?
        .iter()
        .find(|option| option.option_id == option_id)?;
    if option.kind != PermissionOptionKind::AllowAlways || workspace.is_empty() {
        return None;
    }
    let tool_kind = tool_kind
        .and_then(|kind| serde_json::to_value(kind).ok())
        .and_then(|value| value.as_str().map(str::to_owned));
    let title = match tool_kind {
        Some(_) => None,
        None if interrupt.title.trim().is_empty() => return None,
        None => Some(interrupt.title.trim().to_owned()),
    };
    Some(NewPreset {
        workspace: workspace.to_owned(),
        machine_id: machine_id.map(str::to_owned),
        tool_kind,
        title,
    })
}

#[derive(Deserialize)]
struct Listed {
    presets: Vec<ApprovalPreset>,
}

#[derive(Deserialize)]
struct One {
    preset: ApprovalPreset,
}

fn request(builder: reqwest::RequestBuilder, token: Option<&str>) -> reqwest::RequestBuilder {
    match token {
        Some(token) => builder.bearer_auth(token),
        None => builder,
    }
}

/// `GET {api}/presets`, optionally for one workspace and machine (with the "any machine" ones).
pub async fn list_presets(
    api: &str,
    token: Option<&str>,
    workspace: Option<&str>,
    machine_id: Option<&str>,
) -> Result<Vec<ApprovalPreset>, HubRequestError> {
    const ROUTE: &str = "GET /v1/presets";
    let mut query = Vec::new();
    if let Some(workspace) = workspace {
        query.push(("workspace", workspace));
    }
    if let Some(machine_id) = machine_id {
        query.push(("machine_id", machine_id));
    }
    let builder = reqwest::Client::new()
        .get(format!("{}/presets", api.trim_end_matches('/')))
        .query(&query);
    let body = call(request(builder, token), ROUTE, 200).await?;
    serde_json::from_value::<Listed>(body.clone())
        .map(|listed| listed.presets)
        .map_err(|_| HubRequestError::Malformed { route: ROUTE, body })
}

/// `POST {api}/presets`. A preset that exists already comes back as it is (`200`).
pub async fn add_preset(
    api: &str,
    token: Option<&str>,
    preset: &NewPreset,
) -> Result<ApprovalPreset, HubRequestError> {
    const ROUTE: &str = "POST /v1/presets";
    let builder = reqwest::Client::new()
        .post(format!("{}/presets", api.trim_end_matches('/')))
        .json(preset);
    let body = match call(request(builder, token), ROUTE, 201).await {
        Err(HubRequestError::Refused {
            status: 200, body, ..
        }) => body,
        other => other?,
    };
    serde_json::from_value::<One>(body.clone())
        .map(|one| one.preset)
        .map_err(|_| HubRequestError::Malformed { route: ROUTE, body })
}

/// `DELETE {api}/presets/{id}`.
pub async fn delete_preset(
    api: &str,
    token: Option<&str>,
    preset_id: &str,
) -> Result<(), HubRequestError> {
    const ROUTE: &str = "DELETE /v1/presets/{id}";
    let builder =
        reqwest::Client::new().delete(format!("{}/presets/{preset_id}", api.trim_end_matches('/')));
    call(request(builder, token), ROUTE, 200).await.map(|_| ())
}
