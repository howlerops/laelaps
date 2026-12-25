//! M4-014e: which contents of AGENTS.md and CLAUDE.md the person allowed.
//!
//! When the person answers yes to an agent's question to write one, the bridge waits for that
//! write to finish (the tool call completes, or the run ends) and adds the file's absolute path
//! and the git blob id of what is now in it to [`APPROVALS_FILE`], one `<path> <blob>` a line
//! (`-` for a file the yes deleted). A yes covers that content only: a later change to the file
//! has another blob id and needs another yes. The task's own commit leaves out a changed
//! instruction file whose content is not listed, the image's commit hook refuses one, and the
//! Workspace Worker refuses a push of one. The list is cleared when the run's pull request step
//! has run. The file is the runner user's; the agent (the harness user) can read it, not write it.

use std::io::Write as _;
use std::path::{Component, Path, PathBuf};

use sha1::{Digest, Sha1};

/// Where the list lives in a cloud workspace (a directory the image gives the runner user).
pub const APPROVALS_FILE: &str = "/var/lib/laelaps/instruction-approvals";

/// The blob of a deleted file on the list.
pub const DELETED: &str = "-";

/// Whether `path`'s file name is AGENTS.md or CLAUDE.md, in any case.
pub fn is_instruction_file(path: &str) -> bool {
    let name = path.rsplit(['/', '\\']).next().unwrap_or(path);
    crate::bridge::INSTRUCTION_FILES
        .iter()
        .any(|file| name.eq_ignore_ascii_case(file))
}

/// `path` made absolute against `cwd`, with `.` and `..` resolved by name (not on disk).
pub fn absolute(path: &str, cwd: &Path) -> PathBuf {
    let joined = if Path::new(path).is_absolute() {
        PathBuf::from(path)
    } else {
        cwd.join(path)
    };
    let mut out = PathBuf::new();
    for part in joined.components() {
        match part {
            Component::ParentDir => {
                out.pop();
            }
            Component::CurDir => {}
            other => out.push(other),
        }
    }
    out
}

/// git's blob id of `content` (`git hash-object --no-filters`).
pub fn blob_id(content: &[u8]) -> String {
    let mut hash = Sha1::new();
    hash.update(format!("blob {}\0", content.len()).as_bytes());
    hash.update(content);
    hash.finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// The blob id of the file at `path` now, or [`DELETED`] when there is none.
pub fn blob_on_disk(path: &Path) -> String {
    match std::fs::read(path) {
        Ok(content) => blob_id(&content),
        Err(_) => DELETED.to_owned(),
    }
}

/// Adds `path` with `blob` to the list at `file`. The directory is made if it is missing.
pub fn record(file: &Path, path: &Path, blob: &str) -> std::io::Result<()> {
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let mut out = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(file)?;
    writeln!(out, "{} {blob}", path.display())
}

/// The `(path, blob)` pairs on the list at `file`; none when it is missing.
pub fn approved(file: &Path) -> Vec<(PathBuf, String)> {
    std::fs::read_to_string(file)
        .unwrap_or_default()
        .lines()
        .filter_map(|line| {
            let (path, blob) = line.trim_end().rsplit_once(' ')?;
            Some((PathBuf::from(path), blob.to_owned()))
        })
        .collect()
}

/// Whether the list at `file` allows `blob` at `path`.
pub fn allows(file: &Path, path: &Path, blob: &str) -> bool {
    approved(file)
        .iter()
        .any(|(listed, listed_blob)| listed == path && listed_blob == blob)
}

/// Empties the list at `file`, when it exists.
pub fn clear(file: &Path) {
    if file.exists()
        && let Err(error) = std::fs::write(file, "")
    {
        tracing::warn!(%error, "could not clear the instruction-file approvals");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_paths_and_blob_ids() {
        assert!(is_instruction_file("docs/AGENTS.md"));
        assert!(is_instruction_file("claude.md"));
        assert!(!is_instruction_file("AGENTS.md.bak"));
        assert_eq!(
            absolute("../api/AGENTS.md", Path::new("/workspace/web")),
            PathBuf::from("/workspace/api/AGENTS.md")
        );
        // `printf 'hello\n' | git hash-object --stdin`
        assert_eq!(
            blob_id(b"hello\n"),
            "ce013625030ba8dba906f756967f9e9ca394464a"
        );
    }

    #[test]
    fn a_yes_covers_the_content_it_was_given_until_cleared() {
        let dir = tempfile::tempdir().expect("dir");
        let file = dir.path().join("sub/approvals");
        let path = Path::new("/workspace/repo/AGENTS.md");
        record(&file, path, &blob_id(b"one\n")).expect("record");
        assert!(allows(&file, path, &blob_id(b"one\n")));
        assert!(!allows(&file, path, &blob_id(b"two\n")), "a later change");
        clear(&file);
        assert!(!allows(&file, path, &blob_id(b"one\n")));
    }
}
