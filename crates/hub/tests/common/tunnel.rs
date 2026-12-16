//! A minimal WebSocket client on `std::net` and a runner as tunnel.md §4 describes it, with the
//! protocol crate's own `Sender` / `Receiver`, so the tests also show what a runner must do.

use std::io::{Read, Write};
use std::net::{Shutdown, TcpStream};
use std::time::{Duration, Instant};

use protocol::tunnel::{Receiver, Sender, Verdict};
use serde_json::{Value, json};

use super::{POLL_TIMEOUT, READ_TIMEOUT, authority, connect, now_ms};

// ---- a minimal WebSocket client ---------------------------------------------------------

/// What the server sent on a WebSocket.
#[derive(Debug, Clone, PartialEq)]
pub enum Msg {
    Json(Value),
    /// A WebSocket close frame with its code.
    Close(Option<u16>),
}

#[derive(Debug)]
pub struct Ws {
    pub stream: TcpStream,
    pub buf: Vec<u8>,
}

impl Ws {
    /// Opens a WebSocket with the given extra headers. `Err` carries the response head when the
    /// server did not answer 101.
    pub fn open(path: &str, headers: &[(&str, &str)]) -> Result<Self, String> {
        let mut stream = connect();
        let mut request = format!(
            "GET {path} HTTP/1.1\r\nHost: {}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\
             Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n",
            authority()
        );
        for (name, value) in headers {
            request.push_str(&format!("{name}: {value}\r\n"));
        }
        request.push_str("\r\n");
        stream.write_all(request.as_bytes()).expect("send upgrade");
        let mut head = Vec::new();
        let mut byte = [0u8; 1];
        while !head.ends_with(b"\r\n\r\n") {
            match stream.read(&mut byte) {
                Ok(1) => head.push(byte[0]),
                other => panic!("connection ended during the upgrade ({other:?}): {head:?}"),
            }
        }
        let head = String::from_utf8_lossy(&head).into_owned();
        if !head.starts_with("HTTP/1.1 101") {
            return Err(head);
        }
        Ok(Self {
            stream,
            buf: Vec::new(),
        })
    }

    /// A subscription to a thread (turn-event.md §6).
    pub fn subscribe(thread: &str) -> Self {
        Self::open(
            &format!("/v1/threads/{thread}/subscribe"),
            &[("Authorization", "Bearer dev")],
        )
        .unwrap_or_else(|head| panic!("subscribe refused: {head}"))
    }

    /// Sends one masked text frame.
    pub fn send_text(&mut self, text: &str) {
        let payload = text.as_bytes();
        let mask = [1u8, 2, 3, 4];
        let mut frame = vec![0x81u8];
        match payload.len() {
            len if len < 126 => frame.push(0x80 | len as u8),
            len if len <= usize::from(u16::MAX) => {
                frame.push(0x80 | 126);
                frame.extend_from_slice(&(len as u16).to_be_bytes());
            }
            len => {
                frame.push(0x80 | 127);
                frame.extend_from_slice(&(len as u64).to_be_bytes());
            }
        }
        frame.extend_from_slice(&mask);
        frame.extend(payload.iter().enumerate().map(|(i, b)| b ^ mask[i % 4]));
        // The peer may already have closed the socket; the caller finds out when it reads.
        let _ = self.stream.write_all(&frame);
    }

    /// The next message, or `None` when nothing arrives within `wait`.
    pub fn recv_within(&mut self, wait: Duration) -> Option<Msg> {
        let deadline = Instant::now() + wait;
        loop {
            if let Some((opcode, payload, used)) = parse_frame(&self.buf) {
                self.buf.drain(..used);
                match opcode {
                    0x1 => {
                        let text = String::from_utf8_lossy(&payload).into_owned();
                        let value = serde_json::from_str(&text)
                            .unwrap_or_else(|error| panic!("frame is not JSON ({error}): {text}"));
                        return Some(Msg::Json(value));
                    }
                    0x8 => {
                        let code = (payload.len() >= 2)
                            .then(|| u16::from_be_bytes([payload[0], payload[1]]));
                        return Some(Msg::Close(code));
                    }
                    _ => continue, // ping / pong / binary: ignore
                }
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return None;
            }
            self.stream
                .set_read_timeout(Some(left.max(Duration::from_millis(1))))
                .expect("set read timeout");
            let mut chunk = [0u8; 8192];
            match self.stream.read(&mut chunk) {
                Ok(0) => return Some(Msg::Close(None)),
                Ok(n) => self.buf.extend_from_slice(&chunk[..n]),
                Err(error)
                    if matches!(
                        error.kind(),
                        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                    ) =>
                {
                    return None;
                }
                Err(_) => return Some(Msg::Close(None)),
            }
        }
    }

    pub fn recv(&mut self) -> Msg {
        self.recv_within(READ_TIMEOUT)
            .unwrap_or_else(|| panic!("no WebSocket message in {READ_TIMEOUT:?}"))
    }

