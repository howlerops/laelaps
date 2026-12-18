//! The UI folder and the profile document (client-api.md §5.17) are the same data:
//!
//! | file                    | profile                                  |
//! | ----------------------- | ---------------------------------------- |
//! | `settings.json`         | `settings`                               |
//! | `keys.json`             | `keys`                                   |
//! | `themes/<name>.json`    | `themes.<name>`                          |
//! | `layouts/<name>.json`   | `layouts.<name>`                         |
//! | `commands/<name>.json`  | `commands` (every file's `commands`, in file-name order) |
//!
//! [`assemble`] reads the folder into a profile (what `sm ui push` uploads); [`disassemble`] writes
//! a profile back out (what `sm ui pull` does). Each file's `"$schema"` (a pointer to the local
//! schema copy, for editors) is dropped on the way up and added on the way down. Anything else in
//! the folder (`AGENTS.md`, `schema/`, `defaults/`, `mods/`, README files, dot files) is not part
//! of the profile. `"default"` is the built-in theme's reserved name: it is not a file in
//! `themes/`; its values are in `defaults/theme.json` for reference.

use std::collections::BTreeMap;
use std::fmt;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, anyhow, bail};
use serde_json::{Map, Value, json};

use super::{SCHEMAS, agents, default_value, defaults, rel};

/// The state file (`etag`, `version`, `hub` of the last pull or push), not synced, gitignored.
pub const STATE_FILE: &str = ".sm-ui-state.json";
/// Where `--force` and `reset` keep what they replace.
pub const BACKUP_DIR: &str = ".sm-ui-backup";
/// Commands pulled from the hub that no local file holds yet go here.
pub const PULLED_COMMANDS: &str = "commands/main.json";

const GITIGNORE: &str = ".sm-ui-state.json\n.sm-ui-backup/\n";

/// Something wrong with one file: the file (relative to the folder, or `profile` for the
/// document as a whole), a JSON Pointer inside it (`""` is the whole file) and what to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileProblem {
    pub file: String,
    pub pointer: String,
    pub message: String,
}

impl fmt::Display for FileProblem {
    /// `file: /json/pointer: message` (`(whole file)` for the empty pointer).
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let pointer = if self.pointer.is_empty() {
            "(whole file)"
        } else {
            &self.pointer
        };
        write!(f, "{}: {pointer}: {}", self.file, self.message)
    }
}

/// The folder as a profile, with what is needed to point the hub's problems back at files.
#[derive(Debug, Clone)]
pub struct Bundle {
    pub profile: Value,
    /// Each `commands/*.json` file, in order, with its number of commands.
    pub command_files: Vec<(String, usize)>,
    /// Files that could not be read into the profile at all (not JSON, wrong shape).
    pub problems: Vec<FileProblem>,
}

fn json_files(dir: &Path) -> Result<Vec<PathBuf>> {
    let mut files = Vec::new();
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(files),
        Err(error) => return Err(error).with_context(|| format!("reading {}", dir.display())),
    };
    for entry in entries {
        let path = entry?.path();
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned());
        let Some(name) = name else { continue };
        if path.is_file() && name.ends_with(".json") && !name.starts_with('.') {
            files.push(path);
        }
    }
    files.sort();
    Ok(files)
}

fn stem(path: &Path) -> String {
    path.file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// Reads one JSON file; a parse error becomes a [`FileProblem`].
fn read_json(dir: &Path, path: &Path, problems: &mut Vec<FileProblem>) -> Option<Value> {
    let file = rel(dir, path);
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) => {
            problems.push(FileProblem {
                file,
                pointer: String::new(),
                message: format!("cannot be read: {error}"),
            });
            return None;
        }
    };
    match serde_json::from_str::<Value>(&text) {
        Ok(value) => Some(without_schema(value)),
        Err(error) => {
            problems.push(FileProblem {
                file,
                pointer: String::new(),
                message: format!(
                    "is not JSON (line {}, column {}): {error}",
                    error.line(),
                    error.column()
                ),
            });
            None
        }
    }
}

