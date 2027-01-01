//! Jan 1 (real-model run): the image's commit check (images/workspace/git-hooks/pre-commit) run
//! with git itself. A new folder showed in `git status` as one line, so these check that the hook
//! still sees each file in new folders, four deep and in a folder moved into new folders.

use std::path::{Path, PathBuf};
use std::process::Command;

fn hooks() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../images/workspace/git-hooks")
}

/// A fresh repo with one commit, whose commits run the image's hook.
fn repo() -> (tempfile::TempDir, PathBuf) {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("app");
    std::fs::create_dir_all(dir.join("src")).unwrap();
    git(&dir, &["init", "-q", "-b", "main"]);
    std::fs::write(dir.join("src/lib.rs"), "fn main() {}\n").unwrap();
    git(&dir, &["add", "-A"]);
    assert!(commit(&dir, root.path()).0, "the first commit is clean");
    (root, dir)
}

fn git(dir: &Path, args: &[&str]) {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

/// Commits what is staged with the hook; whether it went, and what the hook said.
fn commit(dir: &Path, root: &Path) -> (bool, String) {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args([
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t.invalid",
            "-c",
            "commit.gpgsign=false",
        ])
        .arg("-c")
        .arg(format!("core.hooksPath={}", hooks().display()))
        .args(["commit", "-q", "-m", "change"])
        .env("SM_INSTRUCTION_APPROVALS", root.join("approvals"))
        .env_remove("SM_CREDENTIAL_CHECK")
        .output()
        .unwrap();
    (
        out.status.success(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

#[test]
fn a_private_file_four_new_folders_deep_is_refused() {
    let (root, dir) = repo();
    std::fs::create_dir_all(dir.join("a/b/c/d")).unwrap();
    std::fs::write(dir.join("a/b/c/d/.netrc"), "machine example.invalid\n").unwrap();
    git(&dir, &["add", "-A"]);
    let (went, said) = commit(&dir, root.path());
    assert!(!went);
    assert!(said.contains("a .netrc file (a/b/c/d/.netrc)"), "{said}");
}

#[test]
fn an_unapproved_agents_md_in_new_folders_is_refused() {
    let (root, dir) = repo();
    std::fs::create_dir_all(dir.join("docs/team/new")).unwrap();
    std::fs::write(dir.join("docs/team/new/AGENTS.md"), "rules\n").unwrap();
    git(&dir, &["add", "-A"]);
    let (went, said) = commit(&dir, root.path());
    assert!(!went);
    assert!(said.contains("docs/team/new/AGENTS.md"), "{said}");
}

#[test]
fn a_folder_moved_into_new_folders_keeps_its_files_checked() {
    let (root, dir) = repo();
    std::fs::create_dir_all(dir.join("moved/deep")).unwrap();
    git(&dir, &["mv", "src", "moved/deep/src"]);
    std::fs::write(dir.join("moved/deep/src/.env.local"), "DB=made-up\n").unwrap();
    std::fs::write(dir.join("moved/deep/src/CLAUDE.md"), "rules\n").unwrap();
    git(&dir, &["add", "-A"]);
    let (went, said) = commit(&dir, root.path());
    assert!(!went);
    assert!(said.contains("moved/deep/src/.env.local"), "{said}");
    git(&dir, &["rm", "-q", "--cached", "moved/deep/src/.env.local"]);
    let (went, said) = commit(&dir, root.path());
    assert!(!went);
    assert!(said.contains("moved/deep/src/CLAUDE.md"), "{said}");
}

#[test]
fn an_ordinary_file_in_new_folders_goes() {
    let (root, dir) = repo();
    std::fs::create_dir_all(dir.join("notes/2027/jan")).unwrap();
    std::fs::write(dir.join("notes/2027/jan/hello.txt"), "hello\n").unwrap();
    git(&dir, &["add", "-A"]);
    let (went, said) = commit(&dir, root.path());
    assert!(went, "{said}");
}
