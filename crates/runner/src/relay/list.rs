//! The list of relayed agent URLs: `<state dir>/relays.json`, `{"urls": [...]}`, each URL in the
//! one spelling of `protocol::tunnel::relay::normalize`. A missing or unreadable file is an empty
//! list, so nothing is relayed by default.

use std::fs;
use std::path::Path;

use anyhow::{Context, Result, bail};
use protocol::tunnel::relay::{MAX_RELAYS, normalize};
use serde_json::{Value, json};

use crate::trust::Audit;

/// The list's file name, in the state dir.
pub const FILE: &str = "relays.json";

/// The listed URLs (normalized; entries that do not normalize are left out).
pub fn load(state_dir: &Path) -> Vec<String> {
    let Ok(bytes) = fs::read(state_dir.join(FILE)) else {
        return Vec::new();
    };
    let Ok(value) = serde_json::from_slice::<Value>(&bytes) else {
        return Vec::new();
    };
    let mut urls: Vec<String> = value
        .get("urls")
        .and_then(Value::as_array)
        .map(|urls| {
            urls.iter()
                .filter_map(Value::as_str)
                .filter_map(|url| normalize(url).ok())
                .collect()
        })
        .unwrap_or_default();
    urls.dedup();
    urls.truncate(MAX_RELAYS);
    urls
}

fn save(state_dir: &Path, urls: &[String]) -> Result<()> {
    fs::create_dir_all(state_dir).with_context(|| format!("create {}", state_dir.display()))?;
    let path = state_dir.join(FILE);
    let tmp = state_dir.join(format!("{FILE}.tmp"));
    fs::write(&tmp, format!("{:#}\n", json!({ "urls": urls })))
        .with_context(|| format!("write {}", tmp.display()))?;
    fs::rename(&tmp, &path).with_context(|| format!("write {}", path.display()))
}

/// Lists `raw` (normalized) and audits `relay_approved`; returns the listed URL. Listing a URL
/// twice changes nothing and audits nothing.
pub fn add(state_dir: &Path, audit: &Audit, raw: &str, by: &str) -> Result<String> {
    let url = normalize(raw).map_err(|why| anyhow::anyhow!("{raw}: {why}"))?;
    let mut urls = load(state_dir);
    if urls.contains(&url) {
        return Ok(url);
    }
    if urls.len() >= MAX_RELAYS {
        bail!("this runner relays at most {MAX_RELAYS} URLs; remove one first");
    }
    urls.push(url.clone());
    save(state_dir, &urls)?;
    audit.record("relay_approved", json!({ "url": url, "by": by }));
    Ok(url)
}

/// Takes `raw` off the list and audits `relay_removed`; `false` when it was not listed.
pub fn remove(state_dir: &Path, audit: &Audit, raw: &str, by: &str) -> Result<bool> {
    let url = normalize(raw).map_err(|why| anyhow::anyhow!("{raw}: {why}"))?;
    let mut urls = load(state_dir);
    let before = urls.len();
    urls.retain(|listed| listed != &url);
    if urls.len() == before {
        return Ok(false);
    }
    save(state_dir, &urls)?;
    audit.record("relay_removed", json!({ "url": url, "by": by }));
    Ok(true)
}
