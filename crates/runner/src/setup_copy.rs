//! `sm setup-copy` (M4-008d, docs/ops/harness-login.md "Copy my setup"): a new cloud workspace
//! made with `login_from` gets its source's settings files too, the way a Sprite spawned from
//! another keeps its dotfiles. Only an allowlist ([`ENTRIES`]) moves, and never a credential:
//!
//! - `export <dir>`, in the running source (as root): writes the allowlisted files of the
//!   `harness` user's home, filtered, into `<dir>` (the Workspace DO's root-only staging
//!   directory), laid out as in the home (`.claude/settings.json`, ...).
//! - `import <dir>`, in the new workspace (as root): reads such a layout (a staged export the DO
//!   restored into a scratch directory), filters every file again and installs what passes into
//!   the `harness` user's home, owned by that user. The DO deletes the scratch directory after.
//! - `import-claude <dir>`: the same, from a source's sleep backup of `~/.claude` (an asleep
//!   source cannot run `export`), for the `.claude/` entries only.
//!
//! The filter, on both sides: only regular files and directories (symlinks and anything else are
//! skipped), size limits, no file with a secret-shaped run in it ([`looks_secret`]), and for the
//! config files a key check: Claude Code's `settings.json` loses its auth keys
//! ([`CLAUDE_AUTH_KEYS`]); a JSON, TOML or YAML file that still names a credential-like key
//! ([`credential_key`]) is skipped whole; a gitconfig loses its `[credential]` sections and any
//! credential-like key. Nothing is logged: stdout gets only `{"files":N,"skipped":M}`, stderr
//! only an error's kind, never a path's contents.

use std::io::Write;
use std::path::{Path, PathBuf};

use serde_json::Value;

/// The `harness` user's home in a cloud workspace.
pub const HARNESS_HOME: &str = "/home/harness";

/// How one allowlisted path is filtered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// Claude Code's `settings.json`: [`CLAUDE_AUTH_KEYS`] removed, then the key check.
    ClaudeSettings,
    /// A JSON file: the key check.
    Json,
    /// A TOML file: the key check, line by line.
    Toml,
    /// A YAML file: the key check, line by line.
    Yaml,
    /// A gitconfig: `[credential]` sections and credential-like keys removed.
    GitConfig,
    /// Any other text: only the secret-shape check.
    Text,
    /// A directory: every regular file in it, with the secret-shape check.
    Dir,
    /// Claude Code's global config (`$CLAUDE_CONFIG_DIR/.claude.json`): only its user-scope
    /// `mcpServers`, each server checked alone ([`mcp_servers`]), merged into the destination's
    /// file. Nothing else of that file moves: it holds the account and per-project state.
    ClaudeMcp,
}

/// One allowlisted path, relative to the harness home.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Entry {
    pub path: &'static str,
    pub kind: Kind,
}

const fn entry(path: &'static str, kind: Kind) -> Entry {
    Entry { path, kind }
}

/// What a copy takes, and nothing else. Left out on purpose (docs/ops/harness-login.md):
/// `~/.claude/.credentials.json` and `~/.claude/laelaps/` (sign-ins, moved by `login_from`
/// itself), all of Claude Code's `.claude.json` but its user-scope MCP servers without a
/// credential in them (account identity, per-project state; a server whose `env`, `headers`,
/// arguments or address name a credential stays behind), `~/.claude/plugins/` (marketplace clones, large), Codex's
/// `auth.json`, oh-my-pi's `agent/agent.db` (its tokens) and `agent/models.yml` (provider keys),
/// Teumi's `env` file (keys) and `mcp-trust.json` (trust is decided per workspace), and all of
/// `~/.teumi` (sessions, memory, pairing and auth; it holds no settings).
pub const ENTRIES: &[Entry] = &[
    // Claude Code (code.claude.com/docs/en/settings, "Settings files"; sub-agents, slash
    // commands, skills and output styles under the user's config dir).
    entry(".claude/settings.json", Kind::ClaudeSettings),
    entry(".claude/keybindings.json", Kind::Json),
    entry(".claude/CLAUDE.md", Kind::Text),
    entry(".claude/agents", Kind::Dir),
    entry(".claude/commands", Kind::Dir),
    entry(".claude/skills", Kind::Dir),
    entry(".claude/output-styles", Kind::Dir),
    // In a workspace Claude Code runs with CLAUDE_CONFIG_DIR=~/.claude, so its global config,
    // and the MCP servers added with `claude mcp add -s user`, are in ~/.claude/.claude.json.
    entry(".claude/.claude.json", Kind::ClaudeMcp),
    // git, for the harness user (the image ships none).
    entry(".gitconfig", Kind::GitConfig),
    entry(".config/git/config", Kind::GitConfig),
    entry(".config/git/ignore", Kind::Text),
    // Codex (CODEX_HOME): its config and user instructions and custom prompts, never auth.json.
    entry(".codex/config.toml", Kind::Toml),
    entry(".codex/AGENTS.md", Kind::Text),
    entry(".codex/prompts", Kind::Dir),
    // oh-my-pi 19.6.1 (pi-utils dirs.ts: `~/.omp/agent`; config-file.ts, discovery/builtin.ts):
    // settings, user prompts and rules, skills and agents; never agent.db or models.yml.
    entry(".omp/agent/config.yml", Kind::Yaml),
    entry(".omp/agent/config.yaml", Kind::Yaml),
    entry(".omp/agent/AGENTS.md", Kind::Text),
    entry(".omp/agent/SYSTEM.md", Kind::Text),
    entry(".omp/agent/RULES.md", Kind::Text),
    entry(".omp/agent/PERSONALITY.md", Kind::Text),
    entry(".omp/agent/skills", Kind::Dir),
    entry(".omp/agent/agents", Kind::Dir),
    entry(".omp/agent/rules", Kind::Dir),
    // Teumi (teumi-cli config.rs `config.toml` and its `agents/` personas next to it), never
    // its `env` file.
    entry(".config/teumi/config.toml", Kind::Toml),
    entry(".config/teumi/agents", Kind::Dir),
];

