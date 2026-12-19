//! `sm ui`: Laelaps's own screens (plan rev 7, D3; ledger M7-009).
//!
//! The screens are one nsh app (`ui/`, TSX): sign in, the inbox of approvals across machines,
//! machines, sessions and a session's transcript with its composer. `sm ui` runs it in this
//! terminal (`nsh run <ui> --target tui`), which is what a Herdr pane shows; `--target web` and
//! the desktop targets run the same app. The hub comes from `--hub` or this machine's login, and
//! reaches the app as `SM_HUB`; with neither, the app asks for it.
//!
//! The person's UI folder (docs/ux/standard.md §11, `crate::uiconfig`) reaches the app as
//! `LAELAPS_UI_CONFIG_DIR`. `laelaps ui --safe` sets `LAELAPS_UI_SAFE=1`: the app then starts with the built-in
//! theme and layout and no mods, and offers "Reset my UI profile". `sm ui init|check|push|…` are
//! subcommands (`uiconfig::cli`), so they never reach this parser.

use std::path::{Path, PathBuf};

/// What `sm ui` was asked for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UiArgs {
    pub hub: Option<String>,
    /// nsh's `--target`: tui (the default), web, gpui, or a desktop host.
    pub target: String,
    /// `--safe`: built-in theme and layout, no mods (`LAELAPS_UI_SAFE=1` for the app).
    pub safe: bool,
}

pub const USAGE: &str = "usage: laelaps ui [--hub <url>] [--target tui|web|gpui|linux|macos|windows] [--safe] \
| laelaps ui init|check|push|pull|reset|path|migrate|login|logout (see `laelaps ui help`; `sm` is the short name)";

pub fn parse(args: &[String]) -> Result<UiArgs, String> {
    let mut hub = None;
    let mut target = "tui".to_string();
    let mut safe = false;
    let mut rest = args.iter();
    while let Some(arg) = rest.next() {
        match arg.as_str() {
            "--hub" => hub = Some(rest.next().ok_or(USAGE)?.clone()),
            "--safe" => safe = true,
            "--target" => {
                let value = rest.next().ok_or(USAGE)?;
                if !matches!(
                    value.as_str(),
                    "tui" | "web" | "gpui" | "linux" | "macos" | "windows"
                ) {
                    return Err(format!("sm ui: unknown target {value}\n{USAGE}"));
                }
                target = value.clone();
            }
            _ => return Err(USAGE.to_string()),
        }
    }
    Ok(UiArgs { hub, target, safe })
}

/// Where the app's sources are: `SM_UI_DIR`, else `share/sm/ui` beside the installed binary
/// (`<prefix>/bin/sm` → `<prefix>/share/sm/ui`), else the repository's `ui/` this binary was
/// built from. The first that holds an `App.tsx` wins.
pub fn ui_dir(from_env: Option<PathBuf>, exe: Option<&Path>, built_from: &Path) -> Option<PathBuf> {
    let installed = exe
        .and_then(Path::parent)
        .and_then(Path::parent)
        .map(|prefix| prefix.join("share/sm/ui"));
    [from_env, installed, Some(built_from.to_path_buf())]
        .into_iter()
        .flatten()
        .find(|dir| dir.join("App.tsx").is_file())
}

/// The repository's `ui/` at build time.
pub fn built_from() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../ui")
}

/// The `nsh run` arguments for `dir` and `target`.
pub fn nsh_args(dir: &Path, target: &str) -> Vec<String> {
    vec![
        "run".into(),
        dir.display().to_string(),
        "--target".into(),
        target.into(),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| x.to_string()).collect()
    }

    #[test]
    fn parses_hub_and_target() {
        assert_eq!(
            parse(&[]).unwrap(),
            UiArgs {
                hub: None,
                target: "tui".into(),
                safe: false,
            }
        );
        let parsed = parse(&s(&["--hub", "https://hub.example.com", "--target", "web"])).unwrap();
        assert_eq!(parsed.hub.as_deref(), Some("https://hub.example.com"));
        assert_eq!(parsed.target, "web");
        assert!(parse(&s(&["--target", "vt100"])).is_err());
        assert!(parse(&s(&["--hub"])).is_err());
        assert!(parse(&s(&["--safe"])).unwrap().safe);
        assert!(parse(&s(&["extra"])).is_err());
    }

    #[test]
    fn finds_the_app_in_order() {
        let root = tempfile::tempdir().unwrap();
        let env_dir = root.path().join("env");
        let prefix = root.path().join("prefix");
        let repo = root.path().join("repo");
        for dir in [&env_dir, &prefix.join("share/sm/ui"), &repo] {
            std::fs::create_dir_all(dir).unwrap();
        }
        let exe = prefix.join("bin/sm");
        // Nothing has an App.tsx yet.
        assert_eq!(ui_dir(Some(env_dir.clone()), Some(&exe), &repo), None);
        std::fs::write(repo.join("App.tsx"), "").unwrap();
        assert_eq!(
            ui_dir(Some(env_dir.clone()), Some(&exe), &repo),
            Some(repo.clone())
        );
        std::fs::write(prefix.join("share/sm/ui/App.tsx"), "").unwrap();
        assert_eq!(
            ui_dir(Some(env_dir.clone()), Some(&exe), &repo),
            Some(prefix.join("share/sm/ui"))
        );
        std::fs::write(env_dir.join("App.tsx"), "").unwrap();
        assert_eq!(
            ui_dir(Some(env_dir.clone()), Some(&exe), &repo),
            Some(env_dir)
        );
    }

    #[test]
    fn the_repository_ui_is_this_checkout_s() {
        assert!(built_from().join("App.tsx").is_file());
        assert_eq!(
            nsh_args(Path::new("/x/ui"), "tui"),
            s(&["run", "/x/ui", "--target", "tui"])
        );
    }
}
