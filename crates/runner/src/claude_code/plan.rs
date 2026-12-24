//! oh-my-pi and Teumi on the owner's Claude plan (M4-009e).
//!
//! Claude Code's setup token (`claude setup-token`, a one-year OAuth token, `sk-ant-oat…`) is
//! what `login_from` copies. omp takes that token as `ANTHROPIC_OAUTH_TOKEN` and uses its Claude
//! Code subscription path for a token shaped `sk-ant-oat`. Teumi uses a subscription only from
//! `~/.teumi/auth/anthropic.json`, sent as `Authorization: Bearer`, and does not refresh a grant
//! that has no refresh token and no expiry. So `sm claude-plan`, started as the `harness` user,
//! reads the token file and execs the harness: omp with the token in its environment, Teumi with
//! that file written first. With no token file the harness starts unchanged, on ChatGPT.
//!
//! The token is never printed or logged. An API key at the edge (`SM_EDGE_KEYS=anthropic`) does
//! not use this path: the hub keeps the plan and a key apart.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use super::{CONFIG_DIR, TOKEN_FILE};
use crate::harness::OMP_ANTHROPIC_MODEL;

/// The setup token file, under Claude Code's own config dir (not the driven dir).
pub fn token_path() -> PathBuf {
    Path::new(CONFIG_DIR).join(TOKEN_FILE)
}

/// Teumi's Claude-subscription sign-in, under `home`.
pub fn teumi_auth_path(home: &Path) -> PathBuf {
    home.join(".teumi/auth/anthropic.json")
}

/// What `claude-plan` does before it execs, for tests: extra arguments and environment.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Plan {
    pub args: Vec<OsString>,
    pub env: Vec<(&'static str, String)>,
    pub teumi_token: Option<String>,
}

/// The plan for `program` and `args` given the token, if the file held one.
pub fn plan_for(program: &str, args: &[OsString], token: Option<&str>) -> Plan {
    let Some(token) = token else {
        return Plan {
            args: args.to_vec(),
            ..Plan::default()
        };
    };
    let name = Path::new(program)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(program);
    let mut out = Plan {
        args: args.to_vec(),
        ..Plan::default()
    };
    match name {
        "omp" => {
            out.env.push(("ANTHROPIC_OAUTH_TOKEN", token.to_owned()));
            if !args.iter().any(|a| a == "--model") {
                out.args.push("--model".into());
                out.args.push(OMP_ANTHROPIC_MODEL.into());
            }
        }
        "teumi" => {
            out.env
                .push(("TEUMI_DEFAULT_PROVIDER", "anthropic".to_owned()));
            out.teumi_token = Some(token.to_owned());
        }
        _ => {}
    }
    out
}

/// The `x.y.z` in `claude --version`, if the binary printed one.
pub fn claude_version(text: &str) -> Option<String> {
    text.split(|c: char| !c.is_ascii_digit() && c != '.')
        .find(|part| {
            let mut bits = part.split('.');
            (0..3).all(|_| {
                bits.next()
                    .is_some_and(|b| !b.is_empty() && b.bytes().all(|c| c.is_ascii_digit()))
            }) && bits.next().is_none()
        })
        .map(str::to_owned)
}

/// Header version env for the harness, matching the Claude Code binary in the image.
pub fn version_env(program: &str, version: &str) -> Option<(&'static str, String)> {
    let name = Path::new(program)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(program);
    match name {
        "omp" => Some(("PI_AI_CLAUDE_CODE_VERSION", version.to_owned())),
        "teumi" => Some(("TEUMI_CLAUDE_CODE_VERSION", version.to_owned())),
        _ => None,
    }
}

/// Writes Teumi's subscription file: the access token only, so Teumi does not try to refresh it.
pub fn write_teumi(path: &Path, token: &str) -> std::io::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
    let dir = path
        .parent()
        .ok_or_else(|| std::io::Error::other("teumi auth path has no directory"))?;
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)?;
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
    let tmp = dir.join(".anthropic.json.tmp");
    let _ = std::fs::remove_file(&tmp);
    let body = format!("{{\"access_token\":{}}}\n", json_string(token));
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&tmp)?;
    file.write_all(body.as_bytes())?;
    file.sync_all()?;
    std::fs::rename(&tmp, path)?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))
}

