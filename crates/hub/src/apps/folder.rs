//! The files of a built app, read out of the workspace its task runs in.
//!
//! They are read as `harness`, the user the agent itself runs as, so the tool shows nothing the agent
//! could not read anyway: not the runner's credential, whatever a link in the folder points to.

use std::future::Future;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;

use super::kinds;
use crate::threads::ApiError;
use crate::workspace_do::ExecRequest;

/// Most files and bytes of one app. It is a preview of plain web files, read through the hub.
pub const FILES_MAX: usize = 300;
pub const BYTES_MAX: usize = 12 * 1024 * 1024;
/// Most bytes, and files, read out in one go: the workspace answers with all of it at once.
const GO_BYTES: usize = 3 * 1024 * 1024;
const GO_FILES: usize = 100;
/// Most characters of a path in it.
const PATH_MAX: usize = 300;
/// Where a workspace's project files are.
pub const ROOT: &str = "/workspace";

/// A shell in the workspace, run as the agent's user: what it printed, and how it ended.
pub trait Shell {
    fn run(
        &self,
        script: &str,
        args: &[&str],
    ) -> impl Future<Output = Result<(i32, String), ApiError>>;
}

/// What the desk sends to a cloud computer, all of it. It runs as the agent's own user
/// (images/workspace/Dockerfile): `runner`, who a call starts as, has the machine's credential. sudo
/// drops the environment too, and none is given.
pub fn as_the_agent(script: &str, args: &[&str]) -> ExecRequest {
    let sudo = [
        "sudo", "-n", "-H", "-u", "harness", "--", "sh", "-c", script, "sh",
    ];
    ExecRequest {
        cmd: sudo
            .iter()
            .chain(args)
            .map(|arg| (*arg).to_owned())
            .collect(),
        env: None,
        cwd: None,
    }
}

