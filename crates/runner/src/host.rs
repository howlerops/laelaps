//! Host modes (M1A-016): `local` (the user's own machine, the default) and `sandbox` (`sm --host
//! sandbox`, the runner inside a Cloudflare sandbox started by the hub).
//!
//! In sandbox mode the hub hands the runner its sign-in details as environment variables when it
//! starts the container: [`HUB_URL_ENV`], [`MACHINE_ID_ENV`] and [`MACHINE_CREDENTIAL_ENV`].
//! [`take_sandbox_env`] reads them once and removes them from the process environment before any
//! other thread exists, so no child process (a harness, git, a tool) can see the credential. The
//! credential lives only in memory (`CredentialStore::in_memory`) and never touches disk.
//!
//! The sandbox reaches the hub at `http://hub.internal`: the workspace Worker intercepts that
//! hostname and forwards it to the hub over a service binding, so plain `ws://` is allowed to
//! exactly that host, and only in sandbox mode (see [`plain_ws_allowed`]).
//!
//! Harnesses run as the `harness` user (`sudo -n -u harness`), so the agent cannot read the
//! runner's state directory either.

use std::sync::OnceLock;

use crate::login::Login;

/// The hub's base URL, as the sandbox sees it (`http://hub.internal`).
pub const HUB_URL_ENV: &str = "SM_HUB_URL";
/// The machine id the hub minted for this sandbox.
pub const MACHINE_ID_ENV: &str = "SM_MACHINE_ID";
/// The machine credential (`smm_…`). Never logged, stored on disk or passed to a child.
pub const MACHINE_CREDENTIAL_ENV: &str = "SM_MACHINE_CREDENTIAL";
/// The only host plain `ws://` may reach in sandbox mode, besides loopback.
pub const SANDBOX_HUB_HOST: &str = "hub.internal";
/// Set by the Workspace DO when it wakes a sleeping sandbox: the absolute path of a file it creates
/// once it has restored the runner's state and `/workspace`. The runner waits for it before it
/// reads its state, so it resumes its tunnel with the resume token it went to sleep with.
pub const WAKE_MARKER_ENV: &str = "SM_WAKE_MARKER";
/// How long a waking runner waits for the restore before it starts without it.
pub const WAKE_WAIT: std::time::Duration = std::time::Duration::from_secs(180);
/// The user harnesses run as in sandbox mode.
pub const HARNESS_USER: &str = "harness";

/// Where this runner runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum HostMode {
    #[default]
    Local,
    Sandbox,
}

impl HostMode {
    /// The `host_mode` the hello `Capabilities` carry (tunnel.md §3.1).
    pub fn as_str(self) -> &'static str {
        match self {
            HostMode::Local => "local",
            HostMode::Sandbox => "sandbox",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "local" => Some(HostMode::Local),
            "sandbox" => Some(HostMode::Sandbox),
            _ => None,
        }
    }
}

static MODE: OnceLock<HostMode> = OnceLock::new();

/// Sets the process's host mode. Only the first call counts; `sm --host sandbox` makes it at
/// start, before the tunnel or any harness exists.
pub fn set_mode(mode: HostMode) {
    let _ = MODE.set(mode);
}

/// The process's host mode: [`HostMode::Local`] unless [`set_mode`] said otherwise.
pub fn mode() -> HostMode {
    MODE.get().copied().unwrap_or_default()
}

/// Whether plain `ws://` may reach `host` in `mode` (loopback is decided by the caller).
pub fn plain_ws_allowed(mode: HostMode, host: &str) -> bool {
    mode == HostMode::Sandbox && host.eq_ignore_ascii_case(SANDBOX_HUB_HOST)
}

/// Builds the sandbox login from `lookup` (the environment). The error names the missing
/// variables, never a value.
pub fn sandbox_login(lookup: impl Fn(&str) -> Option<String>) -> Result<Login, String> {
    let get = |name: &str| lookup(name).filter(|value| !value.trim().is_empty());
    let hub = get(HUB_URL_ENV);
    let machine_id = get(MACHINE_ID_ENV);
    let credential = get(MACHINE_CREDENTIAL_ENV);
    match (hub, machine_id, credential) {
        (Some(hub), Some(machine_id), Some(credential)) => Ok(Login {
            hub: hub.trim().trim_end_matches('/').to_owned(),
            machine_id: machine_id.trim().to_owned(),
            credential: credential.trim().to_owned(),
        }),
        (hub, machine_id, credential) => {
            let missing: Vec<&str> = [
                (hub.is_none(), HUB_URL_ENV),
                (machine_id.is_none(), MACHINE_ID_ENV),
                (credential.is_none(), MACHINE_CREDENTIAL_ENV),
            ]
            .into_iter()
            .filter_map(|(missing, name)| missing.then_some(name))
            .collect();
            Err(format!(
                "sm --host sandbox needs {} (the hub sets them when it starts the sandbox)",
                missing.join(", ")
            ))
        }
    }
}