fn without_schema(mut value: Value) -> Value {
    if let Some(object) = value.as_object_mut() {
        object.remove("$schema");
    }
    value
}

/// The folder as the profile `sm ui push` uploads.
pub fn assemble(dir: &Path) -> Result<Bundle> {
    let mut problems = Vec::new();
    let mut profile = Map::new();
    profile.insert("version".into(), json!(1));
    for (key, file) in [("settings", "settings.json"), ("keys", "keys.json")] {
        let path = dir.join(file);
        if path.is_file()
            && let Some(value) = read_json(dir, &path, &mut problems)
        {
            profile.insert(key.into(), value);
        }
    }
    for (key, sub) in [("themes", "themes"), ("layouts", "layouts")] {
        let sub = dir.join(sub);
        if !sub.is_dir() {
            continue;
        }
        let mut map = Map::new();
        for path in json_files(&sub)? {
            if let Some(value) = read_json(dir, &path, &mut problems) {
                map.insert(stem(&path), value);
            }
        }
        profile.insert(key.into(), Value::Object(map));
    }
    let mut command_files = Vec::new();
    let commands_dir = dir.join("commands");
    if commands_dir.is_dir() {
        let mut commands = Vec::new();
        for path in json_files(&commands_dir)? {
            let file = rel(dir, &path);
            let Some(value) = read_json(dir, &path, &mut problems) else {
                continue;
            };
            let shape = value.as_object().and_then(|object| {
                let list = object.get("commands")?.as_array()?;
                object
                    .keys()
                    .all(|k| k == "commands")
                    .then_some(list.clone())
            });
            match shape {
                Some(list) => {
                    command_files.push((file, list.len()));
                    commands.extend(list);
                }
                None => problems.push(FileProblem {
                    file,
                    pointer: String::new(),
                    message: "must be an object with one key, \"commands\": a list of \
                              {\"id\", \"title\", \"run\"} (schema/commands.json)"
                        .into(),
                }),
            }
        }
        profile.insert("commands".into(), Value::Array(commands));
    }
    Ok(Bundle {
        profile: Value::Object(profile),
        command_files,
        problems,
    })
}

fn unescape(segment: &str) -> String {
    segment.replace("~1", "/").replace("~0", "~")
}

/// Where a JSON Pointer into the profile lands in the folder: the file and the pointer inside it.
pub fn locate(bundle: &Bundle, pointer: &str) -> (String, String) {
    let mut parts = pointer.split('/').skip(1);
    let first = parts.next().map(unescape);
    let rest_from = |n: usize| -> String {
        pointer
            .split('/')
            .skip(1 + n)
            .fold(String::new(), |acc, p| acc + "/" + p)
    };
    match first.as_deref() {
        Some("settings") => ("settings.json".into(), rest_from(1)),
        Some("keys") => ("keys.json".into(), rest_from(1)),
        Some(group @ ("themes" | "layouts")) => match parts.next() {
            Some(name) => (format!("{group}/{}.json", unescape(name)), rest_from(2)),
            None => (format!("{group}/"), String::new()),
        },
        Some("commands") => {
            let index = parts.next().and_then(|i| i.parse::<usize>().ok());
            let Some(index) = index else {
                return ("commands/".into(), rest_from(1));
            };
            let mut start = 0;
            for (file, count) in &bundle.command_files {
                if index < start + count {
                    return (
                        file.clone(),
                        format!("/commands/{}{}", index - start, rest_from(2)),
                    );
                }
                start += count;
            }
            ("commands/".into(), rest_from(1))
        }
        _ => ("profile".into(), pointer.to_owned()),
    }
}

