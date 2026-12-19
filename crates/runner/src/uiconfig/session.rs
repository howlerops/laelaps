//! The user session `sm ui push`, `pull`, `reset --remote` and `check --remote` use.
//!
//! The UI profile routes (client-api.md §5.17) take a person's session (`smt_`): the user comes
//! from it. `sm login` pairs the *machine* and stores its `smm_` credential, which the hub does not
//! accept on user routes, so it cannot be used here. `sm ui login` signs the person in the way the
//! app does, by email (§5.7): the hub mails a link, the person pastes it (or its token), and the
//! redeemed session (7 days) is kept like the machine credential: in the macOS Keychain (service
//! `laelaps`, account `user-session`), else in `$XDG_CONFIG_HOME/laelaps/session.json` (`0600`);
//! an older `sm`'s copy (service `sm`, `…/sm/session.json`) is read and copied over when the new
//! place is empty (UX-006c, `crate::login::store`). Never in the UI folder,
//! never printed. `SM_SESSION_FILE` forces the file. `SM_SESSION_TOKEN` (with `--hub`, or the
//! machine login's hub) is used instead of the stored session, for CI and scripts.

use std::io::{BufRead, Write};
use std::path::PathBuf;

use anyhow::{Context, Result, anyhow, bail};
use serde_json::{Value, json};

use crate::login::store::{
    Keychain, legacy_file_for, read_with_fallback, remove_if_there, write_private_file,
};

/// Forces the file store at this path.
pub const SESSION_FILE_ENV: &str = "SM_SESSION_FILE";
/// A session token from the environment (CI, scripts); never stored.
pub const SESSION_TOKEN_ENV: &str = "SM_SESSION_TOKEN";

#[cfg(target_os = "macos")]
const KEYCHAIN_ACCOUNT: &str = "user-session";

/// A signed-in person: which hub, and the session token. `Debug` hides the token.
#[derive(Clone, PartialEq, Eq)]
pub struct Session {
    pub hub: String,
    pub token: String,
    pub expires_at: Option<String>,
}

impl std::fmt::Debug for Session {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Session")
            .field("hub", &self.hub)
            .field("token", &"..")
            .field("expires_at", &self.expires_at)
            .finish()
    }
}

impl Session {
    fn to_json(&self) -> String {
        json!({ "hub": self.hub, "token": self.token, "expires_at": self.expires_at }).to_string()
    }

    fn from_json(text: &str) -> Result<Self> {
        let value: Value = serde_json::from_str(text).context("stored session is not JSON")?;
        let field = |name: &str| {
            value[name]
                .as_str()
                .map(str::to_owned)
                .ok_or_else(|| anyhow!("stored session has no {name}"))
        };
        Ok(Self {
            hub: field("hub")?,
            token: field("token")?,
            expires_at: value["expires_at"].as_str().map(str::to_owned),
        })
    }
}

/// Where the session is kept: an optional keychain in front of a `0600` file.
pub struct SessionStore {
    keychain: Option<Box<dyn Keychain>>,
    file: PathBuf,
    /// An older `sm`'s `<config>/sm/session.json`: read when `file` is missing (UX-006c).
    legacy_file: Option<PathBuf>,
}

impl SessionStore {
    /// `SM_SESSION_FILE`, else the macOS Keychain (service `laelaps`, the old `sm` behind it) in
    /// front of `<config>/laelaps/session.json` (the old `<config>/sm/session.json` behind it).
    pub fn from_env() -> Result<Self> {
        if let Some(path) = std::env::var_os(SESSION_FILE_ENV).filter(|p| !p.is_empty()) {
            return Ok(Self::file_only(PathBuf::from(path)));
        }
        let file = crate::login::store::default_file()?.with_file_name("session.json");
        #[cfg(target_os = "macos")]
        let keychain = crate::login::store::OsKeychain::open_with_fallback(KEYCHAIN_ACCOUNT)
            .ok()
            .map(|k| Box::new(k) as Box<dyn Keychain>);
        #[cfg(not(target_os = "macos"))]
        let keychain = None;
        Ok(Self {
            keychain,
            legacy_file: legacy_file_for(&file),
            file,
        })
    }