/// Claude Code settings keys that pick or hold a credential, or an account: removed from a
/// copied `settings.json` (code.claude.com/docs/en/settings, "Available settings").
pub const CLAUDE_AUTH_KEYS: &[&str] = &[
    "env",
    "apiKeyHelper",
    "awsAuthRefresh",
    "awsCredentialExport",
    "gcpAuthRefresh",
    "otelHeadersHelper",
    "forceLoginMethod",
    "forceLoginOrgUUID",
];

/// The largest file copied.
pub const MAX_FILE_BYTES: u64 = 1024 * 1024;
/// The most bytes one copy moves.
pub const MAX_TOTAL_BYTES: u64 = 16 * 1024 * 1024;
/// The most files one copy moves.
pub const MAX_FILES: usize = 2000;
/// How deep a directory entry is walked.
pub const MAX_DEPTH: usize = 10;

/// Exit code for a usage error.
pub const BAD_INPUT: i32 = 2;

/// Whether a key (any case, `-` or `_`) names a credential or a place one goes: copied config
/// files must not name one. Deliberately broad: a false hit only skips a file.
pub fn credential_key(key: &str) -> bool {
    let k: String = key
        .trim()
        .trim_matches(|c| c == '"' || c == '\'')
        .chars()
        .filter(|c| *c != '-' && *c != '_')
        .flat_map(char::to_lowercase)
        .collect();
    const EXACT: &[&str] = &["env", "auth", "cookie", "extraheader", "bearer"];
    const SUFFIX: &[&str] = &[
        "token",
        "secret",
        "password",
        "passwd",
        "apikey",
        "headers",
        "credential",
        "credentials",
        "privatekey",
        "authorization",
    ];
    EXACT.contains(&k.as_str()) || SUFFIX.iter().any(|s| k.ends_with(s))
}

fn token_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'-'
}

/// Whether `prefix` occurs at the start of a word, followed by at least `min` token characters
/// (`dashes`: `-` and `_` count as token characters too).
fn has_run(bytes: &[u8], prefix: &[u8], min: usize, dashes: bool) -> bool {
    let mut at = 0;
    while let Some(i) = bytes[at..]
        .windows(prefix.len())
        .position(|window| window == prefix)
    {
        let found = at + i;
        let start = found + prefix.len();
        let word_start = found == 0 || !token_char(bytes[found - 1]);
        let run = bytes[start..]
            .iter()
            .take_while(|b| {
                if dashes {
                    token_char(**b)
                } else {
                    b.is_ascii_alphanumeric()
                }
            })
            .count();
        if word_start && run >= min {
            return true;
        }
        at = found + 1;
    }
    false
}

/// Whether `bytes` hold something shaped like a secret: an Anthropic, OpenAI, GitHub, GitLab,
/// Slack or AWS key or token, or a private key block. A file with one is never copied.
pub fn looks_secret(bytes: &[u8]) -> bool {
    const RUNS: &[(&[u8], usize, bool)] = &[
        (b"sk-ant-", 16, true),
        (b"sk-proj-", 16, true),
        (b"sk-", 32, false),
        (b"ghp_", 20, false),
        (b"gho_", 20, false),
        (b"ghu_", 20, false),
        (b"ghs_", 20, false),
        (b"ghr_", 20, false),
        (b"github_pat_", 20, true),
        (b"glpat-", 20, true),
        (b"xoxb-", 10, true),
        (b"xoxp-", 10, true),
        (b"xoxa-", 10, true),
        (b"AIza", 30, true),
    ];
    if RUNS
        .iter()
        .any(|(prefix, min, dashes)| has_run(bytes, prefix, *min, *dashes))
    {
        return true;
    }
    if has_aws_key(bytes) {
        return true;
    }
    let text = String::from_utf8_lossy(bytes);
    text.contains("-----BEGIN") && text.contains("PRIVATE KEY")
}

fn has_aws_key(bytes: &[u8]) -> bool {
    bytes.windows(20).any(|w| {
        (w.starts_with(b"AKIA") || w.starts_with(b"ASIA"))
            && w[4..]
                .iter()
                .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
    })
}

/// Whether any key anywhere in a JSON value is a [`credential_key`].
fn json_names_credential(value: &Value) -> bool {
    match value {
        Value::Object(map) => map
            .iter()
            .any(|(key, value)| credential_key(key) || json_names_credential(value)),
        Value::Array(items) => items.iter().any(json_names_credential),
        _ => false,
    }
}

/// The keys of a TOML or YAML text, line by line: `key = ...`, `key: ...`, `- key: ...`, table
/// headers (`[a.b]`, each part) and dotted keys (each part). Comments and blank lines are left
/// out. A line inside a multi-line string may read as a key: that only makes the check stricter.
fn line_keys(text: &str, yaml: bool) -> Vec<String> {
    let mut keys = Vec::new();
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if !yaml && line.starts_with('[') {
            let header = line.trim_start_matches('[').split(']').next().unwrap_or("");
            keys.extend(header.split('.').map(str::to_owned));
            continue;
        }
        let line = if yaml {
            line.trim_start_matches("- ")
        } else {
            line
        };
        let sep = if yaml { ':' } else { '=' };
        if let Some((key, _)) = line.split_once(sep) {
            keys.extend(key.split('.').map(str::to_owned));
        }
        // An inline table or flow map: its keys too.
        if let Some(inner) = line.split_once('{').map(|(_, rest)| rest) {
            for part in inner.split(',') {
                let sep_at = part.find(['=', ':']);
                if let Some(at) = sep_at {
                    keys.push(part[..at].to_owned());
                }
            }
        }
    }
    keys
}

