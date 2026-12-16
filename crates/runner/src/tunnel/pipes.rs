//! The runner end of `sm connect` (docs/specs/connect.md §4): each `exec_open` runs
//! `sh -c <line>` with piped stdio and streams it back as `exec_*` frames. Off unless the
//! machine opted in ([`ConnectPolicy`]); every pipe is written to the local audit log.

use std::collections::HashMap;
use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as B64;
use protocol::connect::{ACK_EVERY, MAX_CHUNK, MAX_PIPES, WINDOW};
use protocol::tunnel::{ConnectFrom, ExecErrorCode, Frame};
use serde_json::json;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::sync::{Notify, mpsc};

use crate::trust::Audit;

/// How long a killed pipe gets between `SIGTERM` and `SIGKILL` (§4).
const KILL_GRACE: Duration = Duration::from_secs(2);
/// Longest part of a line kept in the audit log (§2).
const AUDIT_LINE_BYTES: usize = 512;

/// The machine opted in to `sm connect` (§2 check 1).
#[derive(Debug, Clone)]
pub struct ConnectPolicy {
    pub audit: Audit,
}

enum Input {
    Data(Vec<u8>),
    Eof,
    Ack(u64),
    Kill,
}

/// The live pipes of this runner. Frames for the hub come out of [`Pipes::recv`].
pub(crate) struct Pipes {
    policy: Option<ConnectPolicy>,
    live: HashMap<String, mpsc::UnboundedSender<Input>>,
    up_tx: mpsc::UnboundedSender<Frame>,
    up_rx: mpsc::UnboundedReceiver<Frame>,
}

impl Pipes {
    pub(crate) fn new(policy: Option<ConnectPolicy>) -> Self {
        let (up_tx, up_rx) = mpsc::unbounded_channel();
        Self {
            policy,
            live: HashMap::new(),
            up_tx,
            up_rx,
        }
    }

    pub(crate) fn set_policy(&mut self, policy: Option<ConnectPolicy>) {
        self.policy = policy;
    }

    /// The next frame for the hub. A pipe's last frame (`exec_exit`, `exec_error`) also forgets it.
    pub(crate) async fn recv(&mut self) -> Frame {
        loop {
            // `up_tx` lives in `self`, so the channel never closes.
            let Some(frame) = self.up_rx.recv().await else {
                std::future::pending::<()>().await;
                continue;
            };
            if let Frame::ExecExit { stream_id, .. } | Frame::ExecError { stream_id, .. } = &frame {
                self.live.remove(stream_id);
            }
            return frame;
        }
    }

    /// One down `exec_*` frame. Frames for an unknown pipe are dropped (§4).
    pub(crate) fn handle(&mut self, frame: Frame) {
        let (stream_id, input) = match frame {
            Frame::ExecOpen {
                stream_id,
                line,
                from,
            } => return self.open(stream_id, line, from),
            Frame::ExecIn { stream_id, data } => match B64.decode(data.as_bytes()) {
                Ok(bytes) if bytes.len() <= MAX_CHUNK => (stream_id, Input::Data(bytes)),
                _ => {
                    self.fail(&stream_id, ExecErrorCode::Protocol, "bad stdin chunk");
                    (stream_id, Input::Kill)
                }
            },
            Frame::ExecEof { stream_id } => (stream_id, Input::Eof),
            Frame::ExecAck { stream_id, bytes } => (stream_id, Input::Ack(bytes)),
            Frame::ExecKill { stream_id } => (stream_id, Input::Kill),
            _ => return,
        };
        if let Some(pipe) = self.live.get(&stream_id) {
            let _ = pipe.send(input);
        }
    }

    /// The tunnel connection ended: every pipe dies with it (§4).
    pub(crate) fn abort_all(&mut self) {
        for (_, pipe) in self.live.drain() {
            let _ = pipe.send(Input::Kill);
        }
    }

    fn fail(&self, stream_id: &str, code: ExecErrorCode, message: &str) {
        let _ = self.up_tx.send(Frame::ExecError {
            stream_id: stream_id.to_owned(),
            code,
            message: message.to_owned(),
        });
    }

