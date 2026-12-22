//! Borrowed ChatGPT sign-ins (M4-009b, docs/ops/agents-in-workspaces.md): a cloud workspace made
//! with `login_from` borrows the source workspace's Codex sign-in, the one ChatGPT session Codex,
//! oh-my-pi and Teumi in the copy all use.
//!
//! OpenAI's refresh tokens rotate on every use, so copies never hold the real one. The source's
//! `sm openai-borrow export` writes the copy's files with the refresh token replaced by a
//! placeholder that names the source ([`placeholder`]); when an agent in the copy refreshes, the
//! copy's outbound handler sends the request to the source's Workspace DO, which alone refreshes
//! against OpenAI with the real token (`sm openai-borrow token` reads it, `sm openai-borrow store`
//! writes the rotated tokens back) and answers with the placeholder again.
//!
//! The subcommands (`sm openai-borrow <verb>`), run by the Workspace DO as root inside a
//! container, never print a token except `token`, whose output goes to the source's own DO:
//!
//! - `check`: whether `$CODEX_HOME/auth.json` holds a ChatGPT sign-in with a real refresh token
//!   (exit 0) or not ([`NO_SIGN_IN`]);
//! - `export --source <workspace id> <dir>`: in the source, the copy's three files in `<dir>`
//!   (0600): Codex's `auth.json`, Teumi's `openai.json`, and oh-my-pi's CLIProxyAPI-style import
//!   file, each with the placeholder for the refresh token;
//! - `import <dir>`: in the copy, installs them for the `harness` user (0600) and imports the
//!   last into omp's credential store with `omp auth-broker import`, run as `harness`;
//! - `token`: in the source, prints the real refresh token alone (for the DO's refresh);
//! - `store`: in the source, merges a refresh answer (`SM_OPENAI_REFRESH`) into `auth.json`,
//!   atomically, keeping the file's owner and mode 0600.

use std::io::Write;
use std::path::{Path, PathBuf};

use serde_json::{Map, Value, json};

/// Codex's home for the `harness` user, where `codex login` keeps `auth.json`.
pub const CODEX_HOME: &str = crate::harness::HARNESS_CODEX_HOME;
/// The `harness` user's home.
pub const HARNESS_HOME: &str = "/home/harness";
/// What every placeholder refresh token starts with. Obviously not a token.
pub const PLACEHOLDER_PREFIX: &str = "laelaps-borrowed:";
/// The variable `store` reads OpenAI's refresh answer from.
pub const REFRESH_ENV: &str = "SM_OPENAI_REFRESH";
/// The export's files.
pub const EXPORT_CODEX: &str = "codex-auth.json";
pub const EXPORT_TEUMI: &str = "teumi-openai.json";
pub const EXPORT_OMP: &str = "omp-codex.json";
/// Exit code: no ChatGPT sign-in to export or refresh.
pub const NO_SIGN_IN: i32 = 3;
/// Exit code: a bad argument or input.
pub const BAD_INPUT: i32 = 2;

const USAGE: &str = "usage: laelaps openai-borrow check | export --source <workspace id> <dir> | \
import <dir> | token | store";

/// The placeholder refresh token of a copy that borrows `source`'s sign-in.
pub fn placeholder(source: &str) -> String {
    format!("{PLACEHOLDER_PREFIX}{source}")
}

/// Whether `token` is a placeholder (of any source).
pub fn is_placeholder(token: &str) -> bool {
    token.starts_with(PLACEHOLDER_PREFIX)
}

/// A workspace id as the hub makes them.
pub fn valid_source(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'))
}

/// Why a file holds no sign-in to borrow. Names no value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refused {
    /// No `auth.json`, or not JSON.
    Missing,
    /// Another kind of sign-in (an API key, a personal access token, ...).
    NotChatgpt,
    /// No access or refresh token.
    NoTokens,
    /// Its refresh token is itself a placeholder: this workspace borrows its sign-in.
    Borrowed,
}

impl Refused {
    pub fn message(self) -> &'static str {
        match self {
            Refused::Missing => "no Codex sign-in (auth.json) in this workspace",
            Refused::NotChatgpt => "the Codex sign-in here is not a ChatGPT sign-in",
            Refused::NoTokens => "the Codex sign-in here has no tokens",
            Refused::Borrowed => {
                "this workspace borrows its ChatGPT sign-in from another; borrow from that one"
            }
        }
    }
}

fn text<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value
        .get(key)
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
}