/// A gitconfig with its `[credential]` sections and credential-like keys left out.
fn filter_gitconfig(text: &str) -> String {
    let mut out = String::new();
    let mut skipping = false;
    for raw in text.lines() {
        let line = raw.trim();
        if line.starts_with('[') {
            let name = line
                .trim_start_matches('[')
                .split([']', ' ', '"', '.'])
                .next()
                .unwrap_or("");
            skipping = credential_key(name) || name.eq_ignore_ascii_case("credential");
        } else if !skipping
            && !line.starts_with('#')
            && !line.starts_with(';')
            && let Some((key, _)) = line.split_once('=')
            && credential_key(key)
        {
            continue;
        }
        if !skipping {
            out.push_str(raw);
            out.push('\n');
        }
    }
    out
}

/// The key of Claude Code's user-scope MCP servers in `.claude.json`.
pub const MCP_SERVERS: &str = "mcpServers";

/// Whether one MCP server's definition holds or points to a credential: an `env` or `headers`
/// with anything in it, any credential-like key ([`credential_key`]), a command-line flag named
/// like one (`--api-key x`, `--token=x`), an address whose query names one (`?key=`, `?token=`),
/// or a secret-shaped run anywhere ([`looks_secret`]).
fn mcp_server_has_credential(server: &serde_json::Map<String, Value>) -> bool {
    let mut rest = server.clone();
    for key in ["env", "headers"] {
        match rest.remove(key) {
            None => {}
            Some(Value::Object(map)) if map.is_empty() => {}
            Some(_) => return true,
        }
    }
    let rest = Value::Object(rest);
    if json_names_credential(&rest) {
        return true;
    }
    let flag = |arg: &str| {
        arg.strip_prefix('-')
            .map(|name| name.trim_start_matches('-'))
            .map(|name| name.split('=').next().unwrap_or(name))
            .is_some_and(|name| credential_key(name) || name.eq_ignore_ascii_case("key"))
    };
    let args = rest["args"].as_array().into_iter().flatten();
    if args.filter_map(Value::as_str).any(flag) {
        return true;
    }
    if let Some(url) = rest["url"].as_str()
        && let Some((_, query)) = url.split_once('?')
    {
        let names = query
            .split('&')
            .map(|pair| pair.split('=').next().unwrap_or(pair));
        if names
            .into_iter()
            .any(|name| credential_key(name) || name.eq_ignore_ascii_case("key"))
        {
            return true;
        }
    }
    serde_json::to_vec(&rest).map_or(true, |bytes| looks_secret(&bytes))
}

/// The user-scope MCP servers of a Claude Code `.claude.json` that hold no credential
/// ([`mcp_server_has_credential`]), and how many were left out. `None`: not a JSON object, or
/// no server is left to copy.
pub fn mcp_servers(bytes: &[u8]) -> Option<(serde_json::Map<String, Value>, usize)> {
    let value: Value = serde_json::from_slice(bytes).ok()?;
    let servers = value.get(MCP_SERVERS)?.as_object()?;
    let mut kept = serde_json::Map::new();
    let mut left = 0;
    for (name, server) in servers {
        match server.as_object() {
            Some(server) if !credential_key(name) && !mcp_server_has_credential(server) => {
                kept.insert(name.clone(), Value::Object(server.clone()));
            }
            _ => left += 1,
        }
    }
    (!kept.is_empty()).then_some((kept, left))
}

/// `dst` (a Claude Code `.claude.json`, or nothing yet) with `servers` added to its
/// `mcpServers`; a server it already has keeps its own definition. `None` when `dst` is there
/// but is not a JSON object: it is left as it is.
fn merged_claude_json(
    dst: Option<&[u8]>,
    servers: serde_json::Map<String, Value>,
) -> Option<Vec<u8>> {
    let mut value = match dst {
        Some(bytes) => serde_json::from_slice::<Value>(bytes).ok()?,
        None => Value::Object(serde_json::Map::new()),
    };
    let map = value.as_object_mut()?;
    let entry = map
        .entry(MCP_SERVERS)
        .or_insert_with(|| Value::Object(serde_json::Map::new()));
    let own = entry.as_object_mut()?;
    for (name, server) in servers {
        own.entry(name).or_insert(server);
    }
    let mut text = serde_json::to_string_pretty(&value).ok()?;
    text.push('\n');
    Some(text.into_bytes())
}