    pub fn file_only(file: PathBuf) -> Self {
        Self {
            keychain: None,
            file,
            legacy_file: None,
        }
    }

    /// A keychain in front of the file at `file` (tests inject fakes here).
    pub fn with_keychain(keychain: Box<dyn Keychain>, file: PathBuf) -> Self {
        Self {
            keychain: Some(keychain),
            file,
            legacy_file: None,
        }
    }

    /// The same store with an older `sm`'s file behind its file.
    pub fn with_legacy_file(mut self, legacy: PathBuf) -> Self {
        self.legacy_file = Some(legacy);
        self
    }

    /// Keeps the session: the keychain when it works, else the file (never both).
    pub fn save(&self, session: &Session) -> Result<String> {
        let text = session.to_json();
        if let Some(keychain) = &self.keychain {
            match keychain.set(&text) {
                Ok(()) => {
                    let _ = std::fs::remove_file(&self.file);
                    return Ok("the OS keychain".into());
                }
                Err(error) => tracing::warn!("{error}; using {}", self.file.display()),
            }
        }
        write_private_file(&self.file, &text)?;
        Ok(self.file.display().to_string())
    }

    pub fn load(&self) -> Result<Option<Session>> {
        if let Some(keychain) = &self.keychain
            && let Ok(Some(text)) = keychain.get()
        {
            return Session::from_json(&text).map(Some);
        }
        match read_with_fallback(&self.file, self.legacy_file.as_deref())? {
            Some(text) => Session::from_json(&text).map(Some),
            None => Ok(None),
        }
    }

    /// Forgets the session everywhere, an older `sm`'s copies included.
    pub fn wipe(&self) -> Result<()> {
        if let Some(keychain) = &self.keychain {
            keychain.delete()?;
        }
        remove_if_there(&self.file)?;
        self.legacy_file.as_deref().map_or(Ok(()), remove_if_there)
    }
}

/// The sign-in token in what the person pasted: the link (`…/signin#token=sml_…`) or the token.
pub fn token_from_paste(pasted: &str) -> Option<String> {
    let pasted = pasted.trim();
    let token = match pasted.split_once("token=") {
        Some((_, rest)) => rest.split(['&', '#', ' ']).next().unwrap_or_default(),
        None => pasted,
    };
    (!token.is_empty() && !token.contains(['/', ':'])).then(|| token.to_owned())
}

fn http() -> Result<reqwest::Client> {
    reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(30))
        .build()
        .map_err(|_| anyhow!("the HTTP client could not start"))
}

async fn post_json(hub: &str, path: &str, body: &Value) -> Result<(u16, Value)> {
    let response = http()?
        .post(format!("{hub}{path}"))
        .json(body)
        .send()
        .await
        .map_err(|_| anyhow!("{hub} could not be reached"))?;
    let status = response.status().as_u16();
    let body = response.json::<Value>().await.unwrap_or(Value::Null);
    Ok((status, body))
}

/// Turns terminal echo off on stdin while it lives (the pasted sign-in link is a secret, like a
/// password). `None` when stdin is not a terminal, or on platforms without termios: the line is
/// then read as is.
pub struct EchoOff {
    #[cfg(unix)]
    saved: libc::termios,
}

impl EchoOff {
    #[cfg(unix)]
    pub fn stdin() -> Option<Self> {
        let fd = libc::STDIN_FILENO;
        // SAFETY: `isatty` only inspects the descriptor.
        if unsafe { libc::isatty(fd) } != 1 {
            return None;
        }
        let mut term = std::mem::MaybeUninit::<libc::termios>::uninit();
        // SAFETY: `tcgetattr` writes the whole struct when it returns 0, which is checked.
        if unsafe { libc::tcgetattr(fd, term.as_mut_ptr()) } != 0 {
            return None;
        }
        // SAFETY: initialised by the successful `tcgetattr` above.
        let saved = unsafe { term.assume_init() };
        let mut quiet = saved;
        // Echo off, line editing (ICANON) kept, so a paste and Enter still read one line.
        quiet.c_lflag &= !(libc::ECHO | libc::ECHONL);
        // SAFETY: `quiet` is a complete termios read from this descriptor, changed in place.
        if unsafe { libc::tcsetattr(fd, libc::TCSANOW, &quiet) } != 0 {
            return None;
        }
        Some(Self { saved })
    }