/// `value` as a file: `"$schema"` first (a relative path to the local schema copy), two-space
/// indent, a final newline.
fn file_text(value: &Value, schema_ref: &str) -> String {
    let mut object = Map::new();
    object.insert("$schema".into(), json!(schema_ref));
    if let Some(map) = value.as_object() {
        for (k, v) in map {
            if k != "$schema" {
                object.insert(k.clone(), v.clone());
            }
        }
    }
    let mut text = serde_json::to_string_pretty(&Value::Object(object)).unwrap_or_default();
    text.push('\n');
    text
}

/// The text `sm ui init` and `reset` write for a declarative file, or `None` when it has no
/// default (themes, other layouts, commands).
pub fn default_text(file: &str) -> Option<String> {
    match file {
        "settings.json" => Some(file_text(
            &default_value(defaults::SETTINGS),
            "./schema/settings.json",
        )),
        "keys.json" => Some(file_text(
            &default_value(defaults::KEYS),
            "./schema/keys.json",
        )),
        "layouts/main.json" => Some(file_text(
            &default_value(defaults::LAYOUT),
            "../schema/layout.json",
        )),
        _ => None,
    }
}

fn write(path: &Path, text: &str) -> Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("creating {}", parent.display()))?;
    }
    std::fs::write(path, text).with_context(|| format!("writing {}", path.display()))
}

/// Copies `files` (relative paths) that exist into `.sm-ui-backup/<stamp>/`. Returns the backup
/// folder when it copied anything.
pub fn backup(dir: &Path, files: &[String]) -> Result<Option<PathBuf>> {
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or_default();
    let target = dir.join(BACKUP_DIR).join(stamp.to_string());
    let mut any = false;
    for file in files {
        let from = dir.join(file);
        if from.is_file() {
            let to = target.join(file);
            if let Some(parent) = to.parent() {
                std::fs::create_dir_all(parent)?;
            }
            std::fs::copy(&from, &to).with_context(|| format!("backing up {}", from.display()))?;
            any = true;
        }
    }
    Ok(any.then_some(target))
}

/// The declarative files in the folder now (relative paths).
pub fn declarative_files(dir: &Path) -> Result<Vec<String>> {
    let mut files: Vec<String> = ["settings.json", "keys.json"]
        .into_iter()
        .filter(|f| dir.join(f).is_file())
        .map(str::to_owned)
        .collect();
    for sub in ["themes", "layouts", "commands"] {
        for path in json_files(&dir.join(sub))? {
            files.push(rel(dir, &path));
        }
    }
    Ok(files)
}

