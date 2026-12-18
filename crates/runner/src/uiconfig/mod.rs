//! `sm ui init|check|push|pull|reset|path|login|logout` (UX-004): the person's UI as plain files
//! (docs/ux/standard.md §11, docs/ux/customizing.md).
//!
//! The folder (`~/.config/sprite-machine/ui`, [`folder`]) holds `settings.json`, `keys.json`,
//! `themes/<name>.json`, `layouts/<name>.json`, `commands/<name>.json`, `mods/` (local only, not
//! synced) and an `AGENTS.md` for the person's coding agent. `schema/` and `defaults/` are
//! reference copies `sm` writes (the schemas and built-in values of `ui/schema/`).
//!
//! - [`files`]: the folder ↔ the profile document of client-api.md §5.17 (`assemble`,
//!   `disassemble`), `init` and `reset`.
//! - [`check`]: the hub's own check (`hub::uiprofile::validate`, shared, not copied), with each
//!   problem pointed back at a file: `layouts/main.json: /home/groups: …`.
//! - [`remote`]: `GET`/`PUT`/`DELETE /v1/ui/profile` and `POST /v1/ui/profile/check` behind a
//!   trait (tests fake it), and push / pull with `If-Match`.
//! - [`session`]: the user session these routes need. `sm login` stores a *machine* credential
//!   (`smm_`), which the hub refuses on user routes, so `sm ui login` signs the person in by email
//!   (client-api.md §5.7) and keeps that `smt_` session in the keychain or a `0600` file, never in
//!   the UI folder.
//! - [`agents`]: `AGENTS.md`, rendered from `assets/ui-AGENTS.md` and the schemas and defaults.
//! - [`git`]: the folder's history (`sm ui init` makes it a repository; push and pull commit).
//! - [`cli`]: the arguments and the commands.

pub mod agents;
pub mod check;
pub mod cli;
pub mod files;
pub mod git;
pub mod remote;
pub mod session;

use std::path::{Path, PathBuf};

use anyhow::{Result, anyhow};

/// Where the schemas are served by the public hub (each schema's `$id`).
pub const PUBLIC_SCHEMA_BASE: &str = "https://hub.howlerops.com/v1/ui/schema/";

/// The JSON Schemas of `ui/schema/`, as shipped with `sm` (file name, text).
pub const SCHEMAS: &[(&str, &str)] = &[
    (
        "profile.json",
        include_str!("../../../../ui/schema/profile.json"),
    ),
    (
        "settings.json",
        include_str!("../../../../ui/schema/settings.json"),
    ),
    ("keys.json", include_str!("../../../../ui/schema/keys.json")),
    (
        "theme.json",
        include_str!("../../../../ui/schema/theme.json"),
    ),
    (
        "layout.json",
        include_str!("../../../../ui/schema/layout.json"),
    ),
    (
        "commands.json",
        include_str!("../../../../ui/schema/commands.json"),
    ),
];

/// The built-in values (`ui/schema/defaults/`): the one source of truth for what `sm ui init`
/// writes, what `sm ui reset` restores and the defaults `AGENTS.md` lists.
pub mod defaults {
    pub const SETTINGS: &str = include_str!("../../../../ui/schema/defaults/settings.json");
    pub const KEYS: &str = include_str!("../../../../ui/schema/defaults/keys.json");
    pub const LAYOUT: &str = include_str!("../../../../ui/schema/defaults/layout.json");
    pub const THEME: &str = include_str!("../../../../ui/schema/defaults/theme.json");
}

/// One embedded schema, parsed.
pub fn schema(name: &str) -> serde_json::Value {
    SCHEMAS
        .iter()
        .find(|(file, _)| *file == name)
        .and_then(|(_, text)| serde_json::from_str(text).ok())
        .unwrap_or(serde_json::Value::Null)
}

/// An embedded default, parsed.
pub fn default_value(text: &str) -> serde_json::Value {
    serde_json::from_str(text).unwrap_or(serde_json::Value::Null)
}

/// The env var the TUI (`sm ui`, the nsh app) reads for the folder.
pub const CONFIG_DIR_ENV: &str = "SM_UI_CONFIG_DIR";
/// The env var `sm ui --safe` sets for the app: built-in theme and layout, no mods.
pub const SAFE_ENV: &str = "SM_UI_SAFE";

/// The UI folder: `$XDG_CONFIG_HOME/sprite-machine/ui`, else `~/.config/sprite-machine/ui`
/// (macOS too: the standard names `~/.config`), and `%APPDATA%\sprite-machine\ui` on Windows.
pub fn folder() -> Result<PathBuf> {
    folder_from(
        std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from),
        std::env::var_os("HOME").map(PathBuf::from),
        std::env::var_os("APPDATA").map(PathBuf::from),
        cfg!(windows),
    )
}

/// [`folder`] over its inputs.
pub fn folder_from(
    xdg: Option<PathBuf>,
    home: Option<PathBuf>,
    appdata: Option<PathBuf>,
    windows: bool,
) -> Result<PathBuf> {
    let nonempty = |p: Option<PathBuf>| p.filter(|p| !p.as_os_str().is_empty());
    let base = match nonempty(xdg) {
        Some(xdg) => xdg,
        None if windows => nonempty(appdata)
            .or_else(|| nonempty(home.clone()).map(|h| h.join("AppData").join("Roaming")))
            .ok_or_else(|| anyhow!("no %APPDATA%: pass --dir <folder>"))?,
        None => nonempty(home)
            .map(|h| h.join(".config"))
            .ok_or_else(|| anyhow!("no home directory: pass --dir <folder>"))?,
    };
    Ok(base.join("sprite-machine").join("ui"))
}

/// `path` relative to `dir`, with `/` separators (how files are named in messages and AGENTS.md).
pub fn rel(dir: &Path, path: &Path) -> String {
    path.strip_prefix(dir)
        .unwrap_or(path)
        .components()
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect::<Vec<_>>()
        .join("/")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_folder_follows_xdg_then_home_then_appdata() {
        let p = |s: &str| Some(PathBuf::from(s));
        assert_eq!(
            folder_from(p("/x"), p("/h"), None, false).unwrap(),
            PathBuf::from("/x/sprite-machine/ui")
        );
        assert_eq!(
            folder_from(p(""), p("/h"), None, false).unwrap(),
            PathBuf::from("/h/.config/sprite-machine/ui")
        );
        assert_eq!(
            folder_from(None, p("/h"), p("/a"), true).unwrap(),
            PathBuf::from("/a/sprite-machine/ui")
        );
        assert!(folder_from(None, None, None, false).is_err());
    }

    #[test]
    fn every_schema_and_default_is_embedded_and_parses() {
        for (name, _) in SCHEMAS {
            assert!(schema(name).is_object(), "{name}");
        }
        for text in [
            defaults::SETTINGS,
            defaults::KEYS,
            defaults::LAYOUT,
            defaults::THEME,
        ] {
            assert!(default_value(text).is_object());
        }
    }
}