    fn open(&mut self, stream_id: String, line: String, from: ConnectFrom) {
        let Some(policy) = &self.policy else {
            return self.fail(
                &stream_id,
                ExecErrorCode::ConnectOff,
                "sm connect is off on this machine; run `sm rc --allow-connect` there, or set \
                 \"allow_connect\": true in its sm settings.json",
            );
        };
        if self.live.contains_key(&stream_id) {
            return self.fail(
                &stream_id,
                ExecErrorCode::Protocol,
                "this pipe is already open",
            );
        }
        if self.live.len() >= MAX_PIPES {
            return self.fail(
                &stream_id,
                ExecErrorCode::TooMany,
                "too many sm connect pipes",
            );
        }
        let mut end = line.len().min(AUDIT_LINE_BYTES);
        while !line.is_char_boundary(end) {
            end -= 1;
        }
        policy.audit.record(
            "connect_open",
            json!({
                "stream_id": stream_id,
                "from_machine_id": from.machine_id,
                "from_machine_name": from.machine_name,
                "line": &line[..end],
            }),
        );
        let (tx, rx) = mpsc::unbounded_channel();
        self.live.insert(stream_id.clone(), tx);
        let up = self.up_tx.clone();
        let audit = policy.audit.clone();
        tokio::spawn(run_pipe(stream_id, line, rx, up, audit));
    }
}

/// The output window shared by stdout and stderr (§3 flow control).
struct Window {
    sent: AtomicU64,
    acked: AtomicU64,
    moved: Notify,
}

async fn run_pipe(
    stream_id: String,
    line: String,
    mut input: mpsc::UnboundedReceiver<Input>,
    up: mpsc::UnboundedSender<Frame>,
    audit: Audit,
) {
    let home = std::env::var_os("HOME").unwrap_or_else(|| "/".into());
    let mut command = tokio::process::Command::new("sh");
    command
        .arg("-c")
        .arg(&line)
        .current_dir(&home)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    // The runner's own settings and secrets stay with the runner (§4).
    for (key, _) in std::env::vars_os() {
        if key.to_string_lossy().starts_with("SM_") {
            command.env_remove(key);
        }
    }
    #[cfg(unix)]
    command.process_group(0);
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(error) => {
            let _ = up.send(Frame::ExecError {
                stream_id: stream_id.clone(),
                code: ExecErrorCode::SpawnFailed,
                message: format!("cannot start sh: {error}"),
            });
            audit.record(
                "connect_exit",
                json!({ "stream_id": stream_id, "error": "spawn_failed" }),
            );
            return;
        }
    };
    let pid = child.id();
    let _ = up.send(Frame::ExecOpened {
        stream_id: stream_id.clone(),
    });

    let window = Arc::new(Window {
        sent: AtomicU64::new(0),
        acked: AtomicU64::new(0),
        moved: Notify::new(),
    });
    let mut readers = Vec::new();
    if let Some(stdout) = child.stdout.take() {
        readers.push(tokio::spawn(read_out(
            stdout,
            1,
            stream_id.clone(),
            up.clone(),
            Arc::clone(&window),
        )));
    }
    if let Some(stderr) = child.stderr.take() {
        readers.push(tokio::spawn(read_out(
            stderr,
            2,
            stream_id.clone(),
            up.clone(),
            Arc::clone(&window),
        )));
    }
    // stdin has its own task, so a process that is not reading never stalls the acks.
    let (stdin_tx, mut stdin_rx) = mpsc::unbounded_channel::<Option<Vec<u8>>>();
    if let Some(mut stdin) = child.stdin.take() {
        let up = up.clone();
        let stream_id = stream_id.clone();
        tokio::spawn(async move {
            let (mut taken, mut acked) = (0u64, 0u64);
            while let Some(Some(bytes)) = stdin_rx.recv().await {
                if stdin.write_all(&bytes).await.is_err() {
                    break;
                }
                taken += bytes.len() as u64;
                if taken - acked >= ACK_EVERY || stdin_rx.is_empty() {
                    acked = taken;
                    let _ = up.send(Frame::ExecAck {
                        stream_id: stream_id.clone(),
                        bytes: taken,
                    });
                }
            }
            let _ = stdin.shutdown().await;
        });
    }
    let mut stdin_tx = Some(stdin_tx);

    let mut status = None;
    let mut input_open = true;
    let mut killed = false;
    let wait = child.wait();
    tokio::pin!(wait);
    while status.is_none() {
        tokio::select! {
            done = &mut wait => status = Some(done),
            message = input.recv(), if input_open => match message {
                Some(Input::Data(bytes)) => {
                    if let Some(tx) = &stdin_tx {
                        let _ = tx.send(Some(bytes));
                    }
                }
                Some(Input::Eof) => {
                    if let Some(tx) = stdin_tx.take() {
                        let _ = tx.send(None);
                    }
                }
                Some(Input::Ack(bytes)) => {
                    window.acked.fetch_max(bytes, Ordering::AcqRel);
                    window.moved.notify_waiters();
                }
                Some(Input::Kill) | None => {
                    input_open = message.is_some();
                    if !killed {
                        killed = true;
                        kill_group(pid);
                    }
                }
            },
        }
    }
    drop(stdin_tx);
    // A killed pipe's readers may wait on a window nobody acks any more.
    if killed {
        window.acked.store(u64::MAX, Ordering::Release);
        window.moved.notify_waiters();
    }
    // Output may still be in flight: keep taking acks until both streams reach end of file.
    let drained = futures_util::future::join_all(readers);
    tokio::pin!(drained);
    loop {
        tokio::select! {
            _ = &mut drained => break,
            message = input.recv(), if input_open => match message {
                Some(Input::Ack(bytes)) => {
                    window.acked.fetch_max(bytes, Ordering::AcqRel);
                    window.moved.notify_waiters();
                }
                Some(Input::Kill) | None => {
                    input_open = message.is_some();
                    window.acked.store(u64::MAX, Ordering::Release);
                    window.moved.notify_waiters();
                    kill_group(pid);
                }
                Some(_) => {}
            },
        }
    }
    let code = match status {
        Some(Ok(status)) => exit_code(status),
        _ => protocol::connect::PIPE_FAILED,
    };
    audit.record(
        "connect_exit",
        json!({ "stream_id": stream_id, "code": code }),
    );
    let _ = up.send(Frame::ExecExit { stream_id, code });
}