/// Reads the sandbox login from the environment and removes the three variables from it,
/// whether or not they were all there.
///
/// # Safety
///
/// Must run before any other thread exists (it changes the process environment): `sm` calls it
/// from `main` before the async runtime starts.
pub unsafe fn take_sandbox_env() -> Result<Login, String> {
    let login = sandbox_login(|name| std::env::var(name).ok());
    for name in [HUB_URL_ENV, MACHINE_ID_ENV, MACHINE_CREDENTIAL_ENV] {
        // SAFETY: the caller guarantees the process is still single-threaded.
        unsafe { std::env::remove_var(name) };
    }
    login
}

/// The wake marker from `SM_WAKE_MARKER`: an absolute path with no `..`, or `None`.
pub fn wake_marker(lookup: impl Fn(&str) -> Option<String>) -> Option<std::path::PathBuf> {
    let value = lookup(WAKE_MARKER_ENV)?;
    let path = std::path::PathBuf::from(value.trim());
    let ok = path.is_absolute()
        && !path
            .components()
            .any(|part| matches!(part, std::path::Component::ParentDir));
    ok.then_some(path)
}

/// Waits until `marker` exists, polling every 200 ms, for at most `limit`. True when it appeared.
pub async fn wait_for_wake(marker: &std::path::Path, limit: std::time::Duration) -> bool {
    let deadline = tokio::time::Instant::now() + limit;
    loop {
        if tokio::fs::try_exists(marker).await.unwrap_or(false) {
            return true;
        }
        if tokio::time::Instant::now() >= deadline {
            return false;
        }
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vars(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
        let pairs: Vec<(String, String)> = pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect();
        move |name| {
            pairs
                .iter()
                .find(|(k, _)| k == name)
                .map(|(_, v)| v.clone())
        }
    }

    #[test]
    fn login_from_all_three() {
        let login = sandbox_login(vars(&[
            (HUB_URL_ENV, "http://hub.internal/"),
            (MACHINE_ID_ENV, "m_1"),
            (MACHINE_CREDENTIAL_ENV, "smm_secret"),
        ]))
        .unwrap();
        assert_eq!(login.hub, "http://hub.internal");
        assert_eq!(login.machine_id, "m_1");
        assert_eq!(login.credential, "smm_secret");
    }

    #[test]
    fn missing_names_the_variables_not_the_values() {
        let error = sandbox_login(vars(&[(MACHINE_CREDENTIAL_ENV, "smm_secret")])).unwrap_err();
        assert!(error.contains(HUB_URL_ENV), "{error}");
        assert!(error.contains(MACHINE_ID_ENV), "{error}");
        assert!(!error.contains(MACHINE_CREDENTIAL_ENV), "{error}");
        assert!(!error.contains("smm_secret"), "{error}");

        let error = sandbox_login(vars(&[
            (HUB_URL_ENV, "http://hub.internal"),
            (MACHINE_ID_ENV, "m_1"),
            (MACHINE_CREDENTIAL_ENV, "  "),
        ]))
        .unwrap_err();
        assert!(error.contains(MACHINE_CREDENTIAL_ENV), "{error}");
    }

    #[test]
    fn plain_ws_only_to_hub_internal_in_sandbox_mode() {
        assert!(plain_ws_allowed(HostMode::Sandbox, "hub.internal"));
        assert!(plain_ws_allowed(HostMode::Sandbox, "HUB.internal"));
        assert!(!plain_ws_allowed(HostMode::Local, "hub.internal"));
        assert!(!plain_ws_allowed(
            HostMode::Sandbox,
            "hub.internal.example.com"
        ));
        assert!(!plain_ws_allowed(HostMode::Sandbox, "example.com"));
    }

    #[test]
    fn the_wake_marker_is_an_absolute_path() {
        let with = |value: &'static str| {
            move |name: &str| (name == WAKE_MARKER_ENV).then(|| value.to_owned())
        };
        assert_eq!(
            wake_marker(with("/tmp/sm-wake-ready")),
            Some("/tmp/sm-wake-ready".into())
        );
        assert_eq!(wake_marker(with("tmp/ready")), None);
        assert_eq!(wake_marker(with("/tmp/../etc/x")), None);
        assert_eq!(wake_marker(|_: &str| None), None);
    }

    #[tokio::test]
    async fn waking_waits_for_the_marker() {
        let dir = tempfile::tempdir().unwrap();
        let marker = dir.path().join("ready");
        assert!(!wait_for_wake(&marker, std::time::Duration::from_millis(300)).await);
        let later = marker.clone();
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(300)).await;
            std::fs::write(later, b"").unwrap();
        });
        assert!(wait_for_wake(&marker, std::time::Duration::from_secs(5)).await);
    }

    #[test]
    fn modes_round_trip() {
        for mode in [HostMode::Local, HostMode::Sandbox] {
            assert_eq!(HostMode::parse(mode.as_str()), Some(mode));
        }
        assert_eq!(HostMode::parse("cloud"), None);
        assert_eq!(HostMode::default(), HostMode::Local);
    }
}
