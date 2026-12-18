//! The UI folder's history (docs/ux/standard.md §11.1): `sm ui init` makes it a git repository
//! and `push`, `pull` and `reset` commit, so "undo the last change" is `git revert HEAD`. Without
//! `git` on the PATH all of this is skipped silently; the folder still works.
//!
//! Commits are made with `--no-verify` and without signing (an app-managed folder; a pinentry
//! or a global hook must not hang or fail `sm ui push`). When the person has no git identity,
//! the commits are by `sm ui <sm-ui@localhost>`.

use std::path::Path;
use std::process::{Command, Output};

use anyhow::{Result, bail};

fn git(dir: &Path) -> Command {
    let mut command = Command::new("git");
    command.arg("-C").arg(dir);
    // Never prompt (credentials, editors): this runs under agents.
    command.env("GIT_TERMINAL_PROMPT", "0");
    command
}

fn run(command: &mut Command) -> Result<Output> {
    let output = command.output()?;
    if !output.status.success() {
        bail!(
            "git failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    Ok(output)
}

/// `git` can be run.
pub fn available() -> bool {
    Command::new("git")
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success())
}

/// `dir` is the top of a git repository of its own.
pub fn is_repo(dir: &Path) -> bool {
    dir.join(".git").exists()
}

/// `git init` (quietly) when `dir` is not a repository yet and git is there. `true` when it made one.
pub fn init(dir: &Path) -> Result<bool> {
    if is_repo(dir) || !available() {
        return Ok(false);
    }
    run(git(dir).args(["init", "-q"]))?;
    Ok(true)
}

/// Uncommitted changes (tracked or not, `.gitignore` respected).
pub fn dirty(dir: &Path) -> Result<bool> {
    let output = run(git(dir).args(["status", "--porcelain"]))?;
    Ok(!output.stdout.is_empty())
}

fn has_identity(dir: &Path) -> bool {
    git(dir)
        .args(["config", "user.email"])
        .output()
        .is_ok_and(|o| o.status.success() && !o.stdout.trim_ascii().is_empty())
}

/// Commits everything in the folder with `message`. `Ok(None)` when it is not a repository (or
/// git is missing) or there was nothing to commit; else the short commit id.
pub fn commit_all(dir: &Path, message: &str) -> Result<Option<String>> {
    if !is_repo(dir) || !available() || !dirty(dir)? {
        return Ok(None);
    }
    run(git(dir).args(["add", "-A"]))?;
    let mut command = git(dir);
    command.args(["-c", "commit.gpgsign=false"]);
    if !has_identity(dir) {
        command.args(["-c", "user.name=sm ui", "-c", "user.email=sm-ui@localhost"]);
    }
    run(command.args(["commit", "-q", "--no-verify", "-m", message]))?;
    let head = run(git(dir).args(["rev-parse", "--short", "HEAD"]))?;
    Ok(Some(
        String::from_utf8_lossy(&head.stdout).trim().to_owned(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn init_and_commit_in_a_fresh_folder() {
        if !available() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        assert!(init(dir.path()).unwrap());
        assert!(!init(dir.path()).unwrap(), "a second init does nothing");
        assert_eq!(commit_all(dir.path(), "nothing").unwrap(), None);
        std::fs::write(dir.path().join("a.json"), "{}\n").unwrap();
        assert!(dirty(dir.path()).unwrap());
        assert!(commit_all(dir.path(), "add a").unwrap().is_some());
        assert!(!dirty(dir.path()).unwrap());
    }
}
