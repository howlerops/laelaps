//! `sm ui init|check|push|pull|reset|path|login|logout` (UX-004): the person's UI as plain files
//! (docs/ux/standard.md §11, docs/ux/customizing.md).
//!
//! The folder (`~/.config/laelaps/ui`, [`folder`]; the pre-Laelaps `~/.config/sprite-machine/ui`
//! while only that one exists, until `laelaps ui migrate` moves it) holds `settings.json`, `keys.json`,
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

/// The env var the app (`sm ui`, the nsh app) reads for the folder. The app also takes the old
/// name, [`LEGACY_CONFIG_DIR_ENV`] (UX-006c).
pub const CONFIG_DIR_ENV: &str = "LAELAPS_UI_CONFIG_DIR";
pub const LEGACY_CONFIG_DIR_ENV: &str = "SM_UI_CONFIG_DIR";
/// The env var `sm ui --safe` sets for the app: built-in theme and layout, no mods. The app also
/// takes the old name, [`LEGACY_SAFE_ENV`].
pub const SAFE_ENV: &str = "LAELAPS_UI_SAFE";
pub const LEGACY_SAFE_ENV: &str = "SM_UI_SAFE";

/// The folder's name under the config directory, and the one before UX-006c.
const APP_DIR: &str = "laelaps";
const LEGACY_APP_DIR: &str = "sprite-machine";

/// The UI folder: `$XDG_CONFIG_HOME/laelaps/ui`, else `~/.config/laelaps/ui` (macOS too: the
/// standard names `~/.config`), and `%APPDATA%\laelaps\ui` on Windows. While that folder does not
/// exist and the old one (`…/sprite-machine/ui`) does, the old one ([`Folder::legacy`]): nothing
/// breaks until the person runs `laelaps ui migrate`.
pub fn folder() -> Result<PathBuf> {
    resolve().map(|f| f.path)
}

/// Where the UI folder is, and whether it is still the pre-Laelaps one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Folder {
    pub path: PathBuf,
    /// The new place (`…/laelaps/ui`), whether or not it exists.
    pub new: PathBuf,
    /// The old place (`…/sprite-machine/ui`).
    pub old: PathBuf,
    /// `path` is the old place: the new one is missing and the old one is there.
    pub legacy: bool,
}

impl Folder {
    /// The one-line hint while the old folder is in use.
    pub fn hint(&self) -> Option<String> {
        self.legacy.then(|| {
            format!(
                "note: using your UI folder at its old place, {}; `laelaps ui migrate` moves it to {}",
                self.old.display(),
                self.new.display()
            )
        })
    }
}

/// [`folder`], with both places.
pub fn resolve() -> Result<Folder> {
    let base = config_base(
        std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from),
        std::env::var_os("HOME").map(PathBuf::from),
        std::env::var_os("APPDATA").map(PathBuf::from),
        cfg!(windows),
    )?;
    Ok(pick(&base, |p| p.is_dir()))
}

/// The new place unless only the old one `exists`.
pub fn pick(base: &Path, exists: impl Fn(&Path) -> bool) -> Folder {
    let new = base.join(APP_DIR).join("ui");
    let old = base.join(LEGACY_APP_DIR).join("ui");
    let legacy = !exists(&new) && exists(&old);
    Folder {
        path: if legacy { old.clone() } else { new.clone() },
        new,
        old,
        legacy,
    }
}

/// What `laelaps ui migrate` did.
#[derive(Debug, PartialEq, Eq)]
pub enum Migrated {
    /// The old folder was moved to the new place; a README points from the old place to it.
    Moved,
    /// There is no old folder.
    NothingToMove,
}