/// Writes `profile` out to the folder (`sm ui pull`). Files the profile does not have are
/// removed (themes, layouts, command files, and settings/keys when the profile has none), so the
/// folder then assembles to the same profile. Commands go back to the file that held the same id
/// before, else to `commands/main.json`. Returns the files written and removed.
pub fn disassemble(dir: &Path, profile: &Value) -> Result<(Vec<String>, Vec<String>)> {
    let object = profile
        .as_object()
        .ok_or_else(|| anyhow!("the profile is not a JSON object"))?;
    let mut written = Vec::new();
    let mut removed = Vec::new();
    for (key, file, schema) in [
        ("settings", "settings.json", "./schema/settings.json"),
        ("keys", "keys.json", "./schema/keys.json"),
    ] {
        let path = dir.join(file);
        match object.get(key) {
            Some(value) => {
                write(&path, &file_text(value, schema))?;
                written.push(file.to_owned());
            }
            None if path.is_file() => {
                std::fs::remove_file(&path)?;
                removed.push(file.to_owned());
            }
            None => {}
        }
    }
    for (key, sub, schema) in [
        ("themes", "themes", "../schema/theme.json"),
        ("layouts", "layouts", "../schema/layout.json"),
    ] {
        let empty = Map::new();
        let map = object.get(key).and_then(Value::as_object).unwrap_or(&empty);
        let sub_dir = dir.join(sub);
        std::fs::create_dir_all(&sub_dir)?;
        for path in json_files(&sub_dir)? {
            if !map.contains_key(&stem(&path)) {
                std::fs::remove_file(&path)?;
                removed.push(rel(dir, &path));
            }
        }
        for (name, value) in map {
            if name.contains(['/', '\\']) || name.starts_with('.') || name.is_empty() {
                bail!("the profile names a {key} entry {name:?} that cannot be a file name");
            }
            let file = format!("{sub}/{name}.json");
            write(&dir.join(&file), &file_text(value, schema))?;
            written.push(file);
        }
    }
    // Commands: keep each id in the file that held it.
    let commands_dir = dir.join("commands");
    std::fs::create_dir_all(&commands_dir)?;
    let mut home_of: BTreeMap<String, String> = BTreeMap::new();
    let existing = json_files(&commands_dir)?;
    for path in &existing {
        let value = std::fs::read_to_string(path)
            .ok()
            .and_then(|t| serde_json::from_str::<Value>(&t).ok());
        let ids = value
            .as_ref()
            .and_then(|v| v.get("commands")?.as_array().cloned())
            .unwrap_or_default();
        for command in ids {
            if let Some(id) = command.get("id").and_then(Value::as_str) {
                home_of
                    .entry(id.to_owned())
                    .or_insert_with(|| rel(dir, path));
            }
        }
    }
    let mut groups: BTreeMap<String, Vec<Value>> = BTreeMap::new();
    for command in object
        .get("commands")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
    {
        let file = command
            .get("id")
            .and_then(Value::as_str)
            .and_then(|id| home_of.get(id).cloned())
            .unwrap_or_else(|| PULLED_COMMANDS.to_owned());
        groups.entry(file).or_default().push(command);
    }
    for path in existing {
        let file = rel(dir, &path);
        if !groups.contains_key(&file) {
            std::fs::remove_file(&path)?;
            removed.push(file);
        }
    }
    for (file, commands) in groups {
        let text = file_text(&json!({ "commands": commands }), "../schema/commands.json");
        write(&dir.join(&file), &text)?;
        written.push(file);
    }
    Ok((written, removed))
}

/// What `sm ui init` did with each file.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct InitReport {
    pub written: Vec<String>,
    /// Existing files left alone (no `--force`).
    pub kept: Vec<String>,
    /// With `--force`: where the replaced files were copied.
    pub backup: Option<PathBuf>,
    pub git_initialised: bool,
    pub commit: Option<String>,
}

/// The reference files `sm` owns (`schema/`, `defaults/`): rewritten by every `init`.
fn reference_files() -> Vec<(String, String)> {
    let mut files: Vec<(String, String)> = SCHEMAS
        .iter()
        .map(|(name, text)| (format!("schema/{name}"), (*text).to_owned()))
        .collect();
    for (name, text) in [
        ("settings.json", defaults::SETTINGS),
        ("keys.json", defaults::KEYS),
        ("layout.json", defaults::LAYOUT),
        ("theme.json", defaults::THEME),
    ] {
        files.push((format!("defaults/{name}"), text.to_owned()));
    }
    files
}

const THEMES_README: &str = "# themes/\n\nOne theme per file: `themes/<name>.json` (schema: `../schema/theme.json`).\n\
Use it with `\"theme\": \"<name>\"` in `settings.json`. `default` is the built-in theme; its\n\
values are in `../defaults/theme.json`. See `../AGENTS.md`.\n";
const COMMANDS_README: &str = "# commands/\n\nPalette entries: `commands/<name>.json` holds `{\"commands\": [...]}`\n\
(schema: `../schema/commands.json`). Bind one in `keys.json` as `\"command:<id>\"`. See `../AGENTS.md`.\n";
const MODS_README: &str = "# mods/\n\nCode mods for the local hosts only (`sm ui` in a terminal, the desktop window):\n\
`mods/<slot>/<name>.js`, with an optional `mods/<slot>/<name>.json` manifest. Each runs in a sandbox\n\
of its own. They are never uploaded by `sm ui push` and never run on the web page or the phones.\n\
`sidebar.row.trailing/timer.js.example` is an example: rename it to `timer.js` to turn it on.\n\
See `../AGENTS.md`.\n";
/// UX-005: the example mod `sm ui init` writes, turned off (`.example`): a timer on each working row.
pub const TIMER_MOD: &str = include_str!("../../assets/mods/timer.js");
/// Where `init` writes it.
pub const TIMER_MOD_FILE: &str = "mods/sidebar.row.trailing/timer.js.example";

