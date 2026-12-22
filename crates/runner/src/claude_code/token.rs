//! The owner's long-lived Claude Code token (M4-008c): made with `claude setup-token` in the
//! workspace terminal, kept on the workspace's own disk, never shown and never sent anywhere.
//!
//! `claude setup-token` "Prints the token to the terminal without saving it" (CLI reference). The
//! workspace terminal's bytes travel through the A2A Worker and the hub to the person's phone, and
//! the token must not. So the terminal's `setup-token` program is `sm claude-setup-token`
//! ([`run_setup_token`]): it runs `claude setup-token` in a pseudo-terminal of its own inside the
//! sandbox, passes the sign-in URL and the person's keystrokes through, and keeps the token out of
//! what it passes back ([`Redactor`]). It writes the token to the token file (mode 0600, in a
//! 0700 directory) and prints only that it did.
//!
//! [`run_claude`] (`sm claude-exec`) is the terminal's `claude` and `continue` programs: it reads
//! the file and starts the unmodified `claude` with the token in its environment.

use std::io::{Read, Write};
use std::path::Path;

/// The prefix of a Claude OAuth token (`sk-ant-oat01-...`). Any `sk-ant-` run is hidden.
const TOKEN_PREFIX: &[u8] = b"sk-ant-";
/// A run of token characters at least this long, after the person has sent the code, is hidden:
/// the fail-safe for a token in a form this module does not know.
const LONG_RUN: usize = 32;
/// What stands in for anything hidden.
pub const HIDDEN: &str = "[hidden by Laelaps]";

fn token_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'-' || b == b'_'
}

/// Whether `text` is a token as `claude setup-token` makes them: `sk-ant-` then token characters.
pub fn looks_like_token(text: &str) -> bool {
    text.len() > TOKEN_PREFIX.len() + 16
        && text.as_bytes().starts_with(TOKEN_PREFIX)
        && text.bytes().all(token_char)
}

/// Reads a token file: the first line, trimmed, if it is a token. Anything else is none.
pub fn read(path: &Path) -> Option<String> {
    let text = std::fs::read_to_string(path).ok()?;
    let token = text.lines().next()?.trim();
    looks_like_token(token).then(|| token.to_owned())
}

/// Writes `token` to `path` (mode 0600, its directory 0700), replacing any older one atomically.
pub fn save(path: &Path, token: &str) -> std::io::Result<()> {
    use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
    let dir = path
        .parent()
        .ok_or_else(|| std::io::Error::other("token path has no directory"))?;
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)?;
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
    let tmp = dir.join(".oauth-token.tmp");
    let _ = std::fs::remove_file(&tmp);
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&tmp)?;
    file.write_all(token.as_bytes())?;
    file.write_all(b"\n")?;
    file.sync_all()?;
    std::fs::rename(&tmp, path)
}

/// Filters what `claude setup-token` prints before it reaches the workspace terminal.
///
/// - Any `sk-ant-...` run is kept back: its characters are collected as the token and
///   [`HIDDEN`] goes out in their place.
/// - Once the person has sent something (pasted the code and pressed Enter, [`Redactor::input`]),
///   any run of 32 or more token characters is hidden too, so a token in another form never goes
///   out. Before that the sign-in URL (whose query holds long runs) passes as it is.
/// - Bytes that may still turn out to be part of a run are held until the run ends.
#[derive(Debug, Default)]
pub struct Redactor {
    /// Bytes held back: a run of token characters not yet ended.
    run: Vec<u8>,
    sent: bool,
    typed: usize,
    token: Option<String>,
}

impl Redactor {
    pub fn new() -> Self {
        Self::default()
    }

    /// The person's keystrokes, as they go to `claude`: after some typing, Enter counts as
    /// having sent the code.
    pub fn input(&mut self, bytes: &[u8]) {
        for &b in bytes {
            if b == b'\r' || b == b'\n' {
                if self.typed >= 8 {
                    self.sent = true;
                }
            } else {
                self.typed += 1;
            }
        }
    }

    /// The token, once one went by.
    pub fn token(&self) -> Option<&str> {
        self.token.as_deref()
    }

    /// Takes output from `claude`; returns what may go to the terminal now.
    pub fn output(&mut self, bytes: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(bytes.len());
        for &b in bytes {
            if token_char(b) {
                self.run.push(b);
            } else {
                self.end_run(&mut out);
                out.push(b);
            }
        }
        // A run that cannot be a token's start, before the code is sent, need not wait.
        if !self.sent && !self.run.is_empty() && !could_start_token(&self.run) {
            out.append(&mut self.run);
        }
        out
    }

    /// The output still held back, when `claude` has exited.
    pub fn finish(&mut self) -> Vec<u8> {
        let mut out = Vec::new();
        self.end_run(&mut out);
        out
    }

