//! Where the machine credential lives: the OS keychain, else a `0600` file.
//!
//! The keychain holds one secret, the JSON of a [`Login`]. When it cannot be used (no keychain
//! on this host, a headless container, a locked store) the same JSON goes to a file created with
//! mode `0600` inside a `0700` directory. `SM_CREDENTIAL_FILE` forces the file and skips the
//! keychain altogether (CI, containers).
//!
//! UX-006c: the Keychain service is `laelaps` and the file lives in `<config>/laelaps/`. What an
//! older `sm` stored (service `sm`, `<config>/sm/`) is still read when the new place is empty, and
//! is copied to the new place the first time it is read. The old copy is kept (the copy is
//! logged); only `sm logout` or a revoke removes it, together with the new one.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, anyhow};
use serde_json::{Value, json};

/// The env var that forces the file store at the given path.
pub const CREDENTIAL_FILE_ENV: &str = "SM_CREDENTIAL_FILE";

/// The Keychain service (UX-006c). The accounts are unchanged.
#[cfg(target_os = "macos")]
const KEYCHAIN_SERVICE: &str = "laelaps";
/// The service an older `sm` used: read as a fallback, never written.
#[cfg(target_os = "macos")]
const LEGACY_KEYCHAIN_SERVICE: &str = "sm";
/// The folder under the config directory (`~/.config/laelaps`), and the one an older `sm` used.
const CONFIG_DIR_NAME: &str = "laelaps";
const LEGACY_CONFIG_DIR_NAME: &str = "sm";
#[cfg(target_os = "macos")]
const KEYCHAIN_USER: &str = "machine-credential";

/// What `sm login` learned: which hub, which machine, and the credential. `Debug` hides the
/// credential.
#[derive(Clone, PartialEq, Eq)]
pub struct Login {
    pub hub: String,
    pub machine_id: String,
    pub credential: String,
}

impl std::fmt::Debug for Login {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Login")
            .field("hub", &self.hub)
            .field("machine_id", &self.machine_id)
            .field("credential", &"..")
            .finish()
    }
}

impl Login {
    fn to_json(&self) -> String {
        json!({
            "hub": self.hub,
            "machine_id": self.machine_id,
            "credential": self.credential,
        })
        .to_string()
    }

    fn from_json(text: &str) -> Result<Self> {
        let value: Value = serde_json::from_str(text).context("stored login is not JSON")?;
        let field = |name: &str| {
            value
                .get(name)
                .and_then(Value::as_str)
                .map(str::to_owned)
                .ok_or_else(|| anyhow!("stored login has no {name}"))
        };
        Ok(Self {
            hub: field("hub")?,
            machine_id: field("machine_id")?,
            credential: field("credential")?,
        })
    }
}

/// An OS secret store holding one secret. [`OsKeychain`] is the real one; tests plug in fakes.
pub trait Keychain: Send + Sync {
    fn get(&self) -> Result<Option<String>>;
    fn set(&self, secret: &str) -> Result<()>;
    /// Deleting what is not there is not an error.
    fn delete(&self) -> Result<()>;
}

/// The macOS Keychain through the `keyring` crate. Other platforms have none, and Linux does not
/// use keyutils (session-scoped, lost at reboot): `CredentialStore::from_env` uses the file there.
#[cfg(target_os = "macos")]
pub struct OsKeychain {
    entry: keyring::Entry,
}

#[cfg(target_os = "macos")]
impl OsKeychain {
    pub fn open() -> Result<Self> {
        Self::open_account(KEYCHAIN_USER)
    }

    /// Another secret of the service (`sm ui login`'s user session, UX-004).
    pub fn open_account(account: &str) -> Result<Self> {
        Self::open_in(KEYCHAIN_SERVICE, account)
    }

    fn open_in(service: &str, account: &str) -> Result<Self> {
        let entry = keyring::Entry::new(service, account)
            .map_err(|error| anyhow!("keychain unavailable: {error}"))?;
        Ok(Self { entry })
    }