/// `sm ui init`: writes the defaults, `AGENTS.md`, the reference copies and `.gitignore`, never
/// replacing a file of the person's unless `force` (then it is copied to `.sm-ui-backup/` first),
/// and makes the folder a git repository with a first commit when git is there.
pub fn init(dir: &Path, force: bool, schema_base: &str) -> Result<InitReport> {
    std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    let mut report = InitReport::default();
    let mut theirs: Vec<(String, String)> = vec![
        ("AGENTS.md".into(), agents::render(schema_base)),
        (
            "settings.json".into(),
            default_text("settings.json").unwrap_or_default(),
        ),
        (
            "keys.json".into(),
            default_text("keys.json").unwrap_or_default(),
        ),
        (
            "layouts/main.json".into(),
            default_text("layouts/main.json").unwrap_or_default(),
        ),
        ("themes/README.md".into(), THEMES_README.into()),
        ("commands/README.md".into(), COMMANDS_README.into()),
        ("mods/README.md".into(), MODS_README.into()),
        (TIMER_MOD_FILE.into(), TIMER_MOD.into()),
        (".gitignore".into(), GITIGNORE.into()),
    ];
    let replace: Vec<String> = theirs
        .iter()
        .filter(|(file, text)| {
            force && std::fs::read_to_string(dir.join(file)).is_ok_and(|current| &current != text)
        })
        .map(|(file, _)| file.clone())
        .collect();
    report.backup = backup(dir, &replace)?;
    for (file, text) in theirs.drain(..) {
        let path = dir.join(&file);
        if path.exists() && !force {
            report.kept.push(file);
            continue;
        }
        if std::fs::read_to_string(&path).is_ok_and(|current| current == text) {
            continue;
        }
        write(&path, &text)?;
        report.written.push(file);
    }
    for (file, text) in reference_files() {
        let path = dir.join(&file);
        if std::fs::read_to_string(&path).is_ok_and(|current| current == text) {
            continue;
        }
        write(&path, &text)?;
        report.written.push(file);
    }
    report.git_initialised = super::git::init(dir)?;
    report.commit = super::git::commit_all(dir, "sm ui init")?;
    Ok(report)
}

/// What `sm ui reset` did.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct ResetReport {
    pub written: Vec<String>,
    pub removed: Vec<String>,
    pub backup: Option<PathBuf>,
    pub commit: Option<String>,
}

/// A file name as the person typed it, relative to the folder.
fn normalise(dir: &Path, file: &str) -> String {
    let path = Path::new(file);
    if path.is_absolute() {
        rel(dir, path)
    } else {
        file.trim_start_matches("./").replace('\\', "/")
    }
}