    fn end_run(&mut self, out: &mut Vec<u8>) {
        if self.run.is_empty() {
            return;
        }
        let run = std::mem::take(&mut self.run);
        if let Some(at) = find(&run, TOKEN_PREFIX) {
            out.extend_from_slice(&run[..at]);
            let token = String::from_utf8_lossy(&run[at..]).into_owned();
            if looks_like_token(&token) {
                self.token = Some(token);
            }
            out.extend_from_slice(HIDDEN.as_bytes());
        } else if self.sent && run.len() >= LONG_RUN {
            out.extend_from_slice(HIDDEN.as_bytes());
        } else {
            out.extend_from_slice(&run);
        }
    }
}

/// Whether some token-character run could still grow into one holding `sk-ant-`: it ends in a
/// prefix of it, or already holds it.
fn could_start_token(run: &[u8]) -> bool {
    find(run, TOKEN_PREFIX).is_some()
        || (1..TOKEN_PREFIX.len()).any(|n| run.ends_with(&TOKEN_PREFIX[..n]))
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

/// Raw mode for the terminal on stdin (cfmakeraw), put back on drop: keystrokes, Ctrl-C included,
/// go to the inner terminal as they are typed.
struct Raw(Option<libc::termios>);

impl Raw {
    fn enable() -> Self {
        let fd = libc::STDIN_FILENO;
        let mut term = std::mem::MaybeUninit::<libc::termios>::uninit();
        // SAFETY: `tcgetattr` fills the struct when it returns 0, which is checked.
        if unsafe { libc::tcgetattr(fd, term.as_mut_ptr()) } != 0 {
            return Self(None);
        }
        // SAFETY: initialised by the successful call above.
        let saved = unsafe { term.assume_init() };
        let mut raw = saved;
        // SAFETY: `raw` is a complete termios.
        unsafe { libc::cfmakeraw(&mut raw) };
        // SAFETY: as above, on the descriptor it was read from.
        if unsafe { libc::tcsetattr(fd, libc::TCSANOW, &raw) } != 0 {
            return Self(None);
        }
        Self(Some(saved))
    }
}

impl Drop for Raw {
    fn drop(&mut self) {
        if let Some(saved) = self.0 {
            // SAFETY: puts back what `enable` read from the same descriptor.
            unsafe { libc::tcsetattr(libc::STDIN_FILENO, libc::TCSANOW, &saved) };
        }
    }
}

/// `sm claude-setup-token`: runs `claude setup-token` with the token kept out of the terminal
/// (see the module docs), then saves it to `config_dir`'s token file. Exit code 0 once a token is
/// saved, 1 otherwise.
pub fn run_setup_token(claude: &Path, config_dir: &Path) -> anyhow::Result<i32> {
    use portable_pty::{CommandBuilder, PtySize, native_pty_system};

    let pair = native_pty_system().openpty(PtySize {
        rows: 24,
        // Wide, so the token is printed on one line and never wrapped.
        cols: 500,
        pixel_width: 0,
        pixel_height: 0,
    })?;
    let mut command = CommandBuilder::new(claude);
    command.arg("setup-token");
    command.env("CLAUDE_CONFIG_DIR", config_dir);
    for name in super::CREDENTIAL_ENV {
        command.env_remove(name);
    }
    for (name, value) in super::QUIET_ENV {
        command.env(name, value);
    }
    if let Ok(cwd) = std::env::current_dir() {
        command.cwd(cwd);
    }
    let mut child = pair.slave.spawn_command(command)?;
    drop(pair.slave);
    let mut reader = pair.master.try_clone_reader()?;
    let mut writer = pair.master.take_writer()?;
    let redactor = std::sync::Arc::new(std::sync::Mutex::new(Redactor::new()));

    let raw = Raw::enable();
    // Keystrokes: stdin to the inner terminal. The thread ends with the process.
    let typing = std::sync::Arc::clone(&redactor);
    std::thread::spawn(move || {
        let mut stdin = std::io::stdin().lock();
        let mut buf = [0u8; 1024];
        while let Ok(n) = stdin.read(&mut buf) {
            if n == 0 {
                break;
            }
            typing
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .input(&buf[..n]);
            if writer.write_all(&buf[..n]).is_err() {
                break;
            }
        }
    });
    let mut stdout = std::io::stdout().lock();
    let mut buf = [0u8; 4096];
    loop {
        let n = match reader.read(&mut buf) {
            Ok(0) | Err(_) => break,
            Ok(n) => n,
        };
        let out = redactor
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .output(&buf[..n]);
        stdout.write_all(&out)?;
        stdout.flush()?;
    }
    let _ = child.wait();
    let mut redactor = redactor
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let rest = redactor.finish();
    stdout.write_all(&rest)?;
    drop(raw);
    let path = config_dir.join(super::TOKEN_FILE);
    let code = match redactor.token() {
        Some(token) => {
            save(&path, token)?;
            writeln!(
                stdout,
                "\r\nLaelaps saved this token in the workspace ({}), mode 0600, and did not show \
                 it. Tasks in this workspace, and new workspaces you copy its login to, use it.\r",
                path.display()
            )?;
            0
        }
        None => {
            writeln!(
                stdout,
                "\r\nNo token was saved. Run setup-token again to try once more.\r"
            )?;
            1
        }
    };
    stdout.flush()?;
    Ok(code)
}

/// `sm claude-exec [args...]`: the unmodified `claude` with `args`, signed in with the token file
/// when it holds one (the terminal's `claude` and `continue` programs). Replaces this process.
pub fn run_claude(claude: &Path, config_dir: &Path, args: &[String]) -> anyhow::Error {
    use std::os::unix::process::CommandExt;
    let mut cmd = std::process::Command::new(claude);
    cmd.args(args).env("CLAUDE_CONFIG_DIR", config_dir);
    for name in super::CREDENTIAL_ENV {
        cmd.env_remove(name);
    }
    for (name, value) in super::QUIET_ENV {
        cmd.env(name, value);
    }
    if let Some(token) = read(&config_dir.join(super::TOKEN_FILE)) {
        cmd.env("CLAUDE_CODE_OAUTH_TOKEN", token);
    }
    anyhow::Error::from(cmd.exec())
}

#[cfg(test)]
mod tests {
    use super::*;

    const TOKEN: &str =
        "sk-ant-oat01-AbCdEfGhIjKlMnOpQrStUvWxYz0123456789_-AbCdEfGhIjKlMnOpQrStUvWxYz";

    fn run(r: &mut Redactor, chunks: &[&[u8]]) -> String {
        let mut out = Vec::new();
        for c in chunks {
            out.extend(r.output(c));
        }
        out.extend(r.finish());
        String::from_utf8(out).unwrap()
    }

    #[test]
    fn the_token_is_kept_and_never_passed_on_even_split_across_reads() {
        let printed = format!(
            "\x1b[32mYour OAuth token (valid for 1 year):\x1b[0m\r\n\r\n{TOKEN}\r\n\r\nStore this token securely.\r\n"
        );
        let bytes = printed.as_bytes();
        for split in [1, 3, 7, 50, bytes.len()] {
            let mut r = Redactor::new();
            r.input(b"code-from-browser#state\r");
            let chunks: Vec<&[u8]> = bytes.chunks(split).collect();
            let shown = run(&mut r, &chunks);
            assert!(!shown.contains("sk-ant"), "split {split}: {shown}");
            assert!(!shown.contains("AbCdEfGh"), "split {split}");
            assert!(shown.contains(HIDDEN) && shown.contains("Store this token securely."));
            assert_eq!(r.token(), Some(TOKEN), "split {split}");
        }
    }

    #[test]
    fn the_sign_in_url_passes_before_the_code_is_sent() {
        let url = "https://claude.ai/oauth/authorize?code=true&client_id=9d1c250a-e61b-44d9-88ed-5944d1962f5e&code_challenge=Zx8w3mKq7Lr2Vt9Pb4Nc6Hy1Js5Df0GaQeWuXoTiRk";
        let mut r = Redactor::new();
        let shown = run(&mut r, &[format!("Browser didn't open? Use the url below:\r\n\r\n{url}\r\n\r\nPaste code here if prompted > ").as_bytes()]);
        assert!(shown.contains(url), "{shown}");
        assert_eq!(r.token(), None);
    }

    #[test]
    fn after_the_code_is_sent_long_runs_are_hidden() {
        let mut r = Redactor::new();
        r.input(b"abc");
        r.input(b"\r"); // too little typed: not yet sent
        let other = "Zx8w3mKq7Lr2Vt9Pb4Nc6Hy1Js5Df0GaQeWuXoTiRk";
        assert!(run(&mut r, &[other.as_bytes(), b"\n"]).contains(other));
        r.input(b"pasted-code-1234\r");
        let shown = run(&mut r, &[b"token: ", other.as_bytes(), b" ok\n"]);
        assert!(!shown.contains(other), "{shown}");
        assert!(shown.contains("token: ") && shown.contains(" ok"));
        // Short words still pass.
        assert!(run(&mut r, &[b"Login successful\r\n"]).contains("Login successful"));
    }

    #[test]
    fn the_file_is_0600_and_only_a_token_is_read_back() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("laelaps/oauth-token");
        save(&path, TOKEN).unwrap();
        assert_eq!(read(&path).as_deref(), Some(TOKEN));
        let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        let dmode = std::fs::metadata(path.parent().unwrap())
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(dmode, 0o700);
        save(&path, TOKEN).unwrap(); // replaced, not refused
        std::fs::write(&path, "not a token\n").unwrap();
        assert_eq!(read(&path), None);
        assert!(!looks_like_token("sk-ant-short"));
    }
}
