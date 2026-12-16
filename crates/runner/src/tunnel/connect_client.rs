//! `sm connect <machine> <line>` (docs/specs/connect.md §1, §3): runs `line` on another of the
//! same person's machines through the hub, like `ssh <machine> <line>`: stdin goes there, its
//! stdout and stderr come back byte for byte, and the exit code is the remote one (255 when the
//! pipe failed). It prints nothing of its own on stdout, because Herdr reads its protocol there.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as B64;
use futures_util::{SinkExt, StreamExt};
use protocol::connect::{
    ACK_EVERY, ClientFrame, HubFrame, MAX_CHUNK, PIPE_FAILED, SUBPROTOCOL, WINDOW,
};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::{Notify, mpsc};
use tokio_tungstenite::Connector;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::HeaderValue;
use tokio_tungstenite::tungstenite::http::header::{AUTHORIZATION, SEC_WEBSOCKET_PROTOCOL};
use tokio_tungstenite::tungstenite::{self, Message};

use super::tls;

/// Where a pipe goes: the full WebSocket URL and the caller's credential.
pub struct ConnectTarget {
    pub url: String,
    pub credential: String,
}

impl std::fmt::Debug for ConnectTarget {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ConnectTarget")
            .field("url", &self.url)
            .field("credential", &"..")
            .finish()
    }
}

