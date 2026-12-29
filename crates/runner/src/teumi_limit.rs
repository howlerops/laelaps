//! `sm teumi-limit -- <program> [args...]` (Dec 29): starts Teumi in a cloud workspace with
//! 0.1.20's limits. Teumi 0.1.21 no longer ends a message after 2,000,000 tokens, and lets a
//! conversation grow to 400,000 tokens before it is shortened, where it was 144,000. The runner
//! keeps a message at 2,000,000 tokens, so nobody's spending limit goes up with the release, and
//! a conversation at 180,000, past which Teumi 0.1.20 can't go on with it, so a workspace moved
//! back to an older image keeps its conversations. It runs as the harness user, so it can read
//! the person's own Teumi config, and a lower value there still holds. Teumi reads its
//! `TEUMI_MAX_*` variables before its config file (teumi-cli config.rs), so the caps go that way.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

/// The most tokens one message of a cloud task may use: Teumi 0.1.20's own limit.
pub const CLOUD_MAX_TOTAL_TOKENS: u64 = 2_000_000;
/// The variable Teumi reads that limit from, ahead of its config file.
pub const MAX_TOTAL_TOKENS_ENV: &str = "TEUMI_MAX_TOTAL_TOKENS";
/// How long a conversation may grow before Teumi shortens it, in a cloud task: what 0.1.21's
/// notes give to keep a conversation that 0.1.20 can go on with.
pub const CLOUD_MAX_INPUT_TOKENS: u64 = 180_000;
/// The variable Teumi reads that limit from.
pub const MAX_INPUT_TOKENS_ENV: &str = "TEUMI_MAX_INPUT_TOKENS";

/// Each limit: its config key, its variable and the cloud's ceiling.
pub const LIMITS: [(&str, &str, u64); 2] = [
    (
        "max_total_tokens",
        MAX_TOTAL_TOKENS_ENV,
        CLOUD_MAX_TOTAL_TOKENS,
    ),
    (
        "max_input_tokens",
        MAX_INPUT_TOKENS_ENV,
        CLOUD_MAX_INPUT_TOKENS,
    ),
];

/// The total-token limit to pass ([`cap_of`] for `max_total_tokens`).
pub fn cap(config: Option<&str>, env: Option<&str>) -> u64 {
    cap_of("max_total_tokens", CLOUD_MAX_TOTAL_TOKENS, config, env)
}

/// The value to pass for `key`: `ceiling`, or a lower one that the person's config or the
/// environment already sets. A value that does not read as a positive number is left out.
pub fn cap_of(key: &str, ceiling: u64, config: Option<&str>, env: Option<&str>) -> u64 {
    let from_config = config
        .and_then(|text| text.parse::<toml::Table>().ok())
        .and_then(|table| table.get(key).and_then(toml::Value::as_integer))
        .and_then(|n| u64::try_from(n).ok());
    let from_env = env.and_then(|raw| raw.trim().parse::<u64>().ok());
    [from_config, from_env]
        .into_iter()
        .flatten()
        .filter(|n| *n > 0)
        .fold(ceiling, u64::min)
}

/// Teumi's config file for `home` (teumi-cli config.rs: `~/.config/teumi/config.toml`).
pub fn config_path(home: &Path) -> PathBuf {
    home.join(".config/teumi/config.toml")
}

/// Runs `sm teumi-limit`: sets the cap and becomes `<program>`.
pub fn run(args: &[String]) -> ! {
    let rest = match args {
        [dash, rest @ ..] if dash == "--" => rest,
        rest => rest,
    };
    let Some((program, harness_args)) = rest.split_first() else {
        eprintln!("usage: sm teumi-limit -- <program> [args...]");
        std::process::exit(2);
    };
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_default();
    let config = std::fs::read_to_string(config_path(&home)).ok();
    let mut cmd = std::process::Command::new(program);
    cmd.args(harness_args.iter().map(OsString::from));
    for (key, name, ceiling) in LIMITS {
        let env = std::env::var(name).ok();
        let limit = cap_of(key, ceiling, config.as_deref(), env.as_deref());
        cmd.env(name, limit.to_string());
    }
    exec(cmd, program)
}

#[cfg(unix)]
fn exec(mut cmd: std::process::Command, program: &str) -> ! {
    use std::os::unix::process::CommandExt;
    let error = cmd.exec();
    eprintln!("teumi-limit: cannot start {program}: {error}");
    std::process::exit(1);
}

#[cfg(not(unix))]
fn exec(mut cmd: std::process::Command, program: &str) -> ! {
    match cmd.status() {
        Ok(status) => std::process::exit(status.code().unwrap_or(1)),
        Err(error) => {
            eprintln!("teumi-limit: cannot start {program}: {error}");
            std::process::exit(1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_cloud_limit_holds_unless_the_person_set_a_lower_one() {
        assert_eq!(cap(None, None), CLOUD_MAX_TOTAL_TOKENS);
        assert_eq!(cap(Some("model = \"x\"\n"), None), CLOUD_MAX_TOTAL_TOKENS);
        assert_eq!(cap(Some("max_total_tokens = 500_000\n"), None), 500_000);
        assert_eq!(
            cap(Some("max_total_tokens = 9_000_000\n"), None),
            CLOUD_MAX_TOTAL_TOKENS
        );
        assert_eq!(cap(None, Some("300000")), 300_000);
        assert_eq!(
            cap(Some("max_total_tokens = 400000"), Some("300000")),
            300_000
        );
        // Nothing that reads wrong raises or removes the limit.
        assert_eq!(
            cap(Some("max_total_tokens = 0"), Some("lots")),
            CLOUD_MAX_TOTAL_TOKENS
        );
        assert_eq!(cap(Some("not toml ["), Some("")), CLOUD_MAX_TOTAL_TOKENS);
        assert_eq!(
            cap(Some("max_total_tokens = -5"), None),
            CLOUD_MAX_TOTAL_TOKENS
        );
    }

    #[test]
    fn a_conversation_is_kept_short_enough_for_the_release_before_unless_set_shorter() {
        let input = |config, env| cap_of("max_input_tokens", CLOUD_MAX_INPUT_TOKENS, config, env);
        assert_eq!(input(None, None), 180_000);
        assert_eq!(input(Some("max_input_tokens = 400000"), None), 180_000);
        assert_eq!(input(Some("max_input_tokens = 100000"), None), 100_000);
        assert_eq!(input(Some("max_total_tokens = 100"), None), 180_000);
    }
}