/// `$1`: the folder, `$2`: what it has to be inside of. Where it is in there; the commit it is at and
/// whether anything is changed on top; then its files: size and path. Links are not followed, and what starts with a dot
/// (`.git`, `.env`) is never part of it.
const LIST: &str = r#"cd -- "$1" 2>/dev/null || exit 3
at=$(pwd -P); root=$(cd -- "$2" && pwd -P); case "$at/" in "$root"/*) ;; *) exit 4 ;; esac
at=${at#"$root"}; printf '%s\n' "${at#/}"
git() { command git -c safe.directory='*' "$@" 2>/dev/null; }
commit=$(git rev-parse HEAD); [ -n "$commit" ] && [ -n "$(git status --porcelain | head -n 1)" ] && commit="$commit +"
printf '%s\n' "$commit"
find . -name '.?*' -prune -o -name node_modules -prune -o -type f -printf '%s\t%P\n' | head -n "$3""#;

/// `$1`: the folder; the rest: files in it. One line of base64 for each.
const READ: &str = r#"cd -- "$1" || exit 3; shift
for f in "$@"; do [ -f "$f" ] && [ ! -L "$f" ] || exit 5; base64 -w 0 -- "$f" || exit 5; echo; done"#;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct File {
    pub path: String,
    pub bytes: Vec<u8>,
}

/// An app as it was read: its files, the front page among them, and the commit it was built at.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct App {
    /// The folder, from the root: `repo/dist`.
    pub place: String,
    pub files: Vec<File>,
    pub commit: Option<String>,
    /// Whether the repo had changes on top of `commit`.
    pub changed: bool,
}

fn refuse(message: impl Into<String>) -> ApiError {
    ApiError::invalid_request(message)
}

/// `folder` as a path in the workspace: from the root, or from [`ROOT`].
fn placed(folder: &str, root: &str) -> Result<String, ApiError> {
    let folder = folder.trim().trim_end_matches('/');
    if folder.is_empty() || folder.len() > 1000 || folder.chars().any(char::is_control) {
        return Err(refuse(
            "folder is the path of the folder with the built app",
        ));
    }
    Ok(if folder.starts_with('/') {
        folder.to_owned()
    } else {
        format!("{root}/{folder}")
    })
}

fn listed(line: &str) -> Option<(usize, &str)> {
    let (size, path) = line.split_once('\t')?;
    let fine = !path.is_empty()
        && path.chars().count() <= PATH_MAX
        && !path.chars().any(|c| c.is_control() || c == '\\')
        && !path.split('/').any(|part| part.is_empty() || part == "..");
    if !fine {
        return None;
    }
    Some((size.parse().ok()?, path))
}

/// Reads the app in `folder`, which has to be inside `root`.
pub async fn read(shell: &impl Shell, folder: &str, root: &str) -> Result<App, ApiError> {
    let folder = placed(folder, root)?;
    // Each file may have two packed twins, which don't count.
    let most = (3 * FILES_MAX + 1).to_string();
    let (code, list) = shell.run(LIST, &[&folder, root, &most]).await?;
    match code {
        0 => {}
        3 => return Err(refuse(format!("there is no folder {folder}"))),
        4 => return Err(refuse(format!("{folder} is not a folder inside {root}"))),
        code => {
            return Err(ApiError::internal(format!(
                "apps: the workspace's list ended with {code}"
            )));
        }
    }
    let mut lines = list.lines();
    let place = lines.next().unwrap_or_default().to_owned();
    let commit = lines.next().unwrap_or_default();
    let (commit, changed) = match commit.strip_suffix(" +") {
        Some(commit) => (commit, true),
        None => (commit, false),
    };
    let mut all = Vec::new();
    for line in lines {
        all.push(listed(line).ok_or_else(|| {
            refuse("a file in it has a name that can't be part of a web address: rename it")
        })?);
    }
    if !all.iter().any(|(_, path)| *path == "index.html") {
        return Err(refuse(format!(
            "{folder} has no index.html at its top. Build the app first, and give the folder the build \
             writes to"
        )));
    }
    // What a build packs for a server of its own (`app.js.br` beside `app.js`): nobody here asks for it.
    let paths: std::collections::HashSet<&str> = all.iter().map(|(_, path)| *path).collect();
    all.retain(|(_, path)| {
        let whole = path.strip_suffix(".br").or(path.strip_suffix(".gz"));
        whole.is_none_or(|whole| !paths.contains(whole))
    });
    if all.len() > FILES_MAX {
        return Err(refuse(format!(
            "it has more than {FILES_MAX} files. Give the folder of the built app, not of its source"
        )));
    }
    let total: usize = all.iter().map(|(size, _)| size).sum();
    if total > BYTES_MAX {
        return Err(refuse(format!(
            "its files are {} MB together, and a preview holds {} MB",
            total.div_ceil(1 << 20),
            BYTES_MAX >> 20
        )));
    }
    let mut files = Vec::with_capacity(all.len());
    let mut rest = all.as_slice();
    while !rest.is_empty() {
        let mut bytes = 0;
        let some = rest
            .iter()
            .take(GO_FILES)
            .take_while(|(size, _)| {
                bytes += size;
                bytes <= GO_BYTES
            })
            .count()
            .max(1);
        let (now, later) = rest.split_at(some);
        rest = later;
        let mut args = vec![folder.as_str()];
        args.extend(now.iter().map(|(_, path)| *path));
        let (code, text) = shell.run(READ, &args).await?;
        let mut read = text.lines();
        for (size, path) in now {
            // Written to meanwhile, or not to be read: what people open is one state of it.
            let bytes = read
                .next()
                .filter(|_| code == 0)
                .and_then(|line| STANDARD.decode(line).ok())
                .filter(|bytes| bytes.len() == *size)
                .ok_or_else(|| {
                    refuse(format!(
                        "{path} changed or went away while it was read. Call this again once the build \
                         has finished"
                    ))
                })?;
            if let Some(why) = kinds::holds_secret(path, &bytes) {
                return Err(refuse(format!(
                    "{path} {why}. People open these files, so take it out of the app, and tell the \
                     person if it was a real one"
                )));
            }
            files.push(File {
                path: (*path).to_owned(),
                bytes,
            });
        }
    }
    Ok(App {
        place,
        files,
        commit: Some(commit.to_owned()).filter(|commit| !commit.is_empty()),
        changed,
    })
}