async fn read_out(
    mut from: impl AsyncRead + Unpin,
    fd: u8,
    stream_id: String,
    up: mpsc::UnboundedSender<Frame>,
    window: Arc<Window>,
) {
    let mut buf = vec![0u8; MAX_CHUNK];
    loop {
        let n = match from.read(&mut buf).await {
            Ok(0) | Err(_) => return,
            Ok(n) => n,
        };
        loop {
            let moved = window.moved.notified();
            let in_flight = window
                .sent
                .load(Ordering::Acquire)
                .saturating_sub(window.acked.load(Ordering::Acquire));
            if in_flight + n as u64 <= WINDOW {
                break;
            }
            moved.await;
        }
        window.sent.fetch_add(n as u64, Ordering::AcqRel);
        let frame = Frame::ExecOut {
            stream_id: stream_id.clone(),
            fd,
            data: B64.encode(&buf[..n]),
        };
        if up.send(frame).is_err() {
            return;
        }
    }
}

/// `SIGTERM` to the pipe's process group, `SIGKILL` after [`KILL_GRACE`] (§4).
fn kill_group(pid: Option<u32>) {
    #[cfg(unix)]
    if let Some(pid) = pid.and_then(|pid| i32::try_from(pid).ok()) {
        // SAFETY: kill(2) on our own child's process group; no memory is touched.
        unsafe {
            libc::kill(-pid, libc::SIGTERM);
        }
        tokio::spawn(async move {
            tokio::time::sleep(KILL_GRACE).await;
            // SAFETY: as above.
            unsafe {
                libc::kill(-pid, libc::SIGKILL);
            }
        });
    }
    #[cfg(not(unix))]
    let _ = pid;
}