    #[cfg(not(unix))]
    pub fn stdin() -> Option<Self> {
        None
    }
}

impl Drop for EchoOff {
    fn drop(&mut self) {
        #[cfg(unix)]
        // SAFETY: restores the settings read from this descriptor in `stdin`.
        unsafe {
            libc::tcsetattr(libc::STDIN_FILENO, libc::TCSANOW, &self.saved);
        }
    }
}

/// `sm ui login`: email sign-in (client-api.md §5.7). `email` is asked for when `None`; the link
/// is read from `input` unless the hub hands it back (a local hub with `DEV_FIXTURES=1`). With
/// `hide_paste`, the link is read with the terminal's echo off ([`EchoOff`]) when stdin is one.
pub async fn login(
    hub: &str,
    email: Option<String>,
    store: &SessionStore,
    input: &mut impl BufRead,
    out: &mut impl Write,
    hide_paste: bool,
) -> Result<Session> {
    let email = match email {
        Some(email) => email,
        None => {
            write!(out, "Your email address: ")?;
            out.flush()?;
            let mut line = String::new();
            input.read_line(&mut line)?;
            line.trim().to_owned()
        }
    };
    if email.is_empty() {
        bail!("sm ui login: no email address");
    }
    let (status, body) = post_json(hub, "/v1/auth/email/start", &json!({ "email": email })).await?;
    match status {
        202 => {}
        503 => bail!("{hub} has no email sign-in set up (SIGNIN_EMAIL)"),
        429 => bail!("too many sign-in mails; wait a minute and try again"),
        400 => bail!("{email:?} is not an email address"),
        other => bail!("{hub} answered HTTP {other} to the sign-in request"),
    }
    let token = match body["link"].as_str().and_then(token_from_paste) {
        Some(token) => token,
        None => {
            writeln!(
                out,
                "If {email} may sign in to {hub}, a sign-in link is on its way (valid 15 minutes)."
            )?;
            let echo_off = if hide_paste { EchoOff::stdin() } else { None };
            if echo_off.is_some() {
                write!(
                    out,
                    "Paste the link (or the token after token=; it is not shown): "
                )?;
            } else {
                write!(out, "Paste the link (or the token after token=): ")?;
            }
            out.flush()?;
            let mut line = String::new();
            let read = input.read_line(&mut line);
            if echo_off.is_some() {
                drop(echo_off);
                writeln!(out)?;
            }
            read?;
            token_from_paste(&line).ok_or_else(|| anyhow!("that is not a sign-in link"))?
        }
    };
    let (status, body) =
        post_json(hub, "/v1/auth/email/redeem", &json!({ "token": token })).await?;
    match status {
        200 | 201 => {}
        410 => bail!("that link is used or expired: run `sm ui login` again"),
        403 => bail!("that address may not sign in to {hub}"),
        other => bail!("{hub} answered HTTP {other} when redeeming the link"),
    }
    let token = body["token"]
        .as_str()
        .or_else(|| body["session"]["token"].as_str())
        .ok_or_else(|| anyhow!("{hub} sent no session"))?;
    let session = Session {
        hub: hub.to_owned(),
        token: token.to_owned(),
        expires_at: body["expires_at"]
            .as_str()
            .or_else(|| body["session"]["expires_at"].as_str())
            .map(str::to_owned),
    };
    let place = store.save(&session)?;
    let who = body["user"]["display_name"]
        .as_str()
        .filter(|n| !n.is_empty())
        .unwrap_or("you");
    writeln!(
        out,
        "signed in to {hub} as {who}{}; the session is kept in {place}",
        session
            .expires_at
            .as_deref()
            .map(|e| format!(" until {e}"))
            .unwrap_or_default()
    )?;
    Ok(session)
}