/// The mode Codex resolves an `auth.json` to (codex-rs login/src/auth/manager.rs
/// `resolved_mode`, rust-v0.179.0): `auth_mode` if set, else by which credential is there.
fn is_chatgpt(auth: &Value) -> bool {
    match auth.get("auth_mode").and_then(Value::as_str) {
        Some(mode) => mode == "chatgpt",
        None => {
            [
                "personal_access_token",
                "bedrock_api_key",
                "bedrock_access_keys",
            ]
            .iter()
            .all(|k| auth.get(*k).is_none_or(Value::is_null))
                && auth.get("OPENAI_API_KEY").is_none_or(Value::is_null)
        }
    }
}

/// The real refresh token of a ChatGPT `auth.json`, if it holds one this workspace may lend.
pub fn real_refresh_token(auth: &Value) -> Result<&str, Refused> {
    if !is_chatgpt(auth) {
        return Err(Refused::NotChatgpt);
    }
    let tokens = auth.get("tokens").ok_or(Refused::NoTokens)?;
    let refresh = text(tokens, "refresh_token").ok_or(Refused::NoTokens)?;
    text(tokens, "access_token").ok_or(Refused::NoTokens)?;
    if is_placeholder(refresh) {
        return Err(Refused::Borrowed);
    }
    Ok(refresh)
}

/// A JWT's claims (its middle part), unverified.
pub fn jwt_claims(jwt: &str) -> Option<Value> {
    use base64::Engine as _;
    let payload = jwt.split('.').nth(1)?;
    let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(payload.trim_end_matches('='))
        .ok()?;
    serde_json::from_slice(&bytes).ok()
}

/// A JWT's `exp` (seconds since the epoch), unverified.
pub fn jwt_exp(jwt: &str) -> Option<u64> {
    jwt_claims(jwt)?.get("exp")?.as_u64()
}

/// The ChatGPT account id: `tokens.account_id`, else the id token's claim (as Codex and Teumi
/// read it: `https://api.openai.com/auth`.`chatgpt_account_id`, or a top-level one).
fn account_id(tokens: &Value) -> Option<String> {
    if let Some(id) = text(tokens, "account_id") {
        return Some(id.to_owned());
    }
    let claims = jwt_claims(text(tokens, "id_token")?)?;
    claims
        .get("https://api.openai.com/auth")
        .and_then(|auth| text(auth, "chatgpt_account_id"))
        .or_else(|| text(&claims, "chatgpt_account_id"))
        .map(str::to_owned)
}

/// `secs` since the epoch as RFC 3339 UTC (`2026-12-22T10:00:00Z`).
pub fn rfc3339(secs: u64) -> String {
    let days = i64::try_from(secs / 86_400).unwrap_or(i64::MAX / 2);
    let rem = secs % 86_400;
    // Howard Hinnant's civil_from_days.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        rem / 3_600,
        rem % 3_600 / 60,
        rem % 60
    )
}

/// The copy's files. No `Debug`: they hold the access and id tokens.
pub struct Export {
    /// Codex's `auth.json`.
    pub codex: String,
    /// Teumi's `openai.json`, when the account id is known (Teumi needs it).
    pub teumi: Option<String>,
    /// oh-my-pi's import file (CLIProxyAPI's JSON, `type: codex`).
    pub omp: String,
}

