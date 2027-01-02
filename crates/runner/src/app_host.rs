//! `laelaps rc --app` (APPS-002): the same server mode, started by the Laelaps Mac app in place of a
//! terminal window.
//!
//! - It ends when the app does: the app holds the other end of its standard input, which closes with
//!   the app, however the app ended. A `SIGTERM` ends it too.
//! - An app opened from the Dock has the system's short `PATH`, without the folders a person's shell
//!   adds, where agents are installed. [`path_env`] asks the shell for its own.
//! - It has no folder it was started in. [`work_dir`] is the one the person chose in the app, or
//!   `Laelaps` in their home. Choosing it there is the yes that `laelaps trust` is at a terminal.

use std::ffi::{OsStr, OsString};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};

use crate::trust::{self, Audit, TrustStore};

/// A shell whose start-up files hang is not waited for longer.
const SHELL_WAIT: Duration = Duration::from_secs(5);
/// Around the `PATH`, which start-up files may print lines beside.
const MARK: &str = "__laelaps_path__";

/// The folders of the person's own shell first, then those this process has.
pub fn path_env(have: &OsStr, shell: Option<&OsStr>) -> OsString {
    let shell = shell
        .filter(|shell| Path::new(shell).is_absolute())
        .unwrap_or(OsStr::new("/bin/zsh"));
    join(shell_path(shell, SHELL_WAIT).as_deref(), have)
}

fn join(own: Option<&str>, have: &OsStr) -> OsString {
    let mut dirs = Vec::new();
    for dir in own
        .map(OsStr::new)
        .into_iter()
        .chain([have])
        .flat_map(std::env::split_paths)
    {
        if dir.is_absolute() && !dirs.contains(&dir) {
            dirs.push(dir);
        }
    }
    std::env::join_paths(dirs).unwrap_or_else(|_| have.to_owned())
}

/// The `PATH` of a login shell that reads the files an open terminal reads.
fn shell_path(shell: &OsStr, wait: Duration) -> Option<String> {
    let mut child = Command::new(shell)
        .args(["-l", "-i", "-c"])
        .arg(format!("printf '{MARK}%s{MARK}' \"$PATH\""))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let mut out = child.stdout.take()?;
    let (said, heard) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut text = Vec::new();
        let mut piece = [0; 4096];
        // Up to the second mark: a program a start-up file left running may keep the pipe open.
        while let Ok(n @ 1..) = out.read(&mut piece) {
            text.extend_from_slice(&piece[..n]);
            if let Some(path) = between_marks(&String::from_utf8_lossy(&text)) {
                let _ = said.send(path);
                return;
            }
        }
    });
    let began = Instant::now();
    let path = heard.recv_timeout(wait).ok();
    while began.elapsed() < wait {
        if !matches!(child.try_wait(), Ok(None)) {
            return path;
        }
        if path.is_some() {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let _ = child.kill();
    let _ = child.wait();
    path
}

fn between_marks(text: &str) -> Option<String> {
    let (_, rest) = text.split_once(MARK)?;
    let (path, _) = rest.split_once(MARK)?;
    (!path.is_empty()).then(|| path.to_owned())
}

/// The folder tasks on this Mac run in, made if it is the app's own default, and trusted.
pub fn work_dir(state_dir: &Path, home: &Path, chosen: Option<&Path>) -> Result<PathBuf> {
    let dir = match chosen {
        Some(dir) => dir.to_owned(),
        None => {
            let dir = home.join("Laelaps");
            std::fs::create_dir_all(&dir).with_context(|| format!("make {}", dir.display()))?;
            dir
        }
    };
    if !dir.is_dir() {
        bail!("{} is not a folder any more", dir.display());
    }
    let (store, audit) = (TrustStore::new(state_dir, home), Audit::new(state_dir));
    trust::grant(&store, &audit, &dir, "the Laelaps app")
        .with_context(|| format!("trust {}", dir.display()))
}

/// Resolves when the app is gone (`input` ended) or this process was told to stop.
pub async fn app_gone(input: impl Read + Send + 'static) {
    let (gone, went) = tokio::sync::oneshot::channel::<()>();
    // Detached: a read that still waits does not hold the process up at exit.
    std::thread::spawn(move || {
        let mut input = input;
        let mut piece = [0; 256];
        while matches!(input.read(&mut piece), Ok(1..)) {}
        let _ = gone.send(());
    });
    let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()).ok();
    tokio::select! {
        _ = went => {}
        _ = tokio::signal::ctrl_c() => {}
        _ = async {
            match term.as_mut() {
                Some(term) => { term.recv().await; }
                None => std::future::pending::<()>().await,
            }
        } => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn shell(script: &str) -> (tempfile::TempDir, OsString) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("shell");
        std::fs::write(&path, format!("#!/bin/sh\n{script}\n")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        (dir, path.into_os_string())
    }

    #[test]
    fn the_shells_folders_come_first_and_none_twice() {
        let all = join(
            Some("/opt/homebrew/bin:/usr/bin"),
            OsStr::new("/usr/bin:/bin"),
        );
        assert_eq!(all, "/opt/homebrew/bin:/usr/bin:/bin");
        assert_eq!(join(None, OsStr::new("/usr/bin:/bin")), "/usr/bin:/bin");
        // An empty or relative entry means "the folder I am in": not for an app.
        assert_eq!(join(Some(":bin:/a"), OsStr::new("/b")), "/a:/b");
    }

    #[test]
    fn the_path_is_found_among_what_start_up_files_print() {
        // The command is the fourth word, as `zsh -l -i -c <command>` gets it.
        let (_dir, shell) =
            shell("echo Welcome; PATH=/home/me/bin:/bin; export PATH; eval \"$4\"; echo bye");
        assert_eq!(
            shell_path(&shell, SHELL_WAIT).as_deref(),
            Some("/home/me/bin:/bin")
        );
        assert_eq!(
            path_env(OsStr::new("/usr/bin"), Some(&shell)),
            "/home/me/bin:/bin:/usr/bin"
        );
    }

    #[test]
    fn a_shell_that_hangs_or_is_missing_leaves_the_path_as_it_is() {
        let (_dir, hangs) = shell("sleep 30");
        let began = Instant::now();
        assert_eq!(shell_path(&hangs, Duration::from_millis(300)), None);
        assert!(began.elapsed() < Duration::from_secs(5));
        assert_eq!(
            path_env(OsStr::new("/usr/bin"), Some(OsStr::new("/no/such/shell"))),
            "/usr/bin"
        );
    }

    #[test]
    fn the_folder_is_the_chosen_one_or_laelaps_at_home_and_trusted() {
        let (state, home) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let store = TrustStore::new(state.path(), home.path());
        let own = work_dir(state.path(), home.path(), None).unwrap();
        assert_eq!(own, home.path().join("Laelaps").canonicalize().unwrap());
        assert!(store.is_trusted(&own).unwrap());
        let code = home.path().join("code");
        assert!(work_dir(state.path(), home.path(), Some(&code)).is_err());
        assert!(!code.exists());
        std::fs::create_dir(&code).unwrap();
        let chosen = work_dir(state.path(), home.path(), Some(&code)).unwrap();
        assert!(store.is_trusted(&chosen).unwrap());
        assert!(!store.is_trusted(home.path()).unwrap());
    }

    #[tokio::test]
    async fn it_ends_when_the_app_closes_its_end() {
        let (input, app) = std::io::pipe().unwrap();
        let waits = tokio::spawn(app_gone(input));
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(!waits.is_finished());
        drop(app);
        tokio::time::timeout(Duration::from_secs(5), waits)
            .await
            .unwrap()
            .unwrap();
    }
}