/// `sm ui reset [file]`: back to the defaults. With no file: `settings.json`, `keys.json` and
/// `layouts/main.json` are rewritten and every other theme, layout and command file is removed.
/// With a file: that one is rewritten (when it has a default) or removed (a theme, another
/// layout, a command file). What is replaced is copied to `.sm-ui-backup/` first, then committed.
pub fn reset(dir: &Path, file: Option<&str>) -> Result<ResetReport> {
    if !dir.is_dir() {
        bail!("{} does not exist: run `sm ui init` first", dir.display());
    }
    let mut report = ResetReport::default();
    let targets: Vec<String> = match file {
        None => {
            let mut all = declarative_files(dir)?;
            for f in ["settings.json", "keys.json", "layouts/main.json"] {
                if !all.iter().any(|a| a == f) {
                    all.push(f.to_owned());
                }
            }
            all
        }
        Some(file) => {
            let file = normalise(dir, file);
            let known = default_text(&file).is_some()
                || ["themes/", "layouts/", "commands/"]
                    .iter()
                    .any(|p| file.starts_with(p) && file.ends_with(".json"));
            if !known {
                bail!(
                    "sm ui reset: {file} is not a UI file (settings.json, keys.json, \
                     themes/<name>.json, layouts/<name>.json or commands/<name>.json)"
                );
            }
            vec![file]
        }
    };
    report.backup = backup(dir, &targets)?;
    for target in targets {
        let path = dir.join(&target);
        match default_text(&target) {
            Some(text) => {
                if std::fs::read_to_string(&path).is_ok_and(|c| c == text) {
                    continue;
                }
                write(&path, &text)?;
                report.written.push(target);
            }
            None if path.is_file() => {
                std::fs::remove_file(&path)?;
                report.removed.push(target);
            }
            None => {}
        }
    }
    let message = match file {
        None => "sm ui reset".to_owned(),
        Some(f) => format!("sm ui reset {}", normalise(dir, f)),
    };
    report.commit = super::git::commit_all(dir, &message)?;
    Ok(report)
}

/// The last pull or push, per folder (`.sm-ui-state.json`).
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct State {
    pub hub: String,
    pub etag: Option<String>,
    pub version: Option<i64>,
}

pub fn load_state(dir: &Path) -> State {
    let value = std::fs::read_to_string(dir.join(STATE_FILE))
        .ok()
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
        .unwrap_or(Value::Null);
    State {
        hub: value["hub"].as_str().unwrap_or_default().to_owned(),
        etag: value["etag"].as_str().map(str::to_owned),
        version: value["version"].as_i64(),
    }
}