/// The copy's files for a source `auth.json`: only the active ChatGPT session (no saved other
/// sessions, no API key or other credential), its refresh token replaced by
/// [`placeholder`]`(source)` everywhere, and `last_refresh` now so nothing refreshes at start.
pub fn export(auth: &Value, source: &str, now_secs: u64) -> Result<Export, Refused> {
    real_refresh_token(auth)?;
    let tokens = auth.get("tokens").ok_or(Refused::NoTokens)?;
    let stand_in = placeholder(source);
    let now = rfc3339(now_secs);
    // Codex: the session's own fields, the refresh token swapped.
    let mut borrowed = Map::new();
    for key in [
        "id_token",
        "access_token",
        "account_id",
        "oauth_provenance",
        "login_owner_id",
    ] {
        if let Some(v) = tokens.get(key).filter(|v| !v.is_null()) {
            borrowed.insert(key.to_owned(), v.clone());
        }
    }
    borrowed.insert("refresh_token".to_owned(), Value::String(stand_in.clone()));
    let codex = json!({
        "auth_mode": "chatgpt",
        "OPENAI_API_KEY": null,
        "tokens": Value::Object(borrowed),
        "last_refresh": now,
    });
    let access = text(tokens, "access_token").ok_or(Refused::NoTokens)?;
    let account = account_id(tokens);
    // Teumi: its own store's shape (teumi-core auth.rs `chatgpt::save_at`, Teumi 0.1.8).
    let teumi = account.as_ref().map(|account| {
        json!({
            "access_token": access,
            "refresh_token": stand_in,
            "account_id": account,
            "saved_at": now,
        })
    });
    // omp: `omp auth-broker import` reads CLIProxyAPI's JSON (pi-coding-agent 19.6.1
    // cli/auth-broker-cli.ts `loadImportPlan`): `expired` is when the access token ends.
    let mut omp = json!({
        "type": "codex",
        "access_token": access,
        "refresh_token": stand_in,
        "expired": rfc3339(jwt_exp(access).unwrap_or(now_secs)),
        "last_refresh": now,
    });
    if let Some(id_token) = text(tokens, "id_token") {
        omp["id_token"] = Value::String(id_token.to_owned());
    }
    if let Some(account) = &account {
        omp["account_id"] = Value::String(account.clone());
    }
    if let Some(email) = text(tokens, "id_token")
        .and_then(jwt_claims)
        .and_then(|c| text(&c, "email").map(str::to_owned))
    {
        omp["email"] = Value::String(email);
    }
    Ok(Export {
        codex: pretty(&codex),
        teumi: teumi.as_ref().map(pretty),
        omp: pretty(&omp),
    })
}

fn pretty(value: &Value) -> String {
    serde_json::to_string_pretty(value).unwrap_or_default()
}

/// Merges OpenAI's refresh answer into the source's `auth.json`, as Codex does
/// (codex-rs `persist_rotation`): the access token, the id token and the refresh token when the
/// answer has them, and `last_refresh` now. Refuses an answer without an access token, or with a
/// placeholder for a refresh token.
pub fn merge_refresh(auth: &mut Value, answer: &Value, now_secs: u64) -> Result<(), &'static str> {
    real_refresh_token(auth).map_err(Refused::message)?;
    let access = text(answer, "access_token").ok_or("the refresh answer has no access token")?;
    let refresh = text(answer, "refresh_token");
    if refresh.is_some_and(is_placeholder) {
        return Err("the refresh answer holds a placeholder");
    }
    let tokens = auth
        .get_mut("tokens")
        .and_then(Value::as_object_mut)
        .ok_or("auth.json has no tokens")?;
    tokens.insert("access_token".to_owned(), Value::String(access.to_owned()));
    if let Some(id) = text(answer, "id_token") {
        tokens.insert("id_token".to_owned(), Value::String(id.to_owned()));
    }
    if let Some(refresh) = refresh {
        tokens.insert(
            "refresh_token".to_owned(),
            Value::String(refresh.to_owned()),
        );
    }
    auth["last_refresh"] = Value::String(rfc3339(now_secs));
    Ok(())
}