/// `laelaps ui migrate`: moves the old folder (`…/sprite-machine/ui`, git history and all: it is a
/// plain rename) to the new place (`…/laelaps/ui`), and leaves `…/sprite-machine/README.md`
/// saying where it went. Refuses when both exist (nothing is merged or overwritten).
pub fn migrate(folder: &Folder) -> Result<Migrated> {
    if !folder.old.is_dir() {
        return Ok(Migrated::NothingToMove);
    }
    if folder.new.exists() {
        anyhow::bail!(
            "both {} and {} exist; nothing was moved. Keep the one you use and remove the other.",
            folder.old.display(),
            folder.new.display()
        );
    }
    if let Some(parent) = folder.new.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| anyhow!("creating {}: {e}", parent.display()))?;
    }
    std::fs::rename(&folder.old, &folder.new).map_err(|e| {
        anyhow!(
            "moving {} to {}: {e}",
            folder.old.display(),
            folder.new.display()
        )
    })?;
    if let Some(parent) = folder.old.parent() {
        let note = format!(
            "# Moved\n\nYour Laelaps UI folder moved to {} (`laelaps ui migrate`).\n\
             `laelaps ui path` prints it. This folder can be deleted.\n",
            folder.new.display()
        );
        // The move is done; a missing note is not worth failing over.
        let _ = std::fs::write(parent.join("README.md"), note);
    }
    Ok(Migrated::Moved)
}

/// The config directory the UI folder lives in.
fn config_base(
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
    Ok(base)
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
        let at = |base: PathBuf| pick(&base, |_| false).path;
        assert_eq!(
            at(config_base(p("/x"), p("/h"), None, false).unwrap()),
            PathBuf::from("/x/laelaps/ui")
        );
        assert_eq!(
            at(config_base(p(""), p("/h"), None, false).unwrap()),
            PathBuf::from("/h/.config/laelaps/ui")
        );
        assert_eq!(
            at(config_base(None, p("/h"), p("/a"), true).unwrap()),
            PathBuf::from("/a/laelaps/ui")
        );
        assert!(config_base(None, None, None, false).is_err());
    }

    #[test]
    fn the_old_folder_is_used_only_while_the_new_one_is_missing() {
        let base = Path::new("/h/.config");
        let new = base.join("laelaps/ui");
        let old = base.join("sprite-machine/ui");
        // Neither: the new place (`init` writes it there).
        let f = pick(base, |_| false);
        assert_eq!(
            (f.path.clone(), f.legacy, f.hint()),
            (new.clone(), false, None)
        );
        // Only the old one: it is used, with a hint naming both.
        let f = pick(base, |p| p == old);
        assert_eq!((f.path.clone(), f.legacy), (old.clone(), true));
        let hint = f.hint().unwrap();
        assert!(hint.contains("laelaps ui migrate") && hint.contains("sprite-machine"));
        // The new one (with or without the old): the new one.
        assert_eq!(pick(base, |p| p == new).path, new);
        assert_eq!(pick(base, |_| true).path, new);
    }

    #[test]
    fn migrate_moves_the_folder_with_its_history_and_leaves_a_pointer() {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path();
        let old = base.join("sprite-machine/ui");
        std::fs::create_dir_all(old.join(".git")).unwrap();
        std::fs::write(old.join("settings.json"), "{\"density\": \"roomy\"}").unwrap();
        std::fs::write(old.join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();

        let before = pick(base, |p| p.is_dir());
        assert!(before.legacy);
        assert_eq!(migrate(&before).unwrap(), Migrated::Moved);

        let after = pick(base, |p| p.is_dir());
        assert!(!after.legacy);
        let new = base.join("laelaps/ui");
        assert_eq!(after.path, new);
        assert_eq!(
            std::fs::read_to_string(new.join("settings.json")).unwrap(),
            "{\"density\": \"roomy\"}"
        );
        assert!(new.join(".git/HEAD").is_file(), "the history moved too");
        assert!(!old.exists());
        let note = std::fs::read_to_string(base.join("sprite-machine/README.md")).unwrap();
        assert!(note.contains(&new.display().to_string()), "{note}");

        // Again: nothing left to move.
        assert_eq!(migrate(&after).unwrap(), Migrated::NothingToMove);
        // Both present: refused, nothing touched.
        std::fs::create_dir_all(&old).unwrap();
        let both = pick(base, |p| p.is_dir());
        assert!(migrate(&both).unwrap_err().to_string().contains("both"));
        assert!(old.is_dir() && new.join("settings.json").is_file());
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