    /// The next JSON message; panics on a close.
    pub fn json(&mut self) -> Value {
        match self.recv() {
            Msg::Json(value) => value,
            Msg::Close(code) => panic!("the server closed the WebSocket ({code:?})"),
        }
    }

    /// Expects `close{code}` and then the WebSocket close frame `ws_code`.
    pub fn expect_close(&mut self, code: &str, ws_code: u16) {
        let frame = self.json();
        assert_eq!(frame["t"], "close", "expected a close frame, got {frame}");
        assert_eq!(frame["code"], code, "close frame: {frame}");
        assert_eq!(self.recv(), Msg::Close(Some(ws_code)));
    }

    /// Drops the TCP connection without a close handshake (a network loss).
    pub fn drop_abruptly(self) {
        let _ = self.stream.shutdown(Shutdown::Both);
    }
}

/// `(opcode, payload, bytes used)` of the first complete frame in `buf`.
pub fn parse_frame(buf: &[u8]) -> Option<(u8, Vec<u8>, usize)> {
    if buf.len() < 2 {
        return None;
    }
    let opcode = buf[0] & 0x0f;
    let masked = buf[1] & 0x80 != 0;
    let mut len = usize::from(buf[1] & 0x7f);
    let mut offset = 2;
    if len == 126 {
        let bytes = buf.get(2..4)?;
        len = usize::from(u16::from_be_bytes([bytes[0], bytes[1]]));
        offset = 4;
    } else if len == 127 {
        let bytes: [u8; 8] = buf.get(2..10)?.try_into().ok()?;
        len = usize::try_from(u64::from_be_bytes(bytes)).ok()?;
        offset = 10;
    }
    if masked {
        offset += 4;
    }
    let payload = buf.get(offset..offset + len)?;
    Some((opcode, payload.to_vec(), offset + len))
}

// ---- the runner side --------------------------------------------------------------------

/// A runner as tunnel.md §4 describes it: an up `Sender` (its outbox), a down `Receiver`, the
/// last resume token.
pub struct Runner {
    pub ws: Ws,
    pub up: Sender<Value>,
    pub down: Receiver,
    pub token: Option<String>,
    pub welcome: Value,
    /// Command frames received, in order, duplicates dropped.
    pub commands: Vec<Value>,
    pub nacks: Vec<Value>,
    /// `interrupt_answer_result` frames received, in order.
    pub results: Vec<Value>,
    /// The thread the test opened on this runner (for `interrupt_answer`).
    pub thread: String,
    pub next_event: u64,
}

/// What survives a restart of the runner process.
pub struct Persisted {
    pub up: Sender<Value>,
    pub token: Option<String>,
    pub last_down: u64,
    pub next_event: u64,
}

pub fn hello(machine: &str, token: Option<&str>, last_down_seq: u64) -> Value {
    json!({
        "t": "hello",
        "proto": 1,
        "machine_id": machine,
        "runner_version": "0.0.0-test",
        "resume_token": token,
        "last_down_seq": last_down_seq,
        "capabilities": {
            "host_mode": "local",
            "harnesses": ["claude"],
            "max_sessions": 4,
            "spawn": ["same_dir"],
            "features": [],
        },
    })
}

pub fn tunnel_path(machine: &str) -> String {
    format!("/v1/machines/{machine}/tunnel")
}

/// Opens the tunnel socket with a credential (subprotocol `sm.tunnel.v1`).
pub fn open_tunnel(machine: &str, credential: Option<&str>) -> Result<Ws, String> {
    let bearer = credential.map(|c| format!("Bearer {c}"));
    let mut headers = vec![("Sec-WebSocket-Protocol", "sm.tunnel.v1")];
    if let Some(bearer) = &bearer {
        headers.push(("Authorization", bearer));
    }
    Ws::open(&tunnel_path(machine), &headers)
}

impl Runner {
    /// A first connection: no token, empty outbox.
    pub fn first(machine: &str, credential: &str) -> Self {
        Self::connect(
            machine,
            credential,
            Persisted {
                up: Sender::new(256),
                token: None,
                last_down: 0,
                next_event: 0,
            },
        )
    }

    /// `hello`, `welcome`, then the resend of the outbox (tunnel.md §3.2).
    pub fn connect(machine: &str, credential: &str, saved: Persisted) -> Self {
        let mut ws = open_tunnel(machine, Some(credential))
            .unwrap_or_else(|head| panic!("tunnel refused: {head}"));
        ws.send_text(&hello(machine, saved.token.as_deref(), saved.last_down).to_string());
        let welcome = ws.json();
        assert_eq!(welcome["t"], "welcome", "first frame: {welcome}");
        let resumed = welcome["resumed"].as_bool().expect("resumed");
        let last_up_seq = welcome["last_up_seq"].as_u64().expect("last_up_seq");
        let mut up = saved.up;
        up.on_welcome(resumed, last_up_seq).expect("welcome cursor");
        let mut runner = Self {
            ws,
            up,
            // A resumed stream continues numbering; a fresh one restarts it at 1 (§4.4).
            down: if resumed {
                Receiver::resume(saved.last_down)
            } else {
                Receiver::fresh()
            },
            token: welcome["resume_token"].as_str().map(str::to_owned),
            welcome,
            commands: Vec::new(),
            nacks: Vec::new(),
            results: Vec::new(),
            thread: String::new(),
            next_event: saved.next_event,
        };
        runner.flush();
        runner
    }