/// One file's bytes after the filter for `kind`, or `None` when it is not copied.
pub fn filtered(kind: Kind, bytes: &[u8]) -> Option<Vec<u8>> {
    if bytes.len() as u64 > MAX_FILE_BYTES {
        return None;
    }
    let out = match kind {
        Kind::ClaudeSettings | Kind::Json => {
            let mut value: Value = serde_json::from_slice(bytes).ok()?;
            if kind == Kind::ClaudeSettings
                && let Some(map) = value.as_object_mut()
            {
                for key in CLAUDE_AUTH_KEYS {
                    map.remove(*key);
                }
            }
            if json_names_credential(&value) {
                return None;
            }
            let mut text = serde_json::to_string_pretty(&value).ok()?;
            text.push('\n');
            text.into_bytes()
        }
        Kind::Toml | Kind::Yaml => {
            let text = std::str::from_utf8(bytes).ok()?;
            if line_keys(text, kind == Kind::Yaml)
                .iter()
                .any(|key| credential_key(key))
            {
                return None;
            }
            bytes.to_vec()
        }
        Kind::GitConfig => filter_gitconfig(std::str::from_utf8(bytes).ok()?).into_bytes(),
        Kind::ClaudeMcp => {
            let (servers, _) = mcp_servers(bytes)?;
            let mut text =
                serde_json::to_string_pretty(&serde_json::json!({ (MCP_SERVERS): servers }))
                    .ok()?;
            text.push('\n');
            text.into_bytes()
        }
        Kind::Text | Kind::Dir => bytes.to_vec(),
    };
    (!looks_secret(&out)).then_some(out)
}

/// What a copy did: files written and files left out.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Counts {
    pub files: usize,
    pub skipped: usize,
    bytes: u64,
}

/// Copies the allowlisted files under `from` (laid out as a home, or as `~/.claude` with
/// `claude_only`) into the home layout under `to`, filtered. Files are written 0600 (0700 when
/// the source file is executable) in 0700 directories, owned by `owner` when given. Nothing is
/// followed through a symlink, on either side.
pub fn copy(
    from: &Path,
    to: &Path,
    owner: Option<(u32, u32)>,
    claude_only: bool,
) -> std::io::Result<Counts> {
    let mut counts = Counts::default();
    for e in ENTRIES {
        let src = if claude_only {
            match e.path.strip_prefix(".claude/") {
                Some(rest) => from.join(rest),
                None => continue,
            }
        } else {
            from.join(e.path)
        };
        let dst = to.join(e.path);
        let Ok(meta) = std::fs::symlink_metadata(&src) else {
            continue;
        };
        if e.kind == Kind::Dir {
            if meta.is_dir() {
                walk(&src, &dst, to, owner, 0, &mut counts)?;
            } else {
                counts.skipped += 1;
            }
        } else if meta.is_file() {
            copy_file(&src, &dst, to, e.kind, owner, &mut counts)?;
        } else {
            counts.skipped += 1;
        }
    }
    Ok(counts)
}

fn walk(
    src: &Path,
    dst: &Path,
    root: &Path,
    owner: Option<(u32, u32)>,
    depth: usize,
    counts: &mut Counts,
) -> std::io::Result<()> {
    if depth > MAX_DEPTH {
        counts.skipped += 1;
        return Ok(());
    }
    let mut names: Vec<_> = std::fs::read_dir(src)?
        .filter_map(Result::ok)
        .map(|e| e.file_name())
        .collect();
    names.sort();
    for name in names {
        let from = src.join(&name);
        let Ok(meta) = std::fs::symlink_metadata(&from) else {
            continue;
        };
        if meta.is_dir() {
            walk(&from, &dst.join(&name), root, owner, depth + 1, counts)?;
        } else if meta.is_file() {
            copy_file(&from, &dst.join(&name), root, Kind::Dir, owner, counts)?;
        } else {
            counts.skipped += 1;
        }
    }
    Ok(())
}

fn copy_file(
    src: &Path,
    dst: &Path,
    root: &Path,
    kind: Kind,
    owner: Option<(u32, u32)>,
    counts: &mut Counts,
) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let meta = std::fs::symlink_metadata(src)?;
    if counts.files >= MAX_FILES || counts.bytes + meta.len() > MAX_TOTAL_BYTES {
        counts.skipped += 1;
        return Ok(());
    }
    let bytes = std::fs::read(src)?;
    let Some(mut out) = filtered(kind, &bytes) else {
        counts.skipped += 1;
        return Ok(());
    };
    if !safe_parents(dst, root) {
        counts.skipped += 1;
        return Ok(());
    }
    if kind == Kind::ClaudeMcp {
        // Added to what the destination already has, never in its place.
        let Some((servers, left)) = mcp_servers(&bytes) else {
            counts.skipped += 1;
            return Ok(());
        };
        counts.skipped += left;
        let existing = match std::fs::symlink_metadata(dst) {
            Ok(meta) if meta.is_file() => Some(std::fs::read(dst)?),
            Ok(_) => {
                counts.skipped += 1;
                return Ok(());
            }
            Err(_) => None,
        };
        let Some(merged) = merged_claude_json(existing.as_deref(), servers) else {
            counts.skipped += 1;
            return Ok(());
        };
        out = merged;
    }
    let mode = if meta.permissions().mode() & 0o111 != 0 {
        0o700
    } else {
        0o600
    };
    if let Some(parent) = dst.parent() {
        private_dir(parent, root, owner)?;
    }
    write_file(dst, &out, mode, owner)?;
    counts.files += 1;
    counts.bytes += out.len() as u64;
    Ok(())
}

/// Whether no existing part of `dst` between `root` and `dst` is a symlink (nor `dst` itself).
fn safe_parents(dst: &Path, root: &Path) -> bool {
    let Ok(rel) = dst.strip_prefix(root) else {
        return false;
    };
    let mut at = root.to_path_buf();
    for part in rel.components() {
        at.push(part);
        if std::fs::symlink_metadata(&at).is_ok_and(|m| m.file_type().is_symlink()) {
            return false;
        }
    }
    true
}

