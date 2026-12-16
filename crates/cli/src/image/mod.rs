//! `cli image release [--check] <manifest.json>` (M4-001): registers a workspace image version
//! that CI built and pushed (images/workspace, .github/workflows/workspace-image.yml).
//!
//! The manifest is what the workflow writes after the push:
//!
//! ```json
//! { "tag": "2026.12.16-57732f0", "digest": "sha256:<64 hex>", "sbom": "sbom.spdx.json" }
//! ```
//!
//! `sbom` is a path relative to the manifest. The SBOM goes to R2 at `sboms/<tag>.spdx.json`
//! in the bucket `SM_SBOM_BUCKET` (default `sm-workspace-backups`), and the version is
//! registered with `POST /v1/images {tag, digest, sbom_r2_key}` on the hub.
//!
//! - `--check` validates the manifest and the SBOM (an SPDX JSON document) with no network and
//!   prints the calls it would make.
//! - Without it (CI): uploads the SBOM with the Wrangler of `workers/workspace`
//!   (`wrangler r2 object put --remote`), then registers the version at `HUB_URL` with the
//!   admin token in `SM_HUB_TOKEN`. The token is never printed. A `200` (already registered
//!   with the same digest) counts as done; a `409` (the tag has another digest) fails.

use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};

const USAGE: &str = "usage: cli image release [--check] <manifest.json>";
const DEFAULT_BUCKET: &str = "sm-workspace-backups";

/// A validated release manifest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Release {
    pub tag: String,
    pub digest: String,
    pub sbom: PathBuf,
}

impl Release {
    /// The R2 key the SBOM is stored at (what the hub records as `sbom_r2_key`).
    pub fn sbom_r2_key(&self) -> String {
        format!("sboms/{}.spdx.json", self.tag)
    }

    /// The `POST /v1/images` body.
    pub fn register_body(&self) -> Value {
        json!({ "tag": self.tag, "digest": self.digest, "sbom_r2_key": self.sbom_r2_key() })
    }
}

/// Entry point for `cli image <subcommand>`.
pub async fn run(args: &[&str]) -> Result<()> {
    match args {
        ["release", "--check", manifest] => {
            let release = load(Path::new(manifest))?;
            for line in plan(&release, &bucket()) {
                println!("{line}");
            }
            Ok(())
        }
        ["release", manifest] => {
            let release = load(Path::new(manifest))?;
            publish(&release, &bucket()).await
        }
        _ => bail!("{USAGE}"),
    }
}

fn bucket() -> String {
    std::env::var("SM_SBOM_BUCKET")
        .ok()
        .filter(|b| !b.is_empty())
        .unwrap_or_else(|| DEFAULT_BUCKET.to_owned())
}