/// Writes `contents` to `path` atomically (a 0600 temporary file in the same directory, then a
/// rename), owned by `owner` (uid, gid) when given.
pub fn write_private(
    path: &Path,
    contents: &str,
    owner: Option<(u32, u32)>,
) -> std::io::Result<()> {
    use std::os::unix::fs::OpenOptionsExt;
    let dir = path
        .parent()
        .ok_or_else(|| std::io::Error::other("the path has no directory"))?;
    let name = path
        .file_name()
        .ok_or_else(|| std::io::Error::other("the path has no file name"))?;
    let tmp = dir.join(format!(
        ".{}.laelaps-{}.tmp",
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
        file.write_all(contents.as_bytes())?;
        file.sync_all()?;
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

/// Makes `dir` (and missing parents up to an existing one) mode 0700 owned by `owner`.
fn private_dir(dir: &Path, owner: (u32, u32)) -> std::io::Result<()> {
    use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
    if dir.is_dir() {
        return Ok(());
    }
    if let Some(parent) = dir.parent() {
        private_dir(parent, owner)?;
    }
    std::fs::DirBuilder::new().mode(0o700).create(dir)?;
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
    std::os::unix::fs::chown(dir, Some(owner.0), Some(owner.1))
}

fn owner_of(path: &Path) -> std::io::Result<(u32, u32)> {
    use std::os::unix::fs::MetadataExt;
    let meta = std::fs::metadata(path)?;
    Ok((meta.uid(), meta.gid()))
}

/// Where the subcommands read and write (tests use a temporary directory).
#[derive(Debug, Clone)]
pub struct Layout {
    /// Codex's home (`auth.json` in it).
    pub codex_home: PathBuf,
    /// The `harness` user's home: its owner owns what `import` writes; Teumi's store and omp's
    /// import file are under it.
    pub home: PathBuf,
}

impl Layout {
    /// The workspace's: `CODEX_HOME` if set, else [`CODEX_HOME`]; home [`HARNESS_HOME`].
    pub fn workspace() -> Self {
        let codex_home = std::env::var_os("CODEX_HOME")
            .filter(|v| !v.is_empty())
            .map_or_else(|| PathBuf::from(CODEX_HOME), PathBuf::from);
        Layout {
            codex_home,
            home: PathBuf::from(HARNESS_HOME),
        }
    }

    pub fn auth_file(&self) -> PathBuf {
        self.codex_home.join("auth.json")
    }

    /// Teumi's ChatGPT store (teumi-core auth.rs `chatgpt::token_file`).
    pub fn teumi_file(&self) -> PathBuf {
        self.home.join(".teumi").join("auth").join("openai.json")
    }

    /// Where `import` puts omp's import file for omp to read as `harness`, then deletes it.
    pub fn omp_import_file(&self) -> PathBuf {
        self.home
            .join(".omp")
            .join(format!(".laelaps-borrowed-{}.json", std::process::id()))
    }

    fn read_auth(&self) -> Result<Value, Refused> {
        let text = std::fs::read_to_string(self.auth_file()).map_err(|_| Refused::Missing)?;
        serde_json::from_str(&text).map_err(|_| Refused::Missing)
    }
}

/// `check`: 0 when there is a sign-in to lend, else [`NO_SIGN_IN`] with why on stderr.
pub fn check(layout: &Layout, err: &mut impl Write) -> i32 {
    match layout
        .read_auth()
        .and_then(|a| real_refresh_token(&a).map(|_| ()))
    {
        Ok(()) => 0,
        Err(why) => {
            let _ = writeln!(err, "{}", why.message());
            NO_SIGN_IN
        }
    }
}

/// `export --source <id> <dir>`: writes the copy's files into `dir` (which must exist), 0600.
pub fn export_to(
    layout: &Layout,
    source: &str,
    dir: &Path,
    now_secs: u64,
    err: &mut impl Write,
) -> i32 {
    if !valid_source(source) {
        let _ = writeln!(err, "--source must be a workspace id");
        return BAD_INPUT;
    }
    let auth = match layout.read_auth() {
        Ok(auth) => auth,
        Err(why) => {
            let _ = writeln!(err, "{}", why.message());
            return NO_SIGN_IN;
        }
    };
    let files = match export(&auth, source, now_secs) {
        Ok(files) => files,
        Err(why) => {
            let _ = writeln!(err, "{}", why.message());
            return NO_SIGN_IN;
        }
    };
    let mut out = vec![(EXPORT_CODEX, files.codex), (EXPORT_OMP, files.omp)];
    if let Some(teumi) = files.teumi {
        out.push((EXPORT_TEUMI, teumi));
    }
    for (name, contents) in out {
        if let Err(e) = write_private(&dir.join(name), &contents, None) {
            let _ = writeln!(err, "writing {name}: {}", e.kind());
            return 1;
        }
    }
    0
}

/// How `import` runs omp's own import, as `harness` (tests pass a fake).
pub trait OmpImport {
    /// Runs `omp auth-broker import <file>`; its exit code, or `None` when omp is not there.
    fn import(&self, file: &Path) -> Option<i32>;
}

/// The real one: `sudo -n -H -u harness -- omp auth-broker import <file>`, with no broker
/// variables (so it writes omp's local store) and its output dropped (it names the account).
pub struct SudoOmp;

impl OmpImport for SudoOmp {
    fn import(&self, file: &Path) -> Option<i32> {
        let status = std::process::Command::new("sudo")
            .args(["-n", "-H", "-u", crate::host::HARNESS_USER, "--"])
            .args(["omp", "auth-broker", "import"])
            .arg(file)
            .env_remove("OMP_AUTH_BROKER_URL")
            .env_remove("OMP_AUTH_BROKER_TOKEN")
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .ok()?;
        Some(status.code().unwrap_or(1))
    }
}

/// `import <dir>`: installs the borrowed files for the owner of `layout.home` (the `harness`
/// user), 0600 in 0700 directories: Codex's `auth.json`, Teumi's `openai.json` when exported,
/// and omp's credential through `omp auth-broker import` (its file deleted after). An omp that
/// fails to import is reported on stderr and does not fail the import: Codex and Teumi still
/// work. Every file must still hold a placeholder, never a real refresh token.
pub fn import_from(layout: &Layout, dir: &Path, omp: &impl OmpImport, err: &mut impl Write) -> i32 {
    let owner = match owner_of(&layout.home) {
        Ok(owner) => owner,
        Err(e) => {
            let _ = writeln!(err, "the harness home: {}", e.kind());
            return 1;
        }
    };
    let read = |name: &str| std::fs::read_to_string(dir.join(name)).ok();
    let Some(codex) = read(EXPORT_CODEX) else {
        let _ = writeln!(err, "the export has no {EXPORT_CODEX}");
        return BAD_INPUT;
    };
    // Never install a real refresh token in a copy.
    let borrowed = |text: &str, pointer: &str| {
        serde_json::from_str::<Value>(text)
            .ok()
            .and_then(|v| {
                v.pointer(pointer)
                    .and_then(Value::as_str)
                    .map(is_placeholder)
            })
            .unwrap_or(false)
    };
    if !borrowed(&codex, "/tokens/refresh_token") {
        let _ = writeln!(err, "{EXPORT_CODEX} does not hold a placeholder");
        return BAD_INPUT;
    }
    let teumi = read(EXPORT_TEUMI);
    let omp_file = read(EXPORT_OMP);
    if teumi
        .as_deref()
        .is_some_and(|t| !borrowed(t, "/refresh_token"))
        || omp_file
            .as_deref()
            .is_some_and(|t| !borrowed(t, "/refresh_token"))
    {
        let _ = writeln!(err, "an exported file does not hold a placeholder");
        return BAD_INPUT;
    }
    let install = |path: &Path, contents: &str| -> std::io::Result<()> {
        if let Some(parent) = path.parent() {
            private_dir(parent, owner)?;
        }
        write_private(path, contents, Some(owner))
    };
    if let Err(e) = install(&layout.auth_file(), &codex) {
        let _ = writeln!(err, "installing Codex's auth.json: {}", e.kind());
        return 1;
    }
    if let Some(teumi) = &teumi
        && let Err(e) = install(&layout.teumi_file(), teumi)
    {
        let _ = writeln!(err, "installing Teumi's openai.json: {}", e.kind());
        return 1;
    }
    if let Some(omp_text) = &omp_file {
        let file = layout.omp_import_file();
        match install(&file, omp_text) {
            Ok(()) => match omp.import(&file) {
                Some(0) => {}
                Some(code) => {
                    let _ = writeln!(err, "omp auth-broker import exited {code}");
                }
                None => {
                    let _ = writeln!(err, "omp is not installed; skipped");
                }
            },
            Err(e) => {
                let _ = writeln!(err, "staging omp's import file: {}", e.kind());
            }
        }
        let _ = std::fs::remove_file(&file);
    }
    0
}

/// `token`: the real refresh token alone on stdout (for the source's own Workspace DO).
pub fn token(layout: &Layout, out: &mut impl Write, err: &mut impl Write) -> i32 {
    let auth = match layout.read_auth() {
        Ok(auth) => auth,
        Err(why) => {
            let _ = writeln!(err, "{}", why.message());
            return NO_SIGN_IN;
        }
    };
    match real_refresh_token(&auth) {
        Ok(token) => {
            let _ = out.write_all(token.as_bytes());
            0
        }
        Err(why) => {
            let _ = writeln!(err, "{}", why.message());
            NO_SIGN_IN
        }
    }
}

/// `store`: merges the refresh answer in `answer` (OpenAI's JSON) into `auth.json`, atomically,
/// keeping the file's owner, mode 0600.
pub fn store(layout: &Layout, answer: &str, now_secs: u64, err: &mut impl Write) -> i32 {
    let Ok(answer) = serde_json::from_str::<Value>(answer) else {
        let _ = writeln!(err, "{REFRESH_ENV} is not JSON");
        return BAD_INPUT;
    };
    let mut auth = match layout.read_auth() {
        Ok(auth) => auth,
        Err(why) => {
            let _ = writeln!(err, "{}", why.message());
            return NO_SIGN_IN;
        }
    };
    if let Err(why) = merge_refresh(&mut auth, &answer, now_secs) {
        let _ = writeln!(err, "{why}");
        return BAD_INPUT;
    }
    let path = layout.auth_file();
    let owner = owner_of(&path).ok();
    match write_private(&path, &pretty(&auth), owner) {
        Ok(()) => 0,
        Err(e) => {
            let _ = writeln!(err, "writing auth.json: {}", e.kind());
            1
        }
    }
}

fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// `sm openai-borrow <verb> ...`: the exit code.
pub fn run(args: &[String]) -> i32 {
    let layout = Layout::workspace();
    let mut err = std::io::stderr().lock();
    match args {
        [verb] if verb == "check" => check(&layout, &mut err),
        [verb, flag, source, dir] if verb == "export" && flag == "--source" => {
            export_to(&layout, source, Path::new(dir), now_secs(), &mut err)
        }
        [verb, dir] if verb == "import" => import_from(&layout, Path::new(dir), &SudoOmp, &mut err),
        [verb] if verb == "token" => token(&layout, &mut std::io::stdout().lock(), &mut err),
        [verb] if verb == "store" => {
            let answer = std::env::var(REFRESH_ENV).unwrap_or_default();
            store(&layout, &answer, now_secs(), &mut err)
        }
        _ => {
            let _ = writeln!(err, "{USAGE}");
            BAD_INPUT
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::Engine as _;

    // Fake tokens only: obviously not real.
    const REAL_RT: &str = "rt_fake_real_refresh_token_for_tests_only";

    fn jwt(claims: Value) -> String {
        let enc = base64::engine::general_purpose::URL_SAFE_NO_PAD;
        format!(
            "{}.{}.sig",
            enc.encode(br#"{"alg":"none"}"#),
            enc.encode(claims.to_string())
        )
    }

    fn source_auth() -> Value {
        json!({
            "auth_mode": "chatgpt",
            "OPENAI_API_KEY": null,
            "tokens": {
                "id_token": jwt(json!({"email": "owner@example.test",
                    "https://api.openai.com/auth": {"chatgpt_account_id": "acct_fake"}})),
                "access_token": jwt(json!({"exp": 1_800_000_000u64})),
                "refresh_token": REAL_RT,
                "account_id": "acct_fake",
                "oauth_provenance": {"issuer": "https://auth.openai.com", "client_id": "app_fake"},
            },
            "last_refresh": "2026-12-01T00:00:00Z",
            "other_sessions": [{"tokens": {"refresh_token": "rt_fake_other_session"}}],
            "personal_access_token": null,
        })
    }

    #[test]
    fn rfc3339_matches_known_dates() {
        assert_eq!(rfc3339(0), "1970-01-01T00:00:00Z");
        assert_eq!(rfc3339(951_782_400), "2000-02-29T00:00:00Z");
        assert_eq!(rfc3339(1_798_000_000), "2026-12-23T04:26:40Z");
    }

    #[test]
    fn export_never_carries_the_real_refresh_token() {
        let files = export(&source_auth(), "ws_src", 1_798_000_000).expect("export");
        for text in [
            &files.codex,
            &files.omp,
            files.teumi.as_ref().expect("teumi"),
        ] {
            assert!(!text.contains(REAL_RT), "{text}");
            assert!(!text.contains("rt_fake_other_session"));
            assert!(text.contains("laelaps-borrowed:ws_src"));
        }
        let codex: Value = serde_json::from_str(&files.codex).unwrap();
        assert_eq!(codex["auth_mode"], "chatgpt");
        assert_eq!(codex["tokens"]["refresh_token"], "laelaps-borrowed:ws_src");
        assert_eq!(codex["tokens"]["account_id"], "acct_fake");
        assert_eq!(codex["tokens"]["oauth_provenance"]["client_id"], "app_fake");
        // last_refresh now: nothing refreshes at start on its account.
        assert_eq!(codex["last_refresh"], "2026-12-23T04:26:40Z");
        assert!(codex.get("other_sessions").is_none());
        let teumi: Value = serde_json::from_str(files.teumi.as_ref().unwrap()).unwrap();
        assert_eq!(teumi["account_id"], "acct_fake");
        assert_eq!(teumi["refresh_token"], "laelaps-borrowed:ws_src");
        let omp: Value = serde_json::from_str(&files.omp).unwrap();
        assert_eq!(omp["type"], "codex");
        assert_eq!(omp["expired"], rfc3339(1_800_000_000));
        assert_eq!(omp["email"], "owner@example.test");
    }

    #[test]
    fn only_a_chatgpt_sign_in_with_a_real_token_is_lent() {
        let mut api = source_auth();
        api["auth_mode"] = json!("apikey");
        assert_eq!(real_refresh_token(&api), Err(Refused::NotChatgpt));
        let mut implicit = source_auth();
        implicit.as_object_mut().unwrap().remove("auth_mode");
        assert_eq!(real_refresh_token(&implicit), Ok(REAL_RT));
        implicit["OPENAI_API_KEY"] = json!("sk-fake");
        assert_eq!(real_refresh_token(&implicit), Err(Refused::NotChatgpt));
        let mut borrowed = source_auth();
        borrowed["tokens"]["refresh_token"] = json!(placeholder("ws_other"));
        assert_eq!(real_refresh_token(&borrowed), Err(Refused::Borrowed));
        assert!(export(&borrowed, "ws_src", 0).is_err());
        let mut empty = source_auth();
        empty["tokens"]["access_token"] = json!("");
        assert_eq!(real_refresh_token(&empty), Err(Refused::NoTokens));
        assert!(!valid_source("ws src") && !valid_source("") && valid_source("ws_A.1-b"));
    }

    #[test]
    fn merge_refresh_rotates_like_codex_and_refuses_a_placeholder() {
        let mut auth = source_auth();
        let answer = json!({"access_token": "at_new", "refresh_token": "rt_fake_rotated",
            "id_token": "id_new", "expires_in": 3600});
        merge_refresh(&mut auth, &answer, 1_798_000_000).expect("merge");
        assert_eq!(auth["tokens"]["access_token"], "at_new");
        assert_eq!(auth["tokens"]["refresh_token"], "rt_fake_rotated");
        assert_eq!(auth["tokens"]["id_token"], "id_new");
        assert_eq!(auth["tokens"]["account_id"], "acct_fake");
        assert_eq!(auth["last_refresh"], "2026-12-23T04:26:40Z");
        let mut keep = source_auth();
        merge_refresh(&mut keep, &json!({"access_token": "at_2"}), 0).expect("merge");
        assert_eq!(keep["tokens"]["refresh_token"], REAL_RT);
        let mut bad = source_auth();
        assert!(
            merge_refresh(
                &mut bad,
                &json!({"access_token": "a", "refresh_token": placeholder("x")}),
                0
            )
            .is_err()
        );
        assert!(merge_refresh(&mut bad, &json!({"refresh_token": "r"}), 0).is_err());
        assert_eq!(bad["tokens"]["refresh_token"], REAL_RT);
    }

    struct FakeOmp(std::cell::RefCell<Vec<String>>, Option<i32>);
    impl OmpImport for FakeOmp {
        fn import(&self, file: &Path) -> Option<i32> {
            self.0
                .borrow_mut()
                .push(std::fs::read_to_string(file).unwrap_or_default());
            self.1
        }
    }

    fn layout(root: &Path) -> Layout {
        Layout {
            codex_home: root.join("home/.codex"),
            home: root.join("home"),
        }
    }

    #[test]
    fn export_then_import_round_trip_on_disk() {
        use std::os::unix::fs::PermissionsExt;
        let src = tempfile::tempdir().unwrap();
        let src_layout = layout(src.path());
        std::fs::create_dir_all(&src_layout.codex_home).unwrap();
        std::fs::write(src_layout.auth_file(), source_auth().to_string()).unwrap();
        let mut err = Vec::new();
        assert_eq!(check(&src_layout, &mut err), 0);
        let out = src.path().join("export");
        std::fs::create_dir(&out).unwrap();
        assert_eq!(
            export_to(&src_layout, "ws_src", &out, 1_798_000_000, &mut err),
            0
        );
        assert_eq!(
            export_to(&src_layout, "bad id", &out, 0, &mut err),
            BAD_INPUT
        );
        for name in [EXPORT_CODEX, EXPORT_TEUMI, EXPORT_OMP] {
            let meta = std::fs::metadata(out.join(name)).unwrap();
            assert_eq!(meta.permissions().mode() & 0o777, 0o600, "{name}");
            assert!(
                !std::fs::read_to_string(out.join(name))
                    .unwrap()
                    .contains(REAL_RT)
            );
        }
        // The copy: a fresh home.
        let dst = tempfile::tempdir().unwrap();
        let dst_layout = layout(dst.path());
        std::fs::create_dir_all(&dst_layout.home).unwrap();
        let omp = FakeOmp(Default::default(), Some(0));
        assert_eq!(
            import_from(&dst_layout, &out, &omp, &mut err),
            0,
            "{}",
            String::from_utf8_lossy(&err)
        );
        let codex = std::fs::read_to_string(dst_layout.auth_file()).unwrap();
        assert!(codex.contains("laelaps-borrowed:ws_src") && !codex.contains(REAL_RT));
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&dst_layout.auth_file()), 0o600);
        assert_eq!(mode(&dst_layout.codex_home), 0o700);
        assert_eq!(mode(&dst_layout.teumi_file()), 0o600);
        assert_eq!(mode(dst_layout.teumi_file().parent().unwrap()), 0o700);
        let imported = omp.0.borrow();
        assert_eq!(imported.len(), 1);
        assert!(imported[0].contains("\"type\": \"codex\""));
        // omp's import file is gone again.
        let omp_dir = dst_layout.home.join(".omp");
        assert_eq!(std::fs::read_dir(&omp_dir).unwrap().count(), 0);
        // A copy holds nothing to lend.
        assert_eq!(check(&dst_layout, &mut err), NO_SIGN_IN);
        let mut tok = Vec::new();
        assert_eq!(token(&dst_layout, &mut tok, &mut err), NO_SIGN_IN);
        assert!(tok.is_empty());
        // And nothing it printed holds a token.
        let printed = String::from_utf8_lossy(&err);
        assert!(
            !printed.contains(REAL_RT) && !printed.contains("at_"),
            "{printed}"
        );
    }

    #[test]
    fn import_refuses_a_real_refresh_token_and_tolerates_a_failing_omp() {
        let dir = tempfile::tempdir().unwrap();
        let lay = layout(dir.path());
        std::fs::create_dir_all(&lay.home).unwrap();
        let export_dir = dir.path().join("in");
        std::fs::create_dir(&export_dir).unwrap();
        std::fs::write(export_dir.join(EXPORT_CODEX), source_auth().to_string()).unwrap();
        let omp = FakeOmp(Default::default(), Some(1));
        let mut err = Vec::new();
        assert_eq!(import_from(&lay, &export_dir, &omp, &mut err), BAD_INPUT);
        assert!(!lay.auth_file().exists());
        let files = export(&source_auth(), "ws_src", 0).unwrap();
        std::fs::write(export_dir.join(EXPORT_CODEX), &files.codex).unwrap();
        std::fs::write(export_dir.join(EXPORT_OMP), &files.omp).unwrap();
        assert_eq!(import_from(&lay, &export_dir, &omp, &mut err), 0);
        assert!(String::from_utf8_lossy(&err).contains("omp auth-broker import exited 1"));
        assert!(lay.auth_file().exists() && !lay.teumi_file().exists());
    }

    #[test]
    fn token_and_store_in_the_source() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let lay = layout(dir.path());
        std::fs::create_dir_all(&lay.codex_home).unwrap();
        std::fs::write(lay.auth_file(), source_auth().to_string()).unwrap();
        let (mut out, mut err) = (Vec::new(), Vec::new());
        assert_eq!(token(&lay, &mut out, &mut err), 0);
        assert_eq!(out, REAL_RT.as_bytes());
        let answer =
            json!({"access_token": "at_new", "refresh_token": "rt_fake_rotated"}).to_string();
        assert_eq!(store(&lay, &answer, 1_798_000_000, &mut err), 0);
        let saved: Value =
            serde_json::from_str(&std::fs::read_to_string(lay.auth_file()).unwrap()).unwrap();
        assert_eq!(saved["tokens"]["refresh_token"], "rt_fake_rotated");
        assert_eq!(
            saved["other_sessions"][0]["tokens"]["refresh_token"],
            "rt_fake_other_session"
        );
        let mode = std::fs::metadata(lay.auth_file())
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600);
        assert_eq!(store(&lay, "not json", 0, &mut err), BAD_INPUT);
        let ph = json!({"access_token": "a", "refresh_token": placeholder("ws_src")}).to_string();
        assert_eq!(store(&lay, &ph, 0, &mut err), BAD_INPUT);
        assert!(err.is_empty() || !String::from_utf8_lossy(&err).contains("rt_fake"));
        // No temporary file is left behind.
        assert_eq!(std::fs::read_dir(&lay.codex_home).unwrap().count(), 1);
    }

    #[test]
    fn usage_errors_name_no_value() {
        assert_eq!(run(&["nope".to_owned()]), BAD_INPUT);
        assert!(is_placeholder(&placeholder("ws_a")) && !is_placeholder(REAL_RT));
        assert_eq!(jwt_exp(&jwt(json!({"exp": 5}))), Some(5));
        assert_eq!(jwt_exp("not.a.jwt!"), None);
    }
}