    /// `account` in the `laelaps` service with the old `sm` service behind it ([`WithFallback`]).
    pub fn open_with_fallback(account: &str) -> Result<WithFallback> {
        Ok(WithFallback::new(
            Box::new(Self::open_in(KEYCHAIN_SERVICE, account)?),
            Box::new(Self::open_in(LEGACY_KEYCHAIN_SERVICE, account)?),
            format!("Keychain service {LEGACY_KEYCHAIN_SERVICE} to {KEYCHAIN_SERVICE} ({account})"),
        ))
    }
}

#[cfg(target_os = "macos")]
impl Keychain for OsKeychain {
    fn get(&self) -> Result<Option<String>> {
        match self.entry.get_password() {
            Ok(secret) => Ok(Some(secret)),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(error) => Err(anyhow!("keychain read failed: {error}")),
        }
    }

    fn set(&self, secret: &str) -> Result<()> {
        self.entry
            .set_password(secret)
            .map_err(|error| anyhow!("keychain write failed: {error}"))
    }

    fn delete(&self) -> Result<()> {
        match self.entry.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(error) => Err(anyhow!("keychain delete failed: {error}")),
        }
    }
}

/// A secret under its new name with the old one behind it (UX-006c). Reads the new one first;
/// when it is empty, reads the old one and copies it to the new one (the old one is kept, the copy
/// is logged). Writes go to the new one only; a delete removes both.
pub struct WithFallback {
    new: Box<dyn Keychain>,
    old: Box<dyn Keychain>,
    what: String,
}

impl WithFallback {
    /// `what` names the move in the log line ("Keychain service sm to laelaps (…)").
    pub fn new(new: Box<dyn Keychain>, old: Box<dyn Keychain>, what: String) -> Self {
        Self { new, old, what }
    }
}

impl Keychain for WithFallback {
    fn get(&self) -> Result<Option<String>> {
        if let Some(secret) = self.new.get()? {
            return Ok(Some(secret));
        }
        let Some(secret) = self.old.get()? else {
            return Ok(None);
        };
        match self.new.set(&secret) {
            Ok(()) => tracing::info!(
                "copied the secret from the {}; the old one is kept",
                self.what
            ),
            Err(error) => {
                tracing::warn!("could not copy the secret from the {}: {error}", self.what)
            }
        }
        Ok(Some(secret))
    }

    fn set(&self, secret: &str) -> Result<()> {
        self.new.set(secret)
    }

    fn delete(&self) -> Result<()> {
        let new = self.new.delete();
        let old = self.old.delete();
        new.and(old)
    }
}

/// The file at `file`, else (when it is missing) the one an older `sm` wrote at `legacy`, which
/// is then copied to `file` (UX-006c; the old file is kept and the copy logged).
pub(crate) fn read_with_fallback(file: &Path, legacy: Option<&Path>) -> Result<Option<String>> {
    match std::fs::read_to_string(file) {
        Ok(text) => return Ok(Some(text)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error).with_context(|| format!("reading {}", file.display())),
    }
    let Some(legacy) = legacy else {
        return Ok(None);
    };
    let text = match std::fs::read_to_string(legacy) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error).with_context(|| format!("reading {}", legacy.display())),
    };
    match write_private_file(file, &text) {
        Ok(()) => tracing::info!(
            "copied {} to {}; the old file is kept",
            legacy.display(),
            file.display()
        ),
        Err(error) => tracing::warn!("could not copy {}: {error}", legacy.display()),
    }
    Ok(Some(text))
}

/// Removes `path`; a missing file is not an error.
pub(crate) fn remove_if_there(path: &Path) -> Result<()> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(anyhow!("removing {}: {error}", path.display())),
    }
}

/// Which store a save ended up in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Backend {
    Keychain,
    File(PathBuf),
    /// [`CredentialStore::in_memory`].
    Memory,
}

impl std::fmt::Display for Backend {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Keychain => f.write_str("the OS keychain"),
            Self::File(path) => write!(f, "{}", path.display()),
            Self::Memory => f.write_str("memory only"),
        }
    }
}

/// The credential store: an optional keychain in front of a file.
pub struct CredentialStore {
    keychain: Option<Box<dyn Keychain>>,
    file: PathBuf,
    /// The file an older `sm` wrote (`<config>/sm/credential.json`): read when `file` is missing,
    /// removed by a wipe (UX-006c).
    legacy_file: Option<PathBuf>,
    /// [`CredentialStore::in_memory`]: the file is never read, written or removed.
    memory_only: bool,
}