/// Makes `dir` and its missing parents up to `root`, 0700, owned by `owner`.
fn private_dir(dir: &Path, root: &Path, owner: Option<(u32, u32)>) -> std::io::Result<()> {
    use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
    if dir.is_dir() || dir == root {
        return Ok(());
    }
    if let Some(parent) = dir.parent() {
        private_dir(parent, root, owner)?;
    }
    std::fs::DirBuilder::new().mode(0o700).create(dir)?;
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
    if let Some((uid, gid)) = owner {
        std::os::unix::fs::chown(dir, Some(uid), Some(gid))?;
    }
    Ok(())
}

/// Writes `bytes` to `path` through a temporary file in the same directory, then a rename.
fn write_file(
    path: &Path,
    bytes: &[u8],
    mode: u32,
    owner: Option<(u32, u32)>,
) -> std::io::Result<()> {
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    let dir = path
        .parent()
        .ok_or_else(|| std::io::Error::other("no directory"))?;
    let name = path
        .file_name()
        .ok_or_else(|| std::io::Error::other("no file name"))?;
    let tmp = dir.join(format!(
        ".{}.laelaps-setup-{}.tmp",
        name.to_string_lossy(),
        std::process::id()
    ));
    let _ = std::fs::remove_file(&tmp);
    let written = (|| {
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&tmp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(mode))?;
        if let Some((uid, gid)) = owner {
            std::os::unix::fs::chown(&tmp, Some(uid), Some(gid))?;
        }
        std::fs::rename(&tmp, path)
    })();
    if written.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    written
}

fn owner_of(path: &Path) -> std::io::Result<(u32, u32)> {
    use std::os::unix::fs::MetadataExt;
    let meta = std::fs::metadata(path)?;
    Ok((meta.uid(), meta.gid()))
}

const USAGE: &str = "usage: sm setup-copy export <dir> | import <dir> | import-claude <dir>";

/// `sm setup-copy <verb> <dir>` against `home` (the harness home in a workspace): the exit code.
pub fn run_in(home: &Path, args: &[String], out: &mut impl Write, err: &mut impl Write) -> i32 {
    let (verb, dir) = match args {
        [verb, dir] if !dir.is_empty() => (verb.as_str(), PathBuf::from(dir)),
        _ => {
            let _ = writeln!(err, "{USAGE}");
            return BAD_INPUT;
        }
    };
    let result = match verb {
        "export" => std::fs::create_dir_all(&dir).and_then(|()| copy(home, &dir, None, false)),
        "import" | "import-claude" => {
            owner_of(home).and_then(|owner| copy(&dir, home, Some(owner), verb == "import-claude"))
        }
        _ => {
            let _ = writeln!(err, "{USAGE}");
            return BAD_INPUT;
        }
    };
    match result {
        Ok(counts) => {
            let _ = writeln!(
                out,
                "{}",
                serde_json::json!({ "files": counts.files, "skipped": counts.skipped })
            );
            0
        }
        Err(e) => {
            let _ = writeln!(err, "setup-copy {verb}: {}", e.kind());
            1
        }
    }
}

