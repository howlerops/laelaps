//! M4-014e: which changes to AGENTS.md and CLAUDE.md the person allowed.
//!
//! When the person answers yes to an agent's question to write one, the bridge adds the file's
//! absolute path to [`APPROVALS_FILE`] (one path a line). The task's own commit leaves out any
//! changed instruction file that is not listed, and the image's commit hook refuses one too.
//! The list is cleared when the task's pull request step runs, so a yes holds for that task.
//! The file is the runner's (root); the agent can read it but not write it.

use std::io::Write as _;
use std::path::{Component, Path, PathBuf};

/// Where the list lives in a cloud workspace.
pub const APPROVALS_FILE: &str = "/run/laelaps/instruction-approvals";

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

/// Adds `path` to the list at `file`. The directory is made if it is missing.
pub fn record(file: &Path, path: &Path) -> std::io::Result<()> {
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let mut out = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(file)?;
    writeln!(out, "{}", path.display())
}

/// The paths on the list at `file`; none when it is missing.
pub fn approved(file: &Path) -> Vec<PathBuf> {
    std::fs::read_to_string(file)
        .unwrap_or_default()
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(PathBuf::from)
        .collect()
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
    fn names_and_paths() {
        assert!(is_instruction_file("docs/AGENTS.md"));
        assert!(is_instruction_file("claude.md"));
        assert!(!is_instruction_file("AGENTS.md.bak"));
        assert_eq!(
            absolute("../api/AGENTS.md", Path::new("/workspace/web")),
            PathBuf::from("/workspace/api/AGENTS.md")
        );
        assert_eq!(
            absolute("/workspace/AGENTS.md", Path::new("/x")),
            PathBuf::from("/workspace/AGENTS.md")
        );
    }

    #[test]
    fn a_recorded_path_is_listed_until_cleared() {
        let dir = tempfile::tempdir().expect("dir");
        let file = dir.path().join("sub/approvals");
        record(&file, Path::new("/workspace/repo/AGENTS.md")).expect("record");
        assert_eq!(
            approved(&file),
            vec![PathBuf::from("/workspace/repo/AGENTS.md")]
        );
        clear(&file);
        assert!(approved(&file).is_empty());
    }
}
