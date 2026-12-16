//! The outbound handler's decision log, one JSON object per line, and the egress view
//! the apps show: which hosts the sandbox tried and was refused, how often, and why.
//!
//! A line: `{"ts":"2026-12-16T07:00:00Z","host":"pypi.org","decision":"deny",
//! "reason":"not-allowed"}`; `reason` is `denied` (with `rule`), `not-allowed` or
//! `bad-host`. Allowed lines carry `"decision":"allow"` and the matching `rule`.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Deserialize)]
struct Line {
    ts: String,
    host: String,
    decision: String,
    #[serde(default)]
    reason: Option<String>,
    #[serde(default)]
    rule: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DeniedHost {
    pub host: String,
    pub count: u64,
    pub first_seen: String,
    pub last_seen: String,
    /// `not-allowed`, `bad-host`, or `denied`.
    pub reason: String,
    /// The deny pattern, when one matched.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rule: Option<String>,
    /// The pattern to add to `network.allow` to let it through, when there is one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub suggest_allow: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EgressView {
    /// Most refused first, then by host.
    pub denied: Vec<DeniedHost>,
    pub allowed: u64,
    /// Lines that were not a decision record.
    pub skipped: u64,
}

pub fn parse_log(text: &str) -> EgressView {
    let mut view = EgressView::default();
    let mut by_host: BTreeMap<(String, String), DeniedHost> = BTreeMap::new();
    for raw in text.lines() {
        let raw = raw.trim();
        if raw.is_empty() {
            continue;
        }
        let Ok(line) = serde_json::from_str::<Line>(raw) else {
            view.skipped += 1;
            continue;
        };
        match line.decision.as_str() {
            "allow" => view.allowed += 1,
            "deny" => {
                let reason = line.reason.unwrap_or_else(|| "not-allowed".into());
                let host = line.host.to_ascii_lowercase();
                let suggest_allow = (reason == "not-allowed").then(|| host.clone());
                let e = by_host
                    .entry((host.clone(), reason.clone()))
                    .or_insert_with(|| DeniedHost {
                        host,
                        count: 0,
                        first_seen: line.ts.clone(),
                        last_seen: line.ts.clone(),
                        reason,
                        rule: line.rule.clone(),
                        suggest_allow,
                    });
                e.count += 1;
                // RFC 3339 times in UTC compare as text.
                if line.ts < e.first_seen {
                    e.first_seen = line.ts.clone();
                }
                if line.ts > e.last_seen {
                    e.last_seen = line.ts;
                }
            }
            _ => view.skipped += 1,
        }
    }
    view.denied = by_host.into_values().collect();
    view.denied
        .sort_by(|a, b| b.count.cmp(&a.count).then_with(|| a.host.cmp(&b.host)));
    view
}