/// `sm ui logout`: ends the session at the hub (`DELETE /v1/auth/sessions/current`) and forgets it.
pub async fn logout(store: &SessionStore, out: &mut impl Write) -> Result<()> {
    let Some(session) = store.load().unwrap_or(None) else {
        store.wipe()?;
        writeln!(out, "not signed in for sm ui: nothing to remove")?;
        return Ok(());
    };
    let ended = match http()?
        .delete(format!("{}/v1/auth/sessions/current", session.hub))
        .bearer_auth(&session.token)
        .send()
        .await
    {
        Ok(r) => r.status().is_success() || r.status() == reqwest::StatusCode::UNAUTHORIZED,
        Err(_) => false,
    };
    store.wipe()?;
    if ended {
        writeln!(out, "signed out of {}", session.hub)?;
    } else {
        writeln!(
            out,
            "removed the session for {}, but the hub could not end it; it expires by itself",
            session.hub
        )?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_token_comes_out_of_a_link_or_stands_alone() {
        assert_eq!(
            token_from_paste("https://hub.example.com/signin#token=sml_abc123\n").as_deref(),
            Some("sml_abc123")
        );
        assert_eq!(token_from_paste("  sml_abc  ").as_deref(), Some("sml_abc"));
        assert_eq!(token_from_paste("https://hub.example.com/signin"), None);
        assert_eq!(token_from_paste(""), None);
    }

    #[test]
    fn the_file_store_round_trips_and_hides_the_token() {
        let dir = tempfile::tempdir().unwrap();
        let store = SessionStore::file_only(dir.path().join("sm/session.json"));
        assert_eq!(store.load().unwrap(), None);
        let session = Session {
            hub: "https://hub.example.com".into(),
            token: "smt_secret".into(),
            expires_at: Some("2027-01-01T00:00:00Z".into()),
        };
        store.save(&session).unwrap();
        assert_eq!(store.load().unwrap(), Some(session.clone()));
        assert!(!format!("{session:?}").contains("smt_secret"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(dir.path().join("sm/session.json"))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        store.wipe().unwrap();
        assert_eq!(store.load().unwrap(), None);
    }

    #[test]
    fn an_older_sm_session_file_is_read_copied_and_kept_until_logout() {
        let dir = tempfile::tempdir().unwrap();
        let old = dir.path().join("sm/session.json");
        let new = dir.path().join("laelaps/session.json");
        let session = Session {
            hub: "https://hub.example.com".into(),
            token: "smt_old".into(),
            expires_at: None,
        };
        SessionStore::file_only(old.clone()).save(&session).unwrap();
        let store = SessionStore::file_only(new.clone()).with_legacy_file(old.clone());
        assert_eq!(store.load().unwrap(), Some(session));
        assert!(new.is_file(), "copied to the new place");
        assert!(old.is_file(), "the old file is kept");
        store.wipe().unwrap();
        assert!(!new.exists() && !old.exists(), "logout forgets both");
    }

    #[test]
    fn the_legacy_keychain_session_is_copied_to_the_new_service() {
        use crate::login::store::WithFallback;
        use std::sync::{Arc, Mutex};

        #[derive(Clone, Default)]
        struct Mem(Arc<Mutex<Option<String>>>);
        impl Keychain for Mem {
            fn get(&self) -> Result<Option<String>> {
                Ok(self.0.lock().unwrap().clone())
            }
            fn set(&self, secret: &str) -> Result<()> {
                *self.0.lock().unwrap() = Some(secret.to_owned());
                Ok(())
            }
            fn delete(&self) -> Result<()> {
                *self.0.lock().unwrap() = None;
                Ok(())
            }
        }
        let (new, old) = (Mem::default(), Mem::default());
        let session = Session {
            hub: "https://hub.example.com".into(),
            token: "smt_kc".into(),
            expires_at: None,
        };
        old.set(&session.to_json()).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let store = SessionStore::with_keychain(
            Box::new(WithFallback::new(
                Box::new(new.clone()),
                Box::new(old.clone()),
                "test".into(),
            )),
            dir.path().join("session.json"),
        );
        assert_eq!(store.load().unwrap(), Some(session.clone()));
        assert_eq!(new.get().unwrap(), Some(session.to_json()));
        assert!(old.get().unwrap().is_some(), "kept");
        store.wipe().unwrap();
        assert_eq!((new.get().unwrap(), old.get().unwrap()), (None, None));
    }
}
