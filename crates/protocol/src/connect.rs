//! `sm connect` (docs/specs/connect.md, SPEC-008): the frames of the client socket (§3) and the
//! one-to-one mapping between them and the tunnel's `exec_*` frames (§4), so the hub relays
//! without holding any state but the stream id.

use serde::{Deserialize, Serialize};

use crate::tunnel::{ConnectFrom, ExecErrorCode, Frame};

/// `Sec-WebSocket-Protocol` of the client socket (§3).
pub const SUBPROTOCOL: &str = "sm.connect.v1";
/// Most bytes in one `data` field, before base64 (§3).
pub const MAX_CHUNK: usize = 32 * 1024;
/// Longest `line`, in bytes (§3).
pub const MAX_LINE: usize = 64 * 1024;
/// Most unacked bytes a sender keeps in flight, per direction (§3).
pub const WINDOW: u64 = 512 * 1024;
/// A receiver acks at least this often, in bytes consumed (§3).
pub const ACK_EVERY: u64 = 128 * 1024;
/// Most live pipes on one machine (§4).
pub const MAX_PIPES: usize = 8;
/// Exit code of `sm connect` when the pipe itself failed, like ssh (§1).
pub const PIPE_FAILED: i32 = 255;

/// Client → hub (§3).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "snake_case", deny_unknown_fields)]
pub enum ClientFrame {
    Open { line: String },
    In { data: String },
    Eof,
    Ack { bytes: u64 },
}

/// Hub → client (§3).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "snake_case", deny_unknown_fields)]
pub enum HubFrame {
    Opened,
    Out {
        fd: u8,
        data: String,
    },
    Ack {
        bytes: u64,
    },
    Exit {
        code: i32,
    },
    Error {
        code: ExecErrorCode,
        message: String,
    },
}

impl HubFrame {
    /// `exit` and `error` end the pipe: the hub closes the socket after them.
    pub fn is_last(&self) -> bool {
        matches!(self, Self::Exit { .. } | Self::Error { .. })
    }
}

/// Why a client frame was refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refused(pub String);

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// Largest base64 text for [`MAX_CHUNK`] bytes.
const MAX_DATA_CHARS: usize = MAX_CHUNK.div_ceil(3) * 4;

fn check_data(data: &str) -> Result<(), Refused> {
    if data.len() > MAX_DATA_CHARS {
        return Err(Refused(format!("data over {MAX_CHUNK} bytes")));
    }
    let ok = data.len().is_multiple_of(4)
        && data
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'='));
    match ok {
        true => Ok(()),
        false => Err(Refused("data is not base64".to_owned())),
    }
}

/// Parses one client text frame. `opened` says whether `open` was already received: it must be
/// first and come once.
pub fn parse_client(text: &str, opened: bool) -> Result<ClientFrame, Refused> {
    let frame: ClientFrame =
        serde_json::from_str(text).map_err(|e| Refused(format!("bad frame: {e}")))?;
    match (&frame, opened) {
        (ClientFrame::Open { line }, false) => {
            if line.is_empty() || line.len() > MAX_LINE {
                return Err(Refused(format!("line must be 1 to {MAX_LINE} bytes")));
            }
        }
        (ClientFrame::Open { .. }, true) => return Err(Refused("open sent twice".to_owned())),
        (_, false) => return Err(Refused("the first frame must be open".to_owned())),
        (ClientFrame::In { data }, true) => check_data(data)?,
        (ClientFrame::Eof | ClientFrame::Ack { .. }, true) => {}
    }
    Ok(frame)
}

/// The tunnel frame (down) for one client frame.
pub fn down(stream_id: &str, frame: ClientFrame, from: &ConnectFrom) -> Frame {
    let stream_id = stream_id.to_owned();
    match frame {
        ClientFrame::Open { line } => Frame::ExecOpen {
            stream_id,
            line,
            from: from.clone(),
        },
        ClientFrame::In { data } => Frame::ExecIn { stream_id, data },
        ClientFrame::Eof => Frame::ExecEof { stream_id },
        ClientFrame::Ack { bytes } => Frame::ExecAck { stream_id, bytes },
    }
}

