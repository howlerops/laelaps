//! The flags of the interactive `sm`: `sm [--rc [name]] [--permission-mode <mode>]
//! [--agent <harness>]`. `--permission-mode` takes the values `sm rc` takes, and `--agent`
//! picks one of the harnesses found on this machine instead of the first.

use anyhow::{Result, anyhow, bail};

use crate::harness::HARNESSES;
use crate::server::PermissionMode;

pub const TUI_USAGE: &str = "usage: laelaps [--rc [name]] \
[--permission-mode default|acceptEdits|plan|bypassPermissions] [--agent <harness>]";

/// What the interactive session was asked for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TuiArgs {
    /// `--rc`: share the session from the start.
    pub rc: bool,
    /// `--rc <name>`: the session's name on the hub.
    pub name: Option<String>,
    pub permission_mode: PermissionMode,
    /// `--agent <harness>` (or `--harness`): one of [`HARNESSES`] by name.
    pub agent: Option<String>,
}

impl Default for TuiArgs {
    fn default() -> Self {
        Self {
            rc: false,
            name: None,
            permission_mode: PermissionMode::Default,
            agent: None,
        }
    }
}

impl TuiArgs {
    pub fn parse(args: &[String]) -> Result<Self> {
        let mut parsed = Self::default();
        let mut args = args.iter().peekable();
        while let Some(flag) = args.next() {
            let mut value = |name: &str| -> Result<&String> {
                args.next()
                    .ok_or_else(|| anyhow!("{name} needs a value\n{TUI_USAGE}"))
            };
            match flag.as_str() {
                "--rc" => {
                    parsed.rc = true;
                    // The name is optional: a following flag is not one.
                    if let Some(name) = args.next_if(|next| !next.starts_with('-')) {
                        parsed.name = Some(name.clone());
                    }
                }
                "--permission-mode" => {
                    let text = value("--permission-mode")?;
                    parsed.permission_mode = PermissionMode::parse(text).ok_or_else(|| {
                        anyhow!(
                            "--permission-mode takes default, acceptEdits, plan or \
                             bypassPermissions, not {text:?}"
                        )
                    })?;
                }
                "--agent" | "--harness" => {
                    let text = value(flag)?;
                    if !HARNESSES.iter().any(|harness| harness.name == text) {
                        bail!(
                            "{flag} takes one of {}, not {text:?}",
                            harness_names().join(", ")
                        );
                    }
                    parsed.agent = Some(text.clone());
                }
                other => bail!("unknown flag {other:?}\n{TUI_USAGE}"),
            }
        }
        Ok(parsed)
    }
}

/// The harness names, in preference order.
pub fn harness_names() -> Vec<&'static str> {
    HARNESSES.iter().map(|harness| harness.name).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> Result<TuiArgs> {
        TuiArgs::parse(&args.iter().map(|arg| (*arg).to_owned()).collect::<Vec<_>>())
    }

    #[test]
    fn no_flags_is_a_local_session_with_the_first_harness() {
        assert_eq!(parse(&[]).unwrap(), TuiArgs::default());
    }

    #[test]
    fn rc_takes_an_optional_name() {
        let named = parse(&["--rc", "desk"]).unwrap();
        assert!(named.rc);
        assert_eq!(named.name.as_deref(), Some("desk"));
        let unnamed = parse(&["--rc", "--permission-mode", "plan"]).unwrap();
        assert!(unnamed.rc);
        assert_eq!(unnamed.name, None);
        assert_eq!(unnamed.permission_mode, PermissionMode::Plan);
    }

    #[test]
    fn flags_combine_in_any_order() {
        let args = parse(&[
            "--agent",
            "claude",
            "--rc",
            "--permission-mode",
            "acceptEdits",
        ])
        .unwrap();
        assert_eq!(args.agent.as_deref(), Some("claude"));
        assert_eq!(args.permission_mode, PermissionMode::AcceptEdits);
        assert!(args.rc);
        assert_eq!(
            parse(&["--harness", "omp"]).unwrap().agent.as_deref(),
            Some("omp")
        );
    }

    #[test]
    fn bad_values_are_refused_with_the_choices() {
        let mode = parse(&["--permission-mode", "yolo"])
            .unwrap_err()
            .to_string();
        assert!(mode.contains("acceptEdits"), "{mode}");
        let agent = parse(&["--agent", "nope"]).unwrap_err().to_string();
        assert!(agent.contains("omp"), "{agent}");
        assert!(
            parse(&["--agent"])
                .unwrap_err()
                .to_string()
                .contains("needs a value")
        );
        assert!(
            parse(&["--spawn", "worktree"])
                .unwrap_err()
                .to_string()
                .contains("unknown flag")
        );
    }
}