fn json_string(value: &str) -> String {
    let mut out = String::from("\"");
    for c in value.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            c if c.is_control() => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn installed_claude_version() -> Option<String> {
    let out = std::process::Command::new("claude")
        .arg("--version")
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    claude_version(&text).or_else(|| claude_version(&String::from_utf8_lossy(&out.stderr)))
}

/// `sm claude-plan -- <program> [args...]`: exec the harness, on the setup token when there is one.
pub fn run(args: &[String]) -> ! {
    let rest = match args {
        [dash, rest @ ..] if dash == "--" => rest,
        rest => rest,
    };
    let Some((program, harness_args)) = rest.split_first() else {
        eprintln!("usage: sm claude-plan -- <program> [args...]");
        std::process::exit(2);
    };
    let token = super::token::read(&token_path());
    let owned: Vec<OsString> = harness_args.iter().map(OsString::from).collect();
    let plan = plan_for(program, &owned, token.as_deref());
    if let Some(token) = plan.teumi_token.as_deref() {
        let home = std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_default();
        if let Err(error) = write_teumi(&teumi_auth_path(&home), token) {
            eprintln!("claude-plan: cannot write Teumi's Claude sign-in: {error}");
            std::process::exit(1);
        }
    }
    let mut cmd = std::process::Command::new(program);
    cmd.args(&plan.args);
    for name in [
        "ANTHROPIC_API_KEY",
        "ANTHROPIC_AUTH_TOKEN",
        "CLAUDE_CODE_OAUTH_TOKEN",
    ] {
        if plan.env.iter().any(|(k, _)| *k == "ANTHROPIC_OAUTH_TOKEN") || plan.teumi_token.is_some()
        {
            cmd.env_remove(name);
        }
    }
    for (name, value) in &plan.env {
        cmd.env(name, value);
    }
    if token.is_some()
        && let Some(version) = installed_claude_version()
        && let Some((name, value)) = version_env(program, &version)
    {
        cmd.env(name, value);
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        let error = cmd.exec();
        eprintln!("claude-plan: cannot start {program}: {error}");
        std::process::exit(127);
    }
    #[cfg(not(unix))]
    {
        let _ = cmd;
        eprintln!("claude-plan: unix only");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn without_a_token_the_harness_is_unchanged() {
        let args = [OsString::from("acp")];
        let plan = plan_for("/usr/local/bin/omp", &args, None);
        assert_eq!(plan.args, args);
        assert!(plan.env.is_empty());
        assert!(plan.teumi_token.is_none());
    }

    #[test]
    fn omp_gets_the_oauth_token_and_a_claude_model() {
        let plan = plan_for(
            "/usr/local/bin/omp",
            &[OsString::from("acp")],
            Some("sk-ant-oat01-abcdefghijklmnopqrstuvwxyz"),
        );
        assert_eq!(
            plan.env,
            [(
                "ANTHROPIC_OAUTH_TOKEN",
                "sk-ant-oat01-abcdefghijklmnopqrstuvwxyz".into()
            )]
        );
        assert_eq!(
            plan.args,
            [
                OsString::from("acp"),
                OsString::from("--model"),
                OsString::from(OMP_ANTHROPIC_MODEL)
            ]
        );
    }

    #[test]
    fn teumi_gets_its_anthropic_provider_and_the_token_file() {
        let dir = std::env::temp_dir().join(format!("claude-plan-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = teumi_auth_path(&dir);
        write_teumi(&path, "sk-ant-oat01-abcdefghijklmnopqrstuvwxyz").unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("sk-ant-oat01-abcdefghijklmnopqrstuvwxyz"));
        assert!(!text.contains("refresh_token"));
        let plan = plan_for(
            "teumi",
            &[OsString::from("acp")],
            Some("sk-ant-oat01-abcdefghijklmnopqrstuvwxyz"),
        );
        assert_eq!(plan.env, [("TEUMI_DEFAULT_PROVIDER", "anthropic".into())]);
        assert!(plan.teumi_token.is_some());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn subscription_headers_name_the_installed_claude_code() {
        assert_eq!(
            claude_version("2.1.353 (Claude Code)").as_deref(),
            Some("2.1.353")
        );
        assert_eq!(
            version_env("/usr/local/bin/omp", "2.1.353"),
            Some(("PI_AI_CLAUDE_CODE_VERSION", "2.1.353".into()))
        );
        assert_eq!(
            version_env("teumi", "2.1.353"),
            Some(("TEUMI_CLAUDE_CODE_VERSION", "2.1.353".into()))
        );
    }
}