/// The client frame for one up tunnel frame of a pipe; `None` for a frame that is not an up
/// `exec_*` frame. A runner's `exec_out` with an `fd` other than 1 or 2, or data that is not
/// base64, becomes a `protocol` error.
pub fn up(frame: Frame) -> Option<HubFrame> {
    Some(match frame {
        Frame::ExecOpened { .. } => HubFrame::Opened,
        Frame::ExecOut { fd, data, .. } => match (fd, check_data(&data)) {
            (1 | 2, Ok(())) => HubFrame::Out { fd, data },
            _ => HubFrame::Error {
                code: ExecErrorCode::Protocol,
                message: "the machine sent a bad output frame".to_owned(),
            },
        },
        Frame::ExecAck { bytes, .. } => HubFrame::Ack { bytes },
        Frame::ExecExit { code, .. } => HubFrame::Exit { code },
        Frame::ExecError { code, message, .. } => HubFrame::Error { code, message },
        _ => return None,
    })
}

/// The `error` frame the hub sends itself.
pub fn hub_error(code: ExecErrorCode, message: &str) -> HubFrame {
    HubFrame::Error {
        code,
        message: message.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn from() -> ConnectFrom {
        ConnectFrom {
            machine_id: "mch_a".into(),
            machine_name: "laptop".into(),
            user_id: "usr_1".into(),
        }
    }

    #[test]
    fn the_examples_of_the_spec_round_trip() {
        for text in [
            r#"{"t":"open","line":"uname -sm"}"#,
            r#"{"t":"in","data":"aGk="}"#,
            r#"{"t":"eof"}"#,
            r#"{"t":"ack","bytes":7}"#,
        ] {
            let opened = !text.contains("open");
            let frame = parse_client(text, opened).unwrap();
            assert_eq!(serde_json::to_string(&frame).unwrap(), text);
        }
        for value in [
            json!({"t":"opened"}),
            json!({"t":"out","fd":1,"data":"aGk="}),
            json!({"t":"ack","bytes":3}),
            json!({"t":"exit","code":0}),
            json!({"t":"error","code":"connect_off","message":"off"}),
        ] {
            let frame: HubFrame = serde_json::from_value(value.clone()).unwrap();
            assert_eq!(serde_json::to_value(&frame).unwrap(), value);
        }
    }

    #[test]
    fn open_comes_first_and_once() {
        assert!(parse_client(r#"{"t":"eof"}"#, false).is_err());
        assert!(parse_client(r#"{"t":"open","line":"x"}"#, true).is_err());
        assert!(parse_client(r#"{"t":"open","line":""}"#, false).is_err());
        let long = format!(r#"{{"t":"open","line":"{}"}}"#, "x".repeat(MAX_LINE + 1));
        assert!(parse_client(&long, false).is_err());
    }

    #[test]
    fn data_must_be_base64_and_small() {
        assert!(parse_client(r#"{"t":"in","data":"not base64!"}"#, true).is_err());
        let big = "A".repeat(MAX_DATA_CHARS + 4);
        assert!(parse_client(&format!(r#"{{"t":"in","data":"{big}"}}"#), true).is_err());
        let max = "A".repeat(MAX_DATA_CHARS);
        assert!(parse_client(&format!(r#"{{"t":"in","data":"{max}"}}"#), true).is_ok());
    }

    #[test]
    fn frames_map_one_to_one() {
        let open = parse_client(r#"{"t":"open","line":"id -u"}"#, false).unwrap();
        let tunnel = down("cx_1", open, &from());
        assert_eq!(
            serde_json::to_value(&tunnel).unwrap(),
            json!({"t":"exec_open","stream_id":"cx_1","line":"id -u",
                   "from":{"machine_id":"mch_a","machine_name":"laptop","user_id":"usr_1"}})
        );
        let back = crate::tunnel::parse_frame(&serde_json::to_string(&tunnel).unwrap()).unwrap();
        assert_eq!(back.exec_stream(), Some("cx_1"));
        let out = Frame::ExecOut {
            stream_id: "cx_1".into(),
            fd: 2,
            data: "aGk=".into(),
        };
        assert_eq!(
            up(out),
            Some(HubFrame::Out {
                fd: 2,
                data: "aGk=".into()
            })
        );
        let bad = Frame::ExecOut {
            stream_id: "cx_1".into(),
            fd: 3,
            data: "aGk=".into(),
        };
        assert!(matches!(up(bad), Some(HubFrame::Error { .. })));
        assert_eq!(up(Frame::Ping), None);
        assert!(HubFrame::Exit { code: 1 }.is_last());
    }
}