/// The exit code as ssh reports it: the code, or 128 + the signal (§1).
fn exit_code(status: std::process::ExitStatus) -> i32 {
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        if let Some(signal) = status.signal() {
            return 128 + signal;
        }
    }
    status.code().unwrap_or(protocol::connect::PIPE_FAILED)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn from() -> ConnectFrom {
        ConnectFrom {
            machine_id: "m_caller".into(),
            machine_name: "laptop".into(),
            user_id: "u_1".into(),
        }
    }

    fn open(pipes: &mut Pipes, id: &str, line: &str) {
        pipes.handle(Frame::ExecOpen {
            stream_id: id.into(),
            line: line.into(),
            from: from(),
        });
    }

    /// Reads frames until `id`'s last one: (stdout, stderr, exit code or error code).
    async fn run(pipes: &mut Pipes, id: &str) -> (Vec<u8>, Vec<u8>, Result<i32, ExecErrorCode>) {
        let (mut out, mut err) = (Vec::new(), Vec::new());
        loop {
            let frame = tokio::time::timeout(Duration::from_secs(20), pipes.recv())
                .await
                .expect("pipe went quiet");
            match frame {
                Frame::ExecOut {
                    stream_id,
                    fd,
                    data,
                } if stream_id == id => {
                    let bytes = B64.decode(data).unwrap();
                    if fd == 1 {
                        out.extend(bytes)
                    } else {
                        err.extend(bytes)
                    }
                }
                Frame::ExecExit { stream_id, code } if stream_id == id => {
                    return (out, err, Ok(code));
                }
                Frame::ExecError {
                    stream_id, code, ..
                } if stream_id == id => {
                    return (out, err, Err(code));
                }
                _ => {}
            }
        }
    }

    fn policy(dir: &tempfile::TempDir) -> Option<ConnectPolicy> {
        Some(ConnectPolicy {
            audit: Audit::new(dir.path()),
        })
    }

    #[tokio::test]
    async fn a_machine_that_did_not_opt_in_refuses() {
        let mut pipes = Pipes::new(None);
        open(&mut pipes, "cx_1", "echo hi");
        let (_, _, end) = run(&mut pipes, "cx_1").await;
        assert_eq!(end, Err(ExecErrorCode::ConnectOff));
    }

    #[tokio::test]
    async fn stdin_reaches_the_command_and_its_output_and_exit_come_back() {
        let dir = tempfile::tempdir().unwrap();
        let mut pipes = Pipes::new(policy(&dir));
        open(&mut pipes, "cx_1", "echo out; echo err >&2; cat; exit 7");
        pipes.handle(Frame::ExecIn {
            stream_id: "cx_1".into(),
            data: B64.encode(b"from stdin\n"),
        });
        pipes.handle(Frame::ExecEof {
            stream_id: "cx_1".into(),
        });
        let (out, err, end) = run(&mut pipes, "cx_1").await;
        assert_eq!(String::from_utf8(out).unwrap(), "out\nfrom stdin\n");
        assert_eq!(String::from_utf8(err).unwrap(), "err\n");
        assert_eq!(end, Ok(7));
        let log = std::fs::read_to_string(dir.path().join("audit.jsonl")).unwrap_or_default();
        assert!(
            log.contains("connect_open") && log.contains("connect_exit"),
            "{log}"
        );
        assert!(log.contains("m_caller"), "{log}");
    }

    #[tokio::test]
    async fn the_connect_env_of_the_runner_does_not_leak_into_the_command() {
        let dir = tempfile::tempdir().unwrap();
        let mut pipes = Pipes::new(policy(&dir));
        // SAFETY: tests in this module don't read SM_* themselves.
        unsafe { std::env::set_var("SM_CONNECT_TEST_SECRET", "x") };
        open(&mut pipes, "cx_1", "echo \"[${SM_CONNECT_TEST_SECRET:-}]\"");
        pipes.handle(Frame::ExecEof {
            stream_id: "cx_1".into(),
        });
        let (out, _, end) = run(&mut pipes, "cx_1").await;
        assert_eq!(String::from_utf8(out).unwrap(), "[]\n");
        assert_eq!(end, Ok(0));
    }

    #[tokio::test]
    async fn a_kill_ends_the_whole_process_group() {
        let dir = tempfile::tempdir().unwrap();
        let mut pipes = Pipes::new(policy(&dir));
        open(&mut pipes, "cx_1", "sleep 30 & sleep 30");
        // Let it start.
        match tokio::time::timeout(Duration::from_secs(10), pipes.recv())
            .await
            .unwrap()
        {
            Frame::ExecOpened { .. } => {}
            other => panic!("expected exec_opened, got {other:?}"),
        }
        pipes.handle(Frame::ExecKill {
            stream_id: "cx_1".into(),
        });
        let started = std::time::Instant::now();
        let (_, _, end) = run(&mut pipes, "cx_1").await;
        assert_eq!(end, Ok(128 + libc::SIGTERM));
        assert!(started.elapsed() < Duration::from_secs(10));
    }

    #[tokio::test]
    async fn a_ninth_pipe_is_refused_and_a_repeated_id_is_a_protocol_error() {
        let dir = tempfile::tempdir().unwrap();
        let mut pipes = Pipes::new(policy(&dir));
        for i in 0..MAX_PIPES {
            open(&mut pipes, &format!("cx_{i}"), "sleep 30");
        }
        open(&mut pipes, "cx_0", "true");
        open(&mut pipes, "cx_over", "true");
        let mut errors = Vec::new();
        while errors.len() < 2 {
            if let Frame::ExecError {
                stream_id, code, ..
            } = tokio::time::timeout(Duration::from_secs(10), pipes.recv())
                .await
                .unwrap()
            {
                errors.push((stream_id, code));
            }
        }
        assert!(
            errors.contains(&("cx_0".into(), ExecErrorCode::Protocol)),
            "{errors:?}"
        );
        assert!(
            errors.contains(&("cx_over".into(), ExecErrorCode::TooMany)),
            "{errors:?}"
        );
        pipes.abort_all();
    }
}