/// Machine ids and names are plain; anything else is percent-encoded into the path.
fn path_part(text: &str) -> String {
    text.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                (b as char).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

impl ConnectTarget {
    /// `GET /v1/connect/{target}` on `hub` (`https://`, `wss://`, or plain only to loopback),
    /// authenticated by this machine's own credential.
    pub fn new(hub: &str, target: &str, credential: String) -> Result<Self, String> {
        let hub = tls::hub_url(hub)?;
        Ok(Self {
            url: format!("{}/v1/connect/{}", hub.url, path_part(target)),
            credential,
        })
    }

    /// The dev-fixtures pipe (connect.md §6): `Bearer dev`, the caller named in the query.
    pub fn dev(hub: &str, target: &str, from: &str) -> Result<Self, String> {
        let hub = tls::hub_url(hub)?;
        Ok(Self {
            url: format!(
                "{}/v1/dev/connect/{}?from={}",
                hub.url,
                path_part(target),
                path_part(from)
            ),
            credential: "dev".to_owned(),
        })
    }
}

/// Runs `line` there with `stdin`, `stdout` and `stderr`; returns the exit code. Errors of the
/// pipe itself go to `stderr` as `sm connect: <message>` with code 255.
pub async fn run_connect(
    target: &ConnectTarget,
    line: &str,
    stdin: impl AsyncRead + Unpin + Send + 'static,
    mut stdout: impl AsyncWrite + Unpin,
    mut stderr: impl AsyncWrite + Unpin,
) -> i32 {
    match pipe(target, line, stdin, &mut stdout, &mut stderr).await {
        Ok(code) => code,
        Err(message) => {
            let _ = stderr
                .write_all(format!("sm connect: {message}\n").as_bytes())
                .await;
            let _ = stderr.flush().await;
            PIPE_FAILED
        }
    }
}

async fn pipe(
    target: &ConnectTarget,
    line: &str,
    stdin: impl AsyncRead + Unpin + Send + 'static,
    stdout: &mut (impl AsyncWrite + Unpin),
    stderr: &mut (impl AsyncWrite + Unpin),
) -> Result<i32, String> {
    let mut request = target
        .url
        .as_str()
        .into_client_request()
        .map_err(|e| format!("bad hub URL: {e}"))?;
    request.headers_mut().insert(
        SEC_WEBSOCKET_PROTOCOL,
        HeaderValue::from_static(SUBPROTOCOL),
    );
    let mut bearer = HeaderValue::from_str(&format!("Bearer {}", target.credential))
        .map_err(|_| "the machine credential is not a header value".to_owned())?;
    bearer.set_sensitive(true);
    request.headers_mut().insert(AUTHORIZATION, bearer);
    let connector = target
        .url
        .starts_with("wss://")
        .then(|| Connector::Rustls(tls::client_config(tls::webpki_roots())));
    let ws = match tokio_tungstenite::connect_async_tls_with_config(request, None, false, connector)
        .await
    {
        Ok((ws, _)) => ws,
        Err(tungstenite::Error::Http(response)) => {
            let status = response.status().as_u16();
            let detail = response
                .body()
                .as_deref()
                .and_then(|body| serde_json::from_slice::<serde_json::Value>(body).ok())
                .and_then(|body| {
                    body.pointer("/error/message")
                        .or_else(|| body.get("message"))
                        .and_then(|m| m.as_str().map(str::to_owned))
                })
                .unwrap_or_default();
            return Err(format!("the hub refused: HTTP {status} {detail}")
                .trim_end()
                .to_owned());
        }
        Err(error) => return Err(format!("cannot reach the hub: {error}")),
    };
    let (mut sink, mut stream) = ws.split();
    let open = ClientFrame::Open {
        line: line.to_owned(),
    };
    send(&mut sink, &open).await?;

    // stdin, read in chunks while the window allows (§3 flow control).
    let acked = Arc::new(AtomicU64::new(0));
    let moved = Arc::new(Notify::new());
    let (in_tx, mut in_rx) = mpsc::channel::<ClientFrame>(4);
    tokio::spawn(read_stdin(
        stdin,
        in_tx,
        Arc::clone(&acked),
        Arc::clone(&moved),
    ));

    let (mut consumed, mut acked_out) = (0u64, 0u64);
    let mut stdin_open = true;
    loop {
        tokio::select! {
            frame = in_rx.recv(), if stdin_open => match frame {
                Some(frame) => send(&mut sink, &frame).await?,
                None => stdin_open = false,
            },
            message = stream.next() => {
                let text = match message {
                    Some(Ok(Message::Text(text))) => text,
                    Some(Ok(Message::Ping(_) | Message::Pong(_) | Message::Frame(_))) => continue,
                    Some(Ok(Message::Binary(_))) => return Err("the hub sent a binary frame".to_owned()),
                    Some(Ok(Message::Close(_))) | None => {
                        return Err("the connection to the hub dropped".to_owned());
                    }
                    Some(Err(error)) => return Err(format!("the connection to the hub failed: {error}")),
                };
                let frame: HubFrame = serde_json::from_str(text.as_str())
                    .map_err(|e| format!("the hub sent a bad frame: {e}"))?;
                match frame {
                    HubFrame::Opened => {}
                    HubFrame::Out { fd, data } => {
                        let bytes = B64
                            .decode(data.as_bytes())
                            .map_err(|_| "the hub sent bad output".to_owned())?;
                        let written = match fd {
                            2 => stderr.write_all(&bytes).await.and(stderr.flush().await),
                            _ => stdout.write_all(&bytes).await.and(stdout.flush().await),
                        };
                        if written.is_err() {
                            // Our reader went away, like a closed pipe under ssh.
                            return Ok(PIPE_FAILED);
                        }
                        consumed += bytes.len() as u64;
                        if consumed - acked_out >= ACK_EVERY / 2 {
                            acked_out = consumed;
                            send(&mut sink, &ClientFrame::Ack { bytes: consumed }).await?;
                        }
                    }
                    HubFrame::Ack { bytes } => {
                        acked.fetch_max(bytes, Ordering::AcqRel);
                        moved.notify_waiters();
                    }
                    HubFrame::Exit { code } => return Ok(code),
                    HubFrame::Error { message, .. } => return Err(message),
                }
            }
        }
    }
}

async fn send<S>(sink: &mut S, frame: &ClientFrame) -> Result<(), String>
where
    S: futures_util::Sink<Message, Error = tungstenite::Error> + Unpin,
{
    let text = serde_json::to_string(frame).map_err(|e| e.to_string())?;
    sink.send(Message::Text(text.into()))
        .await
        .map_err(|e| format!("the connection to the hub failed: {e}"))
}

async fn read_stdin(
    mut stdin: impl AsyncRead + Unpin,
    out: mpsc::Sender<ClientFrame>,
    acked: Arc<AtomicU64>,
    moved: Arc<Notify>,
) {
    let mut buf = vec![0u8; MAX_CHUNK];
    let mut sent = 0u64;
    loop {
        let n = match stdin.read(&mut buf).await {
            Ok(0) | Err(_) => break,
            Ok(n) => n,
        };
        loop {
            let notified = moved.notified();
            if sent.saturating_sub(acked.load(Ordering::Acquire)) + n as u64 <= WINDOW {
                break;
            }
            notified.await;
        }
        sent += n as u64;
        let frame = ClientFrame::In {
            data: B64.encode(&buf[..n]),
        };
        if out.send(frame).await.is_err() {
            return;
        }
    }
    let _ = out.send(ClientFrame::Eof).await;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn targets_build_the_routes_of_the_spec() {
        let target = ConnectTarget::new("https://hub.example/", "my box", "smm_x".into()).unwrap();
        assert_eq!(target.url, "wss://hub.example/v1/connect/my%20box");
        assert!(!format!("{target:?}").contains("smm_x"));
        let dev = ConnectTarget::dev("http://127.0.0.1:8787", "mch_b", "mch_a").unwrap();
        assert_eq!(
            dev.url,
            "ws://127.0.0.1:8787/v1/dev/connect/mch_b?from=mch_a"
        );
        assert!(ConnectTarget::new("http://hub.example", "box", String::new()).is_err());
    }
}