/// Same rule as the hub (`images::valid_tag`).
pub fn valid_tag(tag: &str) -> bool {
    !tag.is_empty()
        && tag.len() <= 128
        && !tag.starts_with(['.', '-'])
        && tag
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

/// Same rule as the hub (`images::valid_digest`).
pub fn valid_digest(digest: &str) -> bool {
    digest.strip_prefix("sha256:").is_some_and(|hex| {
        hex.len() == 64 && hex.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    })
}

/// Reads and validates a manifest and the SBOM it names.
pub fn load(manifest: &Path) -> Result<Release> {
    let text = std::fs::read_to_string(manifest)
        .with_context(|| format!("read {}", manifest.display()))?;
    let value: Value = serde_json::from_str(&text)
        .with_context(|| format!("{} is not JSON", manifest.display()))?;
    let object = value
        .as_object()
        .with_context(|| format!("{} must be a JSON object", manifest.display()))?;
    for key in object.keys() {
        ensure!(
            ["tag", "digest", "sbom"].contains(&key.as_str()),
            "unknown manifest field {key:?}"
        );
    }
    let field = |name: &str| -> Result<String> {
        object
            .get(name)
            .and_then(Value::as_str)
            .map(str::to_owned)
            .with_context(|| format!("manifest field {name:?} is missing or not a string"))
    };
    let tag = field("tag")?;
    ensure!(
        valid_tag(&tag),
        "tag {tag:?} must be 1 to 128 characters of A-Z a-z 0-9 . _ - (not starting with . or -)"
    );
    let digest = field("digest")?;
    ensure!(
        valid_digest(&digest),
        "digest {digest:?} must be sha256: and 64 lowercase hex digits"
    );
    let sbom_field = field("sbom")?;
    let relative = Path::new(&sbom_field);
    ensure!(
        relative.is_relative()
            && relative
                .components()
                .all(|c| matches!(c, std::path::Component::Normal(_))),
        "sbom {sbom_field:?} must be a path relative to the manifest, without .."
    );
    let sbom = manifest
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join(relative);
    check_sbom(&sbom)?;
    Ok(Release { tag, digest, sbom })
}

/// An SPDX JSON document: an object with `spdxVersion` starting `SPDX-`, a `name` and `packages`.
fn check_sbom(path: &Path) -> Result<()> {
    let text = std::fs::read_to_string(path)
        .with_context(|| format!("read the SBOM {}", path.display()))?;
    let value: Value = serde_json::from_str(&text)
        .with_context(|| format!("the SBOM {} is not JSON", path.display()))?;
    ensure!(
        value["spdxVersion"]
            .as_str()
            .is_some_and(|v| v.starts_with("SPDX-")),
        "the SBOM {} has no SPDX spdxVersion",
        path.display()
    );
    ensure!(
        value["name"].is_string() && value["packages"].is_array(),
        "the SBOM {} needs a name and a packages list",
        path.display()
    );
    Ok(())
}

/// The calls a release makes, one line each (no secrets: the token is named, not shown).
pub fn plan(release: &Release, bucket: &str) -> Vec<String> {
    vec![
        format!(
            "r2 put {bucket}/{} <- {}",
            release.sbom_r2_key(),
            release.sbom.display()
        ),
        format!(
            "POST $HUB_URL/v1/images (Authorization: Bearer $SM_HUB_TOKEN) {}",
            release.register_body()
        ),
        "ok: 201 registered, 200 already registered with this digest; 409 means the tag has another digest".to_owned(),
    ]
}

async fn publish(release: &Release, bucket: &str) -> Result<()> {
    let hub = std::env::var("HUB_URL").context("HUB_URL is not set")?;
    let token = std::env::var("SM_HUB_TOKEN").context("SM_HUB_TOKEN is not set")?;
    ensure!(!token.is_empty(), "SM_HUB_TOKEN is empty");
    let sbom = release
        .sbom
        .canonicalize()
        .with_context(|| format!("find {}", release.sbom.display()))?;
    let object = format!("{bucket}/{}", release.sbom_r2_key());
    eprintln!("uploading the SBOM to r2 {object}");
    let status = Command::new("npx")
        .args([
            "--no-install",
            "wrangler",
            "r2",
            "object",
            "put",
            &object,
            "--remote",
        ])
        .arg("--file")
        .arg(&sbom)
        .args(["--content-type", "application/spdx+json"])
        .current_dir("workers/workspace")
        .status()
        .context("run wrangler (from workers/workspace, after npm ci)")?;
    ensure!(status.success(), "wrangler r2 object put failed: {status}");

    let url = format!("{}/v1/images", hub.trim_end_matches('/'));
    eprintln!("registering {} at {url}", release.tag);
    let reply = reqwest::Client::new()
        .post(&url)
        .bearer_auth(&token)
        .json(&release.register_body())
        .send()
        .await
        .context("POST /v1/images")?;
    let status = reply.status().as_u16();
    let body = reply.text().await.unwrap_or_default();
    match status {
        201 => println!("registered {}", release.tag),
        200 => println!("{} was already registered with this digest", release.tag),
        _ => bail!("POST /v1/images: HTTP {status}: {body}"),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/image-release.json")
    }

    #[test]
    fn the_fixture_manifest_checks_and_plans_two_calls() {
        let release = load(&fixture()).expect("valid");
        assert_eq!(
            release.sbom_r2_key(),
            format!("sboms/{}.spdx.json", release.tag)
        );
        let plan = plan(&release, "bucket");
        assert!(plan[0].starts_with("r2 put bucket/sboms/"), "{plan:?}");
        assert!(plan[1].contains("POST $HUB_URL/v1/images"), "{plan:?}");
        assert!(plan[1].contains(&release.digest), "{plan:?}");
    }

    #[test]
    fn bad_manifests_are_refused() {
        let dir = std::env::temp_dir().join(format!("sm-image-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("dir");
        let sbom = r#"{"spdxVersion":"SPDX-2.3","name":"x","packages":[]}"#;
        std::fs::write(dir.join("sbom.json"), sbom).expect("sbom");
        std::fs::write(dir.join("not-spdx.json"), "{}").expect("bad sbom");
        let digest = format!("sha256:{}", "a".repeat(64));
        let cases = [
            json!({ "tag": "v1", "digest": "sha256:abc", "sbom": "sbom.json" }),
            json!({ "tag": "-v1", "digest": digest, "sbom": "sbom.json" }),
            json!({ "tag": "v1", "digest": digest, "sbom": "../sbom.json" }),
            json!({ "tag": "v1", "digest": digest, "sbom": "/etc/passwd" }),
            json!({ "tag": "v1", "digest": digest, "sbom": "not-spdx.json" }),
            json!({ "tag": "v1", "digest": digest, "sbom": "missing.json" }),
            json!({ "tag": "v1", "digest": digest, "sbom": "sbom.json", "more": 1 }),
        ];
        for case in cases {
            let path = dir.join("manifest.json");
            std::fs::write(&path, case.to_string()).expect("write");
            assert!(load(&path).is_err(), "{case}");
        }
        let path = dir.join("manifest.json");
        std::fs::write(
            &path,
            json!({ "tag": "v1", "digest": digest, "sbom": "sbom.json" }).to_string(),
        )
        .expect("write");
        assert!(load(&path).is_ok());
        std::fs::remove_dir_all(&dir).ok();
    }
}