/// A keychain that is a value in memory: the sandbox's store (`sm --host sandbox`), where the
/// credential must never touch disk.
#[derive(Default)]
struct MemoryKeychain(std::sync::Mutex<Option<String>>);

impl Keychain for MemoryKeychain {
    fn get(&self) -> Result<Option<String>> {
        Ok(self
            .0
            .lock()
            .map_err(|_| anyhow!("credential lock poisoned"))?
            .clone())
    }

    fn set(&self, secret: &str) -> Result<()> {
        *self
            .0
            .lock()
            .map_err(|_| anyhow!("credential lock poisoned"))? = Some(secret.to_owned());
        Ok(())
    }

    fn delete(&self) -> Result<()> {
        *self
            .0
            .lock()
            .map_err(|_| anyhow!("credential lock poisoned"))? = None;
        Ok(())
    }
}

impl CredentialStore {
    /// The default store: `SM_CREDENTIAL_FILE` forces the file. Otherwise the file
    /// (`$XDG_CONFIG_HOME/laelaps/credential.json`, else `~/.config/laelaps/credential.json`; an
    /// older `sm`'s `…/sm/credential.json` behind it), with the macOS Keychain (service `laelaps`,
    /// `sm` behind it) in front of it. Linux has no keychain here: keyutils lives in kernel memory
    /// and is lost at reboot, so the `0600` file is the persistence path (see the module docs).
    pub fn from_env() -> Result<Self> {
        if let Some(path) = std::env::var_os(CREDENTIAL_FILE_ENV).filter(|p| !p.is_empty()) {
            return Ok(Self::file_only(PathBuf::from(path)));
        }
        let file = default_file()?;
        #[cfg(target_os = "macos")]
        let keychain = OsKeychain::open_with_fallback(KEYCHAIN_USER)
            .ok()
            .map(|keychain| Box::new(keychain) as Box<dyn Keychain>);
        #[cfg(not(target_os = "macos"))]
        let keychain = None;
        Ok(Self {
            keychain,
            legacy_file: legacy_file_for(&file),
            file,
            memory_only: false,
        })
    }

    /// Only the file, at `path`.
    pub fn file_only(path: PathBuf) -> Self {
        Self {
            keychain: None,
            file: path,
            legacy_file: None,
            memory_only: false,
        }
    }

    /// The same store with an older `sm`'s file behind its file (tests use it; `from_env` sets it).
    pub fn with_legacy_file(mut self, legacy: PathBuf) -> Self {
        self.legacy_file = Some(legacy);
        self
    }

    /// A store that holds `login` in memory only: nothing is read from or written to disk, and
    /// [`CredentialStore::wipe`] forgets it (the sandbox, M1A-016).
    pub fn in_memory(login: &Login) -> Self {
        let keychain = MemoryKeychain::default();
        // Cannot fail: the lock is new.
        let _ = keychain.set(&login.to_json());
        Self {
            keychain: Some(Box::new(keychain)),
            file: PathBuf::new(),
            legacy_file: None,
            memory_only: true,
        }
    }

    /// A keychain in front of the file at `path` (tests inject fakes here).
    pub fn with_keychain(keychain: Box<dyn Keychain>, path: PathBuf) -> Self {
        Self {
            keychain: Some(keychain),
            file: path,
            legacy_file: None,
            memory_only: false,
        }
    }

    /// The fallback file's path.
    pub fn file_path(&self) -> &Path {
        &self.file
    }

    /// Saves the login: in the keychain when it works, else in the `0600` file. Never both, so
    /// a stale copy cannot outlive a wipe.
    pub fn save(&self, login: &Login) -> Result<Backend> {
        let text = login.to_json();
        if self.memory_only {
            if let Some(keychain) = &self.keychain {
                keychain.set(&text)?;
            }
            return Ok(Backend::Memory);
        }
        if let Some(keychain) = &self.keychain {
            match keychain.set(&text) {
                Ok(()) => {
                    // A file left by an earlier fallback would shadow nothing but still hold a
                    // credential: remove it.
                    let _ = std::fs::remove_file(&self.file);
                    return Ok(Backend::Keychain);
                }
                Err(error) => tracing::warn!("{error}; using {}", self.file.display()),
            }
        }
        write_private_file(&self.file, &text)?;
        Ok(Backend::File(self.file.clone()))
    }