pub fn save_state(dir: &Path, state: &State) -> Result<()> {
    let text = serde_json::to_string_pretty(&json!({
        "hub": state.hub,
        "etag": state.etag,
        "version": state.version,
    }))?;
    write(&dir.join(STATE_FILE), &(text + "\n"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(name: &str) -> Value {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../ui/schema/fixtures/valid")
            .join(name);
        serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
    }

    /// The profile with the empty groups a pulled folder always has.
    fn filled(profile: &Value) -> Value {
        let mut p = profile.clone();
        let o = p.as_object_mut().unwrap();
        o.remove("$schema");
        for key in ["themes", "layouts"] {
            o.entry(key).or_insert_with(|| json!({}));
        }
        o.entry("commands").or_insert_with(|| json!([]));
        p
    }

    #[test]
    fn a_profile_round_trips_through_the_folder() {
        for name in ["full.json", "minimal.json"] {
            let dir = tempfile::tempdir().unwrap();
            let profile = fixture(name);
            disassemble(dir.path(), &profile).unwrap();
            let bundle = assemble(dir.path()).unwrap();
            assert!(bundle.problems.is_empty(), "{:?}", bundle.problems);
            assert_eq!(bundle.profile, filled(&profile), "{name}");
            // Each file names its local schema.
            let settings = dir.path().join("settings.json");
            if settings.is_file() {
                let text = std::fs::read_to_string(settings).unwrap();
                assert!(text.starts_with("{\n  \"$schema\": \"./schema/settings.json\""));
            }
        }
    }

    #[test]
    fn a_pull_removes_what_the_profile_lacks_and_keeps_command_homes() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        write(&d.join("themes/old.json"), "{\"cssVars\":{}}").unwrap();
        write(
            &d.join("commands/tests.json"),
            "{\"commands\":[{\"id\":\"run-tests\",\"title\":\"x\",\"run\":{\"prompt\":\"y\"}}]}",
        )
        .unwrap();
        write(&d.join("commands/stale.json"), "{\"commands\":[]}").unwrap();
        let (_, removed) = disassemble(d, &fixture("full.json")).unwrap();
        assert!(removed.contains(&"themes/old.json".to_owned()));
        assert!(removed.contains(&"commands/stale.json".to_owned()));
        let tests: Value =
            serde_json::from_str(&std::fs::read_to_string(d.join("commands/tests.json")).unwrap())
                .unwrap();
        assert_eq!(tests["commands"][0]["title"], "Run the tests");
        let main: Value =
            serde_json::from_str(&std::fs::read_to_string(d.join(PULLED_COMMANDS)).unwrap())
                .unwrap();
        assert_eq!(main["commands"][0]["id"], "ui-reset");
    }

    #[test]
    fn init_writes_the_defaults_once_and_force_backs_up() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path().join("ui");
        let first = init(&d, false, super::super::PUBLIC_SCHEMA_BASE).unwrap();
        for f in [
            "AGENTS.md",
            "settings.json",
            "keys.json",
            "layouts/main.json",
            "mods/README.md",
            TIMER_MOD_FILE,
            "schema/profile.json",
            "defaults/theme.json",
            ".gitignore",
        ] {
            assert!(d.join(f).is_file(), "{f}");
        }
        assert!(first.kept.is_empty());
        // Idempotent: a second init writes nothing and keeps every file.
        let second = init(&d, false, super::super::PUBLIC_SCHEMA_BASE).unwrap();
        assert!(second.written.is_empty(), "{:?}", second.written);
        assert!(second.kept.contains(&"settings.json".to_owned()));
        assert_eq!(second.commit, None);
        // An edit survives init; --force replaces it and keeps a copy.
        std::fs::write(d.join("settings.json"), "{\"density\":\"comfortable\"}\n").unwrap();
        init(&d, false, super::super::PUBLIC_SCHEMA_BASE).unwrap();
        assert!(
            std::fs::read_to_string(d.join("settings.json"))
                .unwrap()
                .contains("comfortable")
        );
        let forced = init(&d, true, super::super::PUBLIC_SCHEMA_BASE).unwrap();
        assert_eq!(forced.written, vec!["settings.json".to_owned()]);
        let backup = forced.backup.expect("a backup");
        assert!(
            std::fs::read_to_string(backup.join("settings.json"))
                .unwrap()
                .contains("comfortable")
        );
        assert_eq!(
            std::fs::read_to_string(d.join("settings.json")).unwrap(),
            default_text("settings.json").unwrap()
        );
        if super::super::git::available() {
            assert!(super::super::git::is_repo(&d));
            assert!(
                !super::super::git::dirty(&d).unwrap(),
                "state and backups are ignored"
            );
        }
    }

    #[test]
    fn mods_are_never_part_of_the_profile() {
        // UX-005: what `sm ui push` uploads is `assemble`'s profile; mods stay on this computer.
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        init(d, false, super::super::PUBLIC_SCHEMA_BASE).unwrap();
        let before = assemble(d).unwrap().profile;
        for (file, text) in [
            ("mods/sidebar.row.trailing/timer.js", TIMER_MOD),
            (
                "mods/sidebar.row.trailing/timer.json",
                "{\"permissions\": []}\n",
            ),
            (
                "mods/session.footer/where.js",
                "export default () => 'here';\n",
            ),
            ("mods/home.section/settings.json", "{\"theme\": \"x\"}\n"),
        ] {
            write(&d.join(file), text).unwrap();
        }
        let bundle = assemble(d).unwrap();
        assert!(bundle.problems.is_empty(), "{:?}", bundle.problems);
        assert_eq!(bundle.profile, before);
        assert!(bundle.profile.get("mods").is_none());
        let text = bundle.profile.to_string();
        assert!(!text.contains("export default"), "{text}");
        assert!(!text.contains("permissions"), "{text}");
    }

    #[test]
    fn the_example_mod_is_the_one_the_docs_show() {
        let docs = std::fs::read_to_string(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/ux/customizing.md"),
        )
        .unwrap();
        assert!(
            docs.contains(TIMER_MOD.trim()),
            "docs/ux/customizing.md must show crates/runner/assets/mods/timer.js as it is"
        );
        assert!(agents::TEMPLATE.contains(TIMER_MOD_FILE.trim_start_matches("mods/")));
    }

    #[test]
    fn the_defaults_assemble_to_a_profile_the_hub_accepts() {
        let dir = tempfile::tempdir().unwrap();
        init(dir.path(), false, super::super::PUBLIC_SCHEMA_BASE).unwrap();
        let bundle = assemble(dir.path()).unwrap();
        assert!(bundle.problems.is_empty());
        assert_eq!(
            hub::uiprofile::validate::check_value(&bundle.profile),
            vec![]
        );
        assert_eq!(
            bundle.profile["settings"],
            default_value(defaults::SETTINGS)
        );
        assert_eq!(
            bundle.profile["layouts"]["main"],
            default_value(defaults::LAYOUT)
        );
        assert_eq!(bundle.profile["themes"], json!({}));
    }

    #[test]
    fn reset_restores_one_file_or_all() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        init(d, false, super::super::PUBLIC_SCHEMA_BASE).unwrap();
        std::fs::write(d.join("keys.json"), "{}").unwrap();
        write(&d.join("themes/warm.json"), "{\"cssVars\":{}}").unwrap();
        let one = reset(d, Some("./keys.json")).unwrap();
        assert_eq!(one.written, vec!["keys.json".to_owned()]);
        assert!(d.join("themes/warm.json").is_file());
        let all = reset(d, None).unwrap();
        assert_eq!(all.removed, vec!["themes/warm.json".to_owned()]);
        assert!(all.backup.unwrap().join("themes/warm.json").is_file());
        assert!(reset(d, Some("AGENTS.md")).is_err());
    }

    #[test]
    fn problems_point_at_files() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        write(&d.join("commands/a.json"), "{\"commands\":[{},{}]}").unwrap();
        write(&d.join("commands/b.json"), "{\"commands\":[{}]}").unwrap();
        write(&d.join("themes/bad.json"), "{nope").unwrap();
        let bundle = assemble(d).unwrap();
        assert_eq!(bundle.problems.len(), 1);
        assert_eq!(bundle.problems[0].file, "themes/bad.json");
        assert!(
            bundle.problems[0]
                .to_string()
                .starts_with("themes/bad.json: (whole file): is not JSON (line 1")
        );
        let at = |p: &str| locate(&bundle, p);
        assert_eq!(
            at("/commands/2/id"),
            ("commands/b.json".into(), "/commands/0/id".into())
        );
        assert_eq!(
            at("/commands/1"),
            ("commands/a.json".into(), "/commands/1".into())
        );
        assert_eq!(
            at("/themes/pale/cssVars/light/muted-foreground"),
            (
                "themes/pale.json".into(),
                "/cssVars/light/muted-foreground".into()
            )
        );
        assert_eq!(
            at("/layouts/main/home/groups"),
            ("layouts/main.json".into(), "/home/groups".into())
        );
        assert_eq!(
            at("/settings/theme"),
            ("settings.json".into(), "/theme".into())
        );
        assert_eq!(
            at("/keys/command:x"),
            ("keys.json".into(), "/command:x".into())
        );
        assert_eq!(at("/version"), ("profile".into(), "/version".into()));
        assert_eq!(at(""), ("profile".into(), "".into()));
    }

    #[test]
    fn state_round_trips() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(load_state(dir.path()), State::default());
        let state = State {
            hub: "https://hub.example.com".into(),
            etag: Some("abc".into()),
            version: Some(3),
        };
        save_state(dir.path(), &state).unwrap();
        assert_eq!(load_state(dir.path()), state);
    }
}