/// `sm setup-copy ...` in a cloud workspace.
pub fn run(args: &[String]) -> i32 {
    run_in(
        Path::new(HARNESS_HOME),
        args,
        &mut std::io::stdout().lock(),
        &mut std::io::stderr().lock(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn put(root: &Path, rel: &str, text: &str) {
        let path = root.join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    fn read(root: &Path, rel: &str) -> Option<String> {
        std::fs::read_to_string(root.join(rel)).ok()
    }

    // Fake values only: shaped like secrets, obviously not real.
    const FAKE_KEY: &str = "sk-ant-api03-FAKEFAKEFAKEFAKEFAKEFAKEFAKE";
    const FAKE_PAT: &str = "ghp_FAKEFAKEFAKEFAKEFAKEFAKEFAKE";

    #[test]
    fn credential_keys_are_caught_in_any_spelling_and_plain_ones_pass() {
        for key in [
            "env",
            "apiKey",
            "api_key",
            "OPENAI_API_KEY",
            "bearer_token",
            "experimental_bearer_token",
            "accessToken",
            "http_headers",
            "env_http_headers",
            "headers",
            "password",
            "client_secret",
            "Authorization",
            "extraHeader",
            "\"token\"",
            "credentials",
        ] {
            assert!(credential_key(key), "{key}");
        }
        for key in [
            "model",
            "max_input_tokens",
            "budget_tokens",
            "permissions",
            "hooks",
            "editor",
            "user",
            "name",
            "email",
            "approval_policy",
            "environment",
        ] {
            assert!(!credential_key(key), "{key}");
        }
    }

    #[test]
    fn secret_shapes_are_caught_and_mentions_are_not() {
        assert!(looks_secret(FAKE_KEY.as_bytes()));
        assert!(looks_secret(
            format!("url = https://{FAKE_PAT}@github.com").as_bytes()
        ));
        assert!(looks_secret(b"key AKIAFAKEFAKEFAKEFAKE here"));
        assert!(looks_secret(
            b"-----BEGIN OPENSSH PRIVATE KEY-----\nxx\n-----END OPENSSH PRIVATE KEY-----"
        ));
        assert!(!looks_secret(
            b"Never commit keys like sk-ant-... or ghp_ tokens."
        ));
        assert!(!looks_secret(b"# Use the task-runner skill"));
        assert!(!looks_secret(
            b"disk-usage-report-generator-for-the-whole-team-and-more"
        ));
    }

    #[test]
    fn claude_settings_lose_their_auth_keys_and_keep_the_rest() {
        let settings = json!({
            "model": "opus",
            "env": { "ANTHROPIC_API_KEY": "x", "FOO": "1" },
            "apiKeyHelper": "/bin/key",
            "forceLoginOrgUUID": "org-uuid",
            "permissions": { "allow": ["Bash(npm test:*)"] },
            "hooks": { "PostToolUse": [] }
        });
        let out = filtered(Kind::ClaudeSettings, settings.to_string().as_bytes()).unwrap();
        let out: Value = serde_json::from_slice(&out).unwrap();
        assert_eq!(
            out,
            json!({ "model": "opus", "permissions": { "allow": ["Bash(npm test:*)"] }, "hooks": { "PostToolUse": [] } })
        );
        // A credential-like key left anywhere else skips the file; so does a key-shaped value.
        let nested = json!({ "statusLine": { "headers": { "a": "b" } } });
        assert!(filtered(Kind::ClaudeSettings, nested.to_string().as_bytes()).is_none());
        let shaped = json!({ "model": FAKE_KEY });
        assert!(filtered(Kind::ClaudeSettings, shaped.to_string().as_bytes()).is_none());
        assert!(filtered(Kind::Json, b"{ not json").is_none());
    }

    #[test]
    fn toml_and_yaml_with_a_credential_key_are_skipped_whole() {
        let plain = "model = \"o4\"\napproval_policy = \"on-request\"\n[mcp_servers.docs]\ncommand = \"npx\"\n";
        assert!(filtered(Kind::Toml, plain.as_bytes()).is_some());
        for bad in [
            "experimental_bearer_token = \"x\"\n",
            "[mcp_servers.gh]\ncommand = \"x\"\n[mcp_servers.gh.env]\nGH = \"y\"\n",
            "[mcp_servers.gh]\nenv = { GITHUB_TOKEN = \"x\" }\n",
            "[model_providers.p]\nhttp_headers = { a = \"b\" }\n",
            "mcp.servers.x.headers.Authorization = \"y\"\n",
        ] {
            assert!(filtered(Kind::Toml, bad.as_bytes()).is_none(), "{bad}");
        }
        let yaml = "theme: dark\nmodelRoles:\n  default: anthropic/claude\n";
        assert!(filtered(Kind::Yaml, yaml.as_bytes()).is_some());
        assert!(filtered(Kind::Yaml, b"providers:\n  - apiKey: x\n").is_none());
    }

    #[test]
    fn a_gitconfig_keeps_its_identity_and_loses_credentials() {
        let text = "[user]\n\tname = Pat\n\temail = pat@example.com\n[credential]\n\thelper = store\n[credential \"https://x\"]\n\tusername = p\n[http]\n\textraHeader = AUTHORIZATION: basic x\n\tsslVerify = true\n[alias]\n\tco = checkout\n";
        let out = String::from_utf8(filtered(Kind::GitConfig, text.as_bytes()).unwrap()).unwrap();
        assert!(out.contains("name = Pat") && out.contains("co = checkout"));
        assert!(out.contains("sslVerify = true"));
        assert!(
            !out.contains("helper") && !out.contains("username") && !out.contains("extraHeader")
        );
        // A token in a URL rewrite is still caught by its shape.
        let rewrite = format!(
            "[url \"https://{FAKE_PAT}@github.com/\"]\n\tinsteadOf = https://github.com/\n"
        );
        assert!(filtered(Kind::GitConfig, rewrite.as_bytes()).is_none());
    }

    #[test]
    fn export_then_import_moves_only_the_allowlist() {
        use std::os::unix::fs::PermissionsExt;
        let src = tempfile::tempdir().unwrap();
        let home = src.path().join("home");
        // What a copy takes.
        put(
            &home,
            ".claude/settings.json",
            r#"{"model":"opus","env":{"K":"v"}}"#,
        );
        put(&home, ".claude/CLAUDE.md", "Be brief.\n");
        put(
            &home,
            ".claude/skills/release/SKILL.md",
            "---\nname: release\n---\n",
        );
        put(
            &home,
            ".claude/skills/release/run.sh",
            "#!/bin/sh\necho hi\n",
        );
        std::fs::set_permissions(
            home.join(".claude/skills/release/run.sh"),
            std::fs::Permissions::from_mode(0o755),
        )
        .unwrap();
        put(&home, ".gitconfig", "[user]\n\tname = Pat\n");
        put(&home, ".codex/config.toml", "model = \"o4\"\n");
        put(&home, ".codex/AGENTS.md", "Codex notes\n");
        put(&home, ".omp/agent/config.yml", "theme: dark\n");
        put(&home, ".omp/agent/skills/a/SKILL.md", "omp skill\n");
        put(
            &home,
            ".config/teumi/config.toml",
            "default_model = \"x\"\n",
        );
        // What it never takes.
        put(
            &home,
            ".claude/.credentials.json",
            r#"{"claudeAiOauth":{}}"#,
        );
        put(&home, ".claude/laelaps/oauth-token", "fake");
        put(&home, ".claude.json", r#"{"oauthAccount":{}}"#);
        put(&home, ".claude/projects/x/s.jsonl", "{}");
        put(&home, ".codex/auth.json", r#"{"tokens":{}}"#);
        put(&home, ".omp/agent/agent.db", "db");
        put(&home, ".omp/agent/models.yml", "providers: {}\n");
        put(&home, ".config/teumi/env", "ANTHROPIC_API_KEY=x\n");
        put(&home, ".config/teumi/mcp-trust.json", "{}");
        put(&home, ".teumi/auth/openai.json", "{}");
        put(&home, ".teumi/memory/m.md", "memory");
        // Filtered out: a skill file with a key in it, and a symlink to the credentials.
        put(
            &home,
            ".claude/commands/leak.md",
            &format!("use {FAKE_KEY}\n"),
        );
        put(&home, ".claude/commands/ok.md", "fine\n");
        std::os::unix::fs::symlink(
            home.join(".claude/.credentials.json"),
            home.join(".claude/commands/creds.md"),
        )
        .unwrap();
        std::os::unix::fs::symlink(
            home.join(".codex/auth.json"),
            home.join(".codex/AGENTS2.md"),
        )
        .unwrap();

        let staged = src.path().join("staged");
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let args = |verb: &str, dir: &Path| vec![verb.to_owned(), dir.display().to_string()];
        assert_eq!(
            run_in(&home, &args("export", &staged), &mut out, &mut err),
            0
        );
        let counts: Value = serde_json::from_slice(&out).unwrap();
        assert_eq!(counts, json!({ "files": 11, "skipped": 2 }));
        assert!(err.is_empty());

        let dst = tempfile::tempdir().unwrap();
        let (mut out, mut err) = (Vec::new(), Vec::new());
        assert_eq!(
            run_in(dst.path(), &args("import", &staged), &mut out, &mut err),
            0
        );
        let counts: Value = serde_json::from_slice(&out).unwrap();
        assert_eq!(counts, json!({ "files": 11, "skipped": 0 }));
        let d = dst.path();
        assert_eq!(read(d, ".claude/CLAUDE.md").as_deref(), Some("Be brief.\n"));
        let settings: Value =
            serde_json::from_str(&read(d, ".claude/settings.json").unwrap()).unwrap();
        assert_eq!(settings, json!({ "model": "opus" }));
        for rel in [
            ".claude/skills/release/SKILL.md",
            ".gitconfig",
            ".codex/config.toml",
            ".codex/AGENTS.md",
            ".omp/agent/config.yml",
            ".omp/agent/skills/a/SKILL.md",
            ".config/teumi/config.toml",
            ".claude/commands/ok.md",
        ] {
            assert!(read(d, rel).is_some(), "{rel}");
        }
        let mode = |rel: &str| std::fs::metadata(d.join(rel)).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(".claude/skills/release/run.sh"), 0o700);
        assert_eq!(mode(".claude/CLAUDE.md"), 0o600);
        assert_eq!(mode(".claude/skills"), 0o700);
        for rel in [
            ".claude/.credentials.json",
            ".claude/laelaps/oauth-token",
            ".claude.json",
            ".claude/projects/x/s.jsonl",
            ".codex/auth.json",
            ".codex/AGENTS2.md",
            ".omp/agent/agent.db",
            ".omp/agent/models.yml",
            ".config/teumi/env",
            ".config/teumi/mcp-trust.json",
            ".teumi/auth/openai.json",
            ".teumi/memory/m.md",
            ".claude/commands/leak.md",
            ".claude/commands/creds.md",
        ] {
            assert!(std::fs::symlink_metadata(d.join(rel)).is_err(), "{rel}");
        }
    }

    #[test]
    fn only_mcp_servers_without_a_credential_are_taken_from_claude_json() {
        let config = json!({
            "oauthAccount": { "emailAddress": "pat@example.com" },
            "projects": { "/workspace/a": { "mcpServers": { "p": { "command": "x" } } } },
            "mcpServers": {
                "docs": { "type": "stdio", "command": "npx", "args": ["-y", "docs-mcp"], "env": {} },
                "web": { "type": "http", "url": "https://mcp.example.com/mcp" },
                "gh": { "command": "npx", "args": ["gh-mcp"], "env": { "GITHUB_TOKEN": "x" } },
                "env-plain": { "command": "x", "env": { "LOG_LEVEL": "debug" } },
                "hdr": { "type": "http", "url": "https://h.example.com", "headers": { "X": "y" } },
                "flag": { "command": "x", "args": ["--api-key", "abc"] },
                "flag-eq": { "command": "x", "args": ["--token=abc"] },
                "query": { "type": "sse", "url": "https://q.example.com/sse?key=abc" },
                "shaped": { "command": "x", "args": [FAKE_PAT] },
                "auth": { "type": "http", "url": "https://a.example.com", "auth": {} }
            }
        });
        let (kept, left) = mcp_servers(config.to_string().as_bytes()).unwrap();
        assert_eq!(
            kept.keys().map(String::as_str).collect::<Vec<_>>(),
            ["docs", "web"]
        );
        assert_eq!(left, 8);
        let out = filtered(Kind::ClaudeMcp, config.to_string().as_bytes()).unwrap();
        let out: Value = serde_json::from_slice(&out).unwrap();
        assert_eq!(
            out.as_object().unwrap().keys().collect::<Vec<_>>(),
            ["mcpServers"]
        );
        // Nothing to copy, or not a config at all.
        assert!(filtered(Kind::ClaudeMcp, br#"{"oauthAccount":{}}"#).is_none());
        assert!(
            filtered(
                Kind::ClaudeMcp,
                br#"{"mcpServers":{"gh":{"env":{"T":"x"}}}}"#
            )
            .is_none()
        );
        assert!(filtered(Kind::ClaudeMcp, b"not json").is_none());
    }

    #[test]
    fn mcp_servers_are_added_to_the_new_workspaces_claude_json_and_nothing_else_changes() {
        let src = tempfile::tempdir().unwrap();
        let home = src.path().join("home");
        put(
            &home,
            ".claude/.claude.json",
            &json!({
                "oauthAccount": { "emailAddress": "source@example.com" },
                "userID": "source",
                "mcpServers": {
                    "docs": { "command": "npx", "args": ["source-docs"] },
                    "linear": { "type": "http", "url": "https://mcp.linear.app/mcp" },
                    "gh": { "command": "npx", "env": { "GITHUB_TOKEN": "x" } }
                }
            })
            .to_string(),
        );
        let staged = src.path().join("staged");
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let args = |verb: &str, dir: &Path| vec![verb.to_owned(), dir.display().to_string()];
        assert_eq!(
            run_in(&home, &args("export", &staged), &mut out, &mut err),
            0
        );
        let counts: Value = serde_json::from_slice(&out).unwrap();
        assert_eq!(counts, json!({ "files": 1, "skipped": 1 }));
        let staged_json: Value =
            serde_json::from_str(&read(&staged, ".claude/.claude.json").unwrap()).unwrap();
        assert!(staged_json.get("oauthAccount").is_none());
        assert!(staged_json.get("userID").is_none());

        let dst = tempfile::tempdir().unwrap();
        put(
            dst.path(),
            ".claude/.claude.json",
            &json!({
                "oauthAccount": { "emailAddress": "own@example.com" },
                "mcpServers": { "docs": { "command": "own-docs" } }
            })
            .to_string(),
        );
        let (mut out, mut err) = (Vec::new(), Vec::new());
        assert_eq!(
            run_in(dst.path(), &args("import", &staged), &mut out, &mut err),
            0
        );
        let merged: Value =
            serde_json::from_str(&read(dst.path(), ".claude/.claude.json").unwrap()).unwrap();
        assert_eq!(
            merged,
            json!({
                "oauthAccount": { "emailAddress": "own@example.com" },
                "mcpServers": {
                    "docs": { "command": "own-docs" },
                    "linear": { "type": "http", "url": "https://mcp.linear.app/mcp" }
                }
            })
        );
        // An asleep source: the same, from its sleep backup of ~/.claude.
        let backup = tempfile::tempdir().unwrap();
        std::fs::copy(
            home.join(".claude/.claude.json"),
            backup.path().join(".claude.json"),
        )
        .unwrap();
        let fresh = tempfile::tempdir().unwrap();
        let (mut out, mut err) = (Vec::new(), Vec::new());
        assert_eq!(
            run_in(
                fresh.path(),
                &args("import-claude", backup.path()),
                &mut out,
                &mut err
            ),
            0
        );
        let fresh_json: Value =
            serde_json::from_str(&read(fresh.path(), ".claude/.claude.json").unwrap()).unwrap();
        assert_eq!(
            fresh_json["mcpServers"]
                .as_object()
                .unwrap()
                .keys()
                .collect::<Vec<_>>(),
            ["docs", "linear"]
        );
        assert!(fresh_json.get("oauthAccount").is_none());
    }

    #[test]
    fn a_claude_json_that_is_not_an_object_is_left_as_it_is() {
        let staged = tempfile::tempdir().unwrap();
        put(
            staged.path(),
            ".claude/.claude.json",
            r#"{"mcpServers":{"docs":{"command":"x"}}}"#,
        );
        let dst = tempfile::tempdir().unwrap();
        put(dst.path(), ".claude/.claude.json", "[1, 2]");
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let args = vec!["import".to_owned(), staged.path().display().to_string()];
        assert_eq!(run_in(dst.path(), &args, &mut out, &mut err), 0);
        assert_eq!(
            read(dst.path(), ".claude/.claude.json").as_deref(),
            Some("[1, 2]")
        );
    }

    #[test]
    fn import_claude_reads_a_config_dir_backup_and_takes_its_settings_alone() {
        let backup = tempfile::tempdir().unwrap();
        let b = backup.path();
        put(b, "settings.json", r#"{"model":"sonnet"}"#);
        put(b, "agents/reviewer.md", "review\n");
        put(b, ".credentials.json", "{}");
        put(b, "laelaps/oauth-token", "fake");
        let dst = tempfile::tempdir().unwrap();
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let args = vec!["import-claude".to_owned(), b.display().to_string()];
        assert_eq!(run_in(dst.path(), &args, &mut out, &mut err), 0);
        assert_eq!(
            serde_json::from_slice::<Value>(&out).unwrap(),
            json!({ "files": 2, "skipped": 0 })
        );
        assert!(read(dst.path(), ".claude/agents/reviewer.md").is_some());
        assert!(read(dst.path(), ".claude/.credentials.json").is_none());
        assert!(read(dst.path(), ".claude/laelaps/oauth-token").is_none());
    }

    #[test]
    fn nothing_is_written_through_a_symlink_in_the_destination() {
        let staged = tempfile::tempdir().unwrap();
        put(staged.path(), ".claude/CLAUDE.md", "hi\n");
        let dst = tempfile::tempdir().unwrap();
        let elsewhere = tempfile::tempdir().unwrap();
        std::os::unix::fs::symlink(elsewhere.path(), dst.path().join(".claude")).unwrap();
        let counts = copy(staged.path(), dst.path(), None, false).unwrap();
        assert_eq!((counts.files, counts.skipped), (0, 1));
        assert!(read(elsewhere.path(), "CLAUDE.md").is_none());
    }

    #[test]
    fn usage_errors_name_no_path() {
        let (mut out, mut err) = (Vec::new(), Vec::new());
        assert_eq!(
            run_in(Path::new("/nonexistent"), &[], &mut out, &mut err),
            BAD_INPUT
        );
        assert_eq!(
            run_in(
                Path::new("/nonexistent"),
                &["delete".into(), "/tmp/x".into()],
                &mut out,
                &mut err
            ),
            BAD_INPUT
        );
        assert!(out.is_empty());
    }
}