    /// The stored login, if any: the keychain first, then the file.
    pub fn load(&self) -> Result<Option<Login>> {
        if let Some(keychain) = &self.keychain {
            match keychain.get() {
                Ok(Some(text)) => return Login::from_json(&text).map(Some),
                Ok(None) => {}
                Err(error) => tracing::warn!("{error}; trying {}", self.file.display()),
            }
        }
        if self.memory_only {
            return Ok(None);
        }
        match read_with_fallback(&self.file, self.legacy_file.as_deref())? {
            Some(text) => Login::from_json(&text).map(Some),
            None => Ok(None),
        }
    }

    /// Forgets the credential everywhere (the hub revoked it, or `sm logout`), an older `sm`'s
    /// copies included.
    pub fn wipe(&self) -> Result<()> {
        let keychain = match &self.keychain {
            Some(keychain) => keychain.delete(),
            None => Ok(()),
        };
        if self.memory_only {
            return keychain;
        }
        let file = remove_if_there(&self.file);
        let legacy = self.legacy_file.as_deref().map_or(Ok(()), remove_if_there);
        keychain.and(file).and(legacy)
    }
}

/// The file an older `sm` kept beside `file`: `<config>/sm/<name>` for `<config>/laelaps/<name>`.
pub(crate) fn legacy_file_for(file: &Path) -> Option<PathBuf> {
    let dir = file.parent()?;
    (dir.file_name()? == CONFIG_DIR_NAME).then(|| {
        dir.with_file_name(LEGACY_CONFIG_DIR_NAME)
            .join(file.file_name().unwrap_or_default())
    })
}

/// `$XDG_CONFIG_HOME/laelaps/credential.json`, else `~/.config/laelaps/credential.json`.
pub(crate) fn default_file() -> Result<PathBuf> {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .filter(|p| !p.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("HOME")
                .filter(|p| !p.is_empty())
                .map(|home| PathBuf::from(home).join(".config"))
        })
        .ok_or_else(|| anyhow!("no home directory: set {CREDENTIAL_FILE_ENV}"))?;
    Ok(base.join(CONFIG_DIR_NAME).join("credential.json"))
}

/// Writes `text` to `path` with mode `0600` (directory `0700`): a temp file created with that
/// mode, then renamed over the target, so the secret is never readable by others, not even for a
/// moment.
pub(crate) fn write_private_file(path: &Path, text: &str) -> Result<()> {
    use std::io::Write;

    let dir = path
        .parent()
        .filter(|dir| !dir.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    create_private_dir(dir)?;
    let name = path
        .file_name()
        .ok_or_else(|| anyhow!("{} is not a file path", path.display()))?;
    let temp = dir.join(format!(
        ".{}.{}.tmp",
        name.to_string_lossy(),
        std::process::id()
    ));
    let _ = std::fs::remove_file(&temp);
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let result = (|| -> std::io::Result<()> {
        let mut file = options.open(&temp)?;
        file.write_all(text.as_bytes())?;
        file.sync_all()?;
        std::fs::rename(&temp, path)
    })();
    if let Err(error) = result {
        let _ = std::fs::remove_file(&temp);
        return Err(error).with_context(|| format!("writing {}", path.display()));
    }
    Ok(())
}

fn create_private_dir(dir: &Path) -> Result<()> {
    if dir.exists() {
        return Ok(());
    }
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder
        .create(dir)
        .with_context(|| format!("creating {}", dir.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_legacy_file_is_the_same_name_under_sm() {
        assert_eq!(
            legacy_file_for(Path::new("/h/.config/laelaps/session.json")),
            Some(PathBuf::from("/h/.config/sm/session.json"))
        );
        assert_eq!(
            legacy_file_for(Path::new("/h/.config/laelaps/credential.json")),
            Some(PathBuf::from("/h/.config/sm/credential.json"))
        );
        assert_eq!(
            legacy_file_for(Path::new("/tmp/elsewhere/credential.json")),
            None
        );
    }
}