    pub fn resumed(&self) -> bool {
        self.welcome["resumed"] == true
    }

    /// Puts every frame the window allows on the wire.
    pub fn flush(&mut self) {
        while let Some((seq, mut body)) = self.up.next_to_send() {
            body["seq"] = json!(seq);
            self.ws.send_text(&body.to_string());
        }
    }

    /// Queues an `event` frame (a fresh `event_id`) and sends it.
    pub fn event(&mut self, envelope: Value) -> String {
        self.next_event += 1;
        let event_id = format!("evt_{:x}_{}", now_ms(), self.next_event);
        self.up
            .enqueue(json!({"t": "event", "event_id": event_id, "envelope": envelope}));
        self.flush();
        event_id
    }

    /// Queues any other up frame (`thread_open`, `command_result`).
    pub fn up_frame(&mut self, frame: Value) {
        self.up.enqueue(frame);
        self.flush();
    }

    pub fn open_thread(&mut self, thread: &str) {
        self.next_event += 1;
        self.up_frame(json!({
            "t": "thread_open",
            "event_id": format!("evt_open_{thread}_{}", self.next_event),
            "thread_id": thread,
            "title": "tunnel test",
            "agent": "claude",
            "workspace": {"path": "/tmp/work", "branch": "main"},
        }));
    }

    /// Handles one frame from the hub.
    pub fn handle(&mut self, frame: &Value) {
        match frame["t"].as_str() {
            Some("ack") => self
                .up
                .on_ack(frame["seq"].as_u64().expect("seq"))
                .expect("ack"),
            Some("nack") => {
                self.up
                    .on_nack(frame["seq"].as_u64().expect("seq"))
                    .expect("nack");
                self.nacks.push(frame.clone());
            }
            Some("command") => {
                let seq = frame["seq"].as_u64().expect("seq");
                if let Ok(Verdict::Process) = self.down.on_frame(seq) {
                    self.commands.push(frame.clone());
                }
            }
            Some("interrupt_answer_result") => self.results.push(frame.clone()),
            Some("pong") | None => {}
            other => panic!("unexpected frame {other:?}: {frame}"),
        }
    }

    /// Reads frames until `done` holds.
    pub fn read_until(&mut self, what: &str, done: impl Fn(&Self) -> bool) {
        let deadline = Instant::now() + POLL_TIMEOUT;
        while !done(self) {
            let left = deadline.saturating_duration_since(Instant::now());
            assert!(!left.is_zero(), "timed out waiting for {what}");
            match self.ws.recv_within(left) {
                Some(Msg::Json(frame)) => self.handle(&frame),
                Some(Msg::Close(code)) => {
                    panic!("the hub closed the tunnel ({code:?}) while waiting for {what}")
                }
                None => {}
            }
        }
    }

    /// Reads until every up frame is acked (or nacked).
    pub fn read_acks(&mut self) {
        self.read_until("acks of the up stream", |r| r.up.is_empty());
    }

    /// Reads until `n` commands were received in total.
    pub fn read_commands(&mut self, n: usize) {
        self.read_until(&format!("{n} commands"), |r| r.commands.len() >= n);
    }

    /// Reads until `n` `interrupt_answer_result` frames were received in total.
    pub fn read_results(&mut self, n: usize) {
        self.read_until(&format!("{n} interrupt answer results"), |r| {
            r.results.len() >= n
        });
    }

    /// Acks the down stream up to what was processed.
    pub fn ack_down(&mut self) {
        let seq = self.down.last();
        self.ws
            .send_text(&json!({"t": "ack", "seq": seq}).to_string());
    }

    /// The command `kind`s received so far.
    pub fn kinds(&self) -> Vec<String> {
        self.commands
            .iter()
            .map(|c| c["command"]["kind"].as_str().unwrap_or_default().to_owned())
            .collect()
    }

    pub fn seqs(&self) -> Vec<u64> {
        self.commands
            .iter()
            .filter_map(|c| c["seq"].as_u64())
            .collect()
    }

    /// Drops the connection like a network loss and returns what a restart would keep.
    pub fn crash(self, keep_down: Option<u64>) -> Persisted {
        let last_down = keep_down.unwrap_or_else(|| self.down.last());
        let saved = Persisted {
            up: self.up,
            token: self.token,
            last_down,
            next_event: self.next_event,
        };
        self.ws.drop_abruptly();
        saved
    }
}
