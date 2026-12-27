//! Unified holder <-> client `TPTH` binary wire protocol.
//!
//! Frame format: `[len: u32 BE][frame_type: u8][payload: len bytes]`.
//! Both the holder daemon and clients encode and decode through this single module so every magic
//! byte, frame tag, field order, and size limit has one source of truth.

use std::collections::VecDeque;
use std::io::{self, ErrorKind, Read, Write};
use std::os::unix::net::UnixStream;

use toshi_vt::{
    AgentState, AgentStatus, FormatKind, FormatOptions, FormatScope, PlainFormatOptions,
    Scrollback, format_osc_7501_reply, format_plain_sanitized, format_scrollback,
};

/// Outbound queue cap per client; beyond it pending `OutputDelta` frames are dropped.
pub(crate) const OUTBOUND_CAP: usize = 2 * 1024 * 1024;
/// A client whose non-droppable backlog grows past this is disconnected.
const OUTBOUND_HARD_CAP: usize = 32 * 1024 * 1024;

/// Handshake magic sent by the client before its bearer token.
pub const MAGIC: &[u8; 4] = b"TPTH";
/// Length of the bearer token in bytes.
pub const TOKEN_LEN: usize = 32;
/// Total handshake length: [`MAGIC`] followed by a [`TOKEN_LEN`]-byte token.
pub const HANDSHAKE_LEN: usize = MAGIC.len() + TOKEN_LEN;
/// One-byte handshake verdict indicating acceptance.
pub const ACCEPT: u8 = 0x01;
/// One-byte handshake verdict indicating rejection.
pub const REJECT: u8 = 0x00;
/// Largest frame payload either side accepts (4 MiB); a larger one drops the connection.
pub const MAX_INBOUND_FRAME: usize = 4 * 1024 * 1024;
/// Largest `ReadScreen` text; keeps every `0x85` frame well under [`MAX_INBOUND_FRAME`].
pub const MAX_SCREEN_TEXT_BYTES: usize = 3 * 1024 * 1024;
/// Frame header length: `len: u32 BE` + `frame_type: u8`.
pub const HEADER_LEN: usize = 5;

/// Client `Input` frame type (`0x01`).
pub const T_INPUT: u8 = 0x01;
/// Client `Resize` frame type (`0x02`).
pub const T_RESIZE: u8 = 0x02;
/// Client `RequestSnapshot` frame type (`0x03`).
pub const T_REQUEST_SNAPSHOT: u8 = 0x03;
/// Client `ReadScreen` frame type (`0x04`).
pub const T_READ_SCREEN: u8 = 0x04;
/// Client `CheckForeground` frame type (`0x05`).
pub const T_CHECK_FOREGROUND: u8 = 0x05;
/// Client `Close` frame type (`0x06`).
pub const T_CLOSE: u8 = 0x06;
/// Client `UpdateMetadata` frame type (`0x07`).
pub const T_UPDATE_METADATA: u8 = 0x07;
/// Client `GetTerminalState` frame type (`0x08`).
pub const T_GET_TERMINAL_STATE: u8 = 0x08;

/// Holder `OutputDelta` frame type (`0x81`).
pub const T_OUTPUT_DELTA: u8 = 0x81;
/// Holder `Snapshot` frame type (`0x82`).
pub const T_SNAPSHOT: u8 = 0x82;
/// Holder `Attention` frame type (`0x83`).
pub const T_ATTENTION: u8 = 0x83;
/// Holder `Exited` frame type (`0x84`).
pub const T_EXITED: u8 = 0x84;
/// Holder `ScreenResult` frame type (`0x85`).
pub const T_SCREEN_REPLY: u8 = 0x85;
/// Holder `ForegroundStatus` frame type (`0x86`).
pub const T_FOREGROUND_STATUS: u8 = 0x86;
/// Holder `TerminalState` frame type (`0x87`).
pub const T_TERMINAL_STATE: u8 = 0x87;

/// Bit 0 of `TerminalState.flags`: alternate screen buffer is active.
const FLAG_ALT_SCREEN: u8 = 0b01;
/// Bit 1 of `TerminalState.flags`: a password prompt was detected.
const FLAG_PASSWORD_PROMPT: u8 = 0b10;

/// Compares a candidate token against `expected` in constant time.
pub fn token_eq(expected: &[u8; TOKEN_LEN], candidate: &[u8]) -> bool {
    if candidate.len() != TOKEN_LEN {
        return false;
    }
    let mut diff = 0u8;
    for i in 0..TOKEN_LEN {
        diff |= expected[i] ^ candidate[i];
    }
    std::hint::black_box(diff) == 0
}

/// A frame sent by the client to the holder.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ClientFrame {
    /// `0x01`: raw bytes to write to the PTY master.
    Input(Vec<u8>),
    /// `0x02`: new terminal dimensions (both must be non-zero).
    Resize {
        /// New column count.
        cols: u16,
        /// New row count.
        rows: u16,
    },
    /// `0x03`: request an authoritative `Snapshot` of the viewport.
    RequestSnapshot,
    /// `0x04`: request sanitized plain-text screen contents.
    ReadScreen {
        /// Caller-assigned request identifier echoed in `ScreenResult`.
        req_id: u32,
        /// Maximum trailing lines to return (`0` means no line cap).
        max_lines: u32,
        /// Whether to include scrollback lines above the viewport.
        include_scrollback: bool,
    },
    /// `0x05`: inspect the foreground process group for lease tripwires.
    CheckForeground {
        /// Caller-assigned request identifier echoed in `ForegroundStatus`.
        req_id: u32,
    },
    /// `0x06`: terminate the child process group.
    Close {
        /// When `true`, send `SIGKILL` instead of `SIGHUP` + `SIGTERM`.
        force: bool,
    },
    /// `0x07`: update the manifest's share mode wire byte (`1..=4`) and title.
    UpdateMetadata {
        /// Share mode wire byte (`1..=4`).
        share_mode: u8,
        /// New pane title (UTF-8, truncated to `u16::MAX` bytes on encode).
        title: String,
    },
    /// `0x08`: request best-effort terminal state metadata.
    GetTerminalState {
        /// Caller-assigned request identifier echoed in `TerminalState`.
        req_id: u32,
    },
}

/// Fields carried by a `0x85 ScreenResult` frame.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ScreenResult {
    /// Request identifier echoed from `ReadScreen`.
    pub req_id: u32,
    /// Zero-based cursor column.
    pub cursor_col: u32,
    /// Zero-based cursor row.
    pub cursor_row: u32,
    /// OSC 7501 attention state wire byte.
    pub attention_state: u8,
    /// Count of stripped styling/escape items (hidden, low-contrast, hyperlinks).
    pub stripped_escape_sequences: u32,
    /// Count of stripped invisible/bidi/tag/variation/combining codepoints.
    pub stripped_control_chars: u32,
    /// Whether the returned text was truncated by line or byte caps.
    pub truncated: bool,
    /// Pre-sanitization plain-text byte length.
    pub original_bytes: u64,
    /// Post-sanitization byte length of [`Self::text`].
    pub sanitized_bytes: u64,
    /// Optional status or diagnostic message.
    pub message: String,
    /// Sanitized plain-text screen contents.
    pub text: String,
}

/// A frame sent by the holder to the client.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HolderFrame {
    /// `0x81`: incremental raw PTY output bytes.
    OutputDelta {
        /// Monotonic output sequence number.
        seq: u64,
        /// Terminal column count when produced.
        cols: u16,
        /// Terminal row count when produced.
        rows: u16,
        /// Raw PTY output bytes.
        data: Vec<u8>,
    },
    /// `0x82`: full authoritative viewport snapshot encoded as VT bytes.
    Snapshot {
        /// Output sequence number corresponding to this snapshot.
        seq: u64,
        /// Terminal column count.
        cols: u16,
        /// Terminal row count.
        rows: u16,
        /// Whether this snapshot follows dropped output deltas.
        resync_required: bool,
        /// VT escape sequence stream restoring the viewport and cursor.
        vt: Vec<u8>,
    },
    /// `0x83`: OSC 7501 attention state change.
    Attention {
        /// Attention state wire byte.
        state: u8,
        /// Optional status message.
        message: String,
        /// Raw OSC 7501 payload without introducer or terminator.
        raw: String,
    },
    /// `0x84`: child process exited.
    Exited {
        /// Child exit code (or negated signal convention used by the holder).
        exit_code: i32,
    },
    /// `0x85`: reply to `ReadScreen`.
    ScreenResult(ScreenResult),
    /// `0x86`: reply to `CheckForeground`.
    ForegroundStatus {
        /// Request identifier echoed from `CheckForeground`.
        req_id: u32,
        /// Whether a tripwire condition was detected.
        tripped: bool,
        /// Human-readable reason when tripped.
        reason: String,
    },
    /// `0x87`: reply to `GetTerminalState`.
    TerminalState {
        /// Request identifier echoed from `GetTerminalState`.
        req_id: u32,
        /// Whether the alternate screen buffer is active.
        alt_screen_active: bool,
        /// Whether a password prompt appears active.
        password_prompt: bool,
        /// Name of the foreground process, if known.
        foreground_process: String,
    },
}

impl HolderFrame {
    /// Returns the request identifier for request-response frames, or `None` for events.
    pub fn req_id(&self) -> Option<u32> {
        match self {
            Self::ScreenResult(r) => Some(r.req_id),
            Self::ForegroundStatus { req_id, .. } | Self::TerminalState { req_id, .. } => {
                Some(*req_id)
            }
            Self::OutputDelta { .. }
            | Self::Snapshot { .. }
            | Self::Attention { .. }
            | Self::Exited { .. } => None,
        }
    }

    /// Encodes this frame into its `(frame_type, payload)` pair.
    pub fn encode(&self) -> (u8, Vec<u8>) {
        let mut p = Vec::new();
        let ty = match self {
            Self::OutputDelta {
                seq,
                cols,
                rows,
                data,
            } => {
                write_output_delta_body(&mut p, *seq, *cols, *rows, data);
                T_OUTPUT_DELTA
            }
            Self::Snapshot {
                seq,
                cols,
                rows,
                resync_required,
                vt,
            } => {
                write_snapshot_body(&mut p, *seq, *cols, *rows, *resync_required, vt);
                T_SNAPSHOT
            }
            Self::Attention {
                state,
                message,
                raw,
            } => {
                write_attention_body(&mut p, *state, message, raw);
                T_ATTENTION
            }
            Self::Exited { exit_code } => {
                write_exited_body(&mut p, *exit_code);
                T_EXITED
            }
            Self::ScreenResult(r) => {
                write_screen_reply_body(&mut p, r);
                T_SCREEN_REPLY
            }
            Self::ForegroundStatus {
                req_id,
                tripped,
                reason,
            } => {
                write_foreground_status_body(&mut p, *req_id, *tripped, reason);
                T_FOREGROUND_STATUS
            }
            Self::TerminalState {
                req_id,
                alt_screen_active,
                password_prompt,
                foreground_process,
            } => {
                write_terminal_state_body(
                    &mut p,
                    *req_id,
                    *alt_screen_active,
                    *password_prompt,
                    foreground_process,
                );
                T_TERMINAL_STATE
            }
        };
        (ty, p)
    }

    /// Encodes this frame with its 5-byte `[len: u32 BE][type: u8]` header.
    pub fn encode_frame(&self) -> Vec<u8> {
        let (ty, payload) = self.encode();
        pack_frame(ty, &payload)
    }

    /// Decodes a holder frame from its type byte and payload.
    ///
    /// Rejects unknown frame types, truncated payloads, and trailing bytes.
    pub fn decode(ty: u8, payload: &[u8]) -> io::Result<Self> {
        decode_holder_inner(ty, payload).map_err(invalid)
    }
}

fn decode_holder_inner(ty: u8, payload: &[u8]) -> Result<HolderFrame, &'static str> {
    let mut c = Cur(payload);
    let frame = match ty {
        T_OUTPUT_DELTA => HolderFrame::OutputDelta {
            seq: c.u64()?,
            cols: c.u16()?,
            rows: c.u16()?,
            data: c.rest().to_vec(),
        },
        T_SNAPSHOT => HolderFrame::Snapshot {
            seq: c.u64()?,
            cols: c.u16()?,
            rows: c.u16()?,
            resync_required: c.u8()? != 0,
            vt: c.rest().to_vec(),
        },
        T_ATTENTION => HolderFrame::Attention {
            state: c.u8()?,
            message: c.str16_lossy()?,
            raw: c.str16_lossy()?,
        },
        T_EXITED => HolderFrame::Exited {
            exit_code: i32::from_be_bytes(c.u32()?.to_be_bytes()),
        },
        T_SCREEN_REPLY => HolderFrame::ScreenResult(ScreenResult {
            req_id: c.u32()?,
            cursor_col: c.u32()?,
            cursor_row: c.u32()?,
            attention_state: c.u8()?,
            stripped_escape_sequences: c.u32()?,
            stripped_control_chars: c.u32()?,
            truncated: c.u8()? != 0,
            original_bytes: c.u64()?,
            sanitized_bytes: c.u64()?,
            message: c.str16_lossy()?,
            text: String::from_utf8_lossy(c.rest()).into_owned(),
        }),
        T_FOREGROUND_STATUS => HolderFrame::ForegroundStatus {
            req_id: c.u32()?,
            tripped: c.u8()? != 0,
            reason: String::from_utf8_lossy(c.rest()).into_owned(),
        },
        T_TERMINAL_STATE => {
            let req_id = c.u32()?;
            let flags = c.u8()?;
            HolderFrame::TerminalState {
                req_id,
                alt_screen_active: (flags & FLAG_ALT_SCREEN) != 0,
                password_prompt: (flags & FLAG_PASSWORD_PROMPT) != 0,
                foreground_process: c.str16_lossy()?,
            }
        }
        _ => return Err("unknown holder frame type"),
    };
    c.end()?;
    Ok(frame)
}

fn invalid(what: &'static str) -> io::Error {
    io::Error::new(ErrorKind::InvalidData, what)
}

/// Cursor over a frame payload that fails closed on truncation or trailing bytes.
struct Cur<'a>(&'a [u8]);

impl<'a> Cur<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], &'static str> {
        if self.0.len() < n {
            return Err("truncated frame");
        }
        let (head, rest) = self.0.split_at(n);
        self.0 = rest;
        Ok(head)
    }

    fn u8(&mut self) -> Result<u8, &'static str> {
        Ok(self.take(1)?[0])
    }

    fn u16(&mut self) -> Result<u16, &'static str> {
        let b = self.take(2)?;
        Ok(u16::from_be_bytes([b[0], b[1]]))
    }

    fn u32(&mut self) -> Result<u32, &'static str> {
        let b = self.take(4)?;
        Ok(u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
    }

    fn u64(&mut self) -> Result<u64, &'static str> {
        let b = self.take(8)?;
        Ok(u64::from_be_bytes([
            b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7],
        ]))
    }

    fn str16_lossy(&mut self) -> Result<String, &'static str> {
        let n = usize::from(self.u16()?);
        Ok(String::from_utf8_lossy(self.take(n)?).into_owned())
    }

    fn str16_utf8(&mut self) -> Result<String, &'static str> {
        let n = usize::from(self.u16()?);
        let bytes = self.take(n)?;
        std::str::from_utf8(bytes)
            .map(str::to_owned)
            .map_err(|_| "frame string is not valid UTF-8")
    }

    fn rest(&mut self) -> &'a [u8] {
        std::mem::take(&mut self.0)
    }

    fn end(&self) -> Result<(), &'static str> {
        if self.0.is_empty() {
            Ok(())
        } else {
            Err("trailing bytes in frame")
        }
    }
}

impl ClientFrame {
    /// Encodes this frame into its `(frame_type, payload)` pair.
    pub fn encode(&self) -> (u8, Vec<u8>) {
        let mut p = Vec::new();
        let ty = match self {
            Self::Input(data) => {
                p.extend_from_slice(data);
                T_INPUT
            }
            Self::Resize { cols, rows } => {
                p.extend_from_slice(&cols.to_be_bytes());
                p.extend_from_slice(&rows.to_be_bytes());
                T_RESIZE
            }
            Self::RequestSnapshot => T_REQUEST_SNAPSHOT,
            Self::ReadScreen {
                req_id,
                max_lines,
                include_scrollback,
            } => {
                p.extend_from_slice(&req_id.to_be_bytes());
                p.extend_from_slice(&max_lines.to_be_bytes());
                p.push(u8::from(*include_scrollback));
                T_READ_SCREEN
            }
            Self::CheckForeground { req_id } => {
                p.extend_from_slice(&req_id.to_be_bytes());
                T_CHECK_FOREGROUND
            }
            Self::Close { force } => {
                p.push(u8::from(*force));
                T_CLOSE
            }
            Self::UpdateMetadata { share_mode, title } => {
                p.push(*share_mode);
                put_str16(&mut p, title);
                T_UPDATE_METADATA
            }
            Self::GetTerminalState { req_id } => {
                p.extend_from_slice(&req_id.to_be_bytes());
                T_GET_TERMINAL_STATE
            }
        };
        (ty, p)
    }

    /// Encodes this frame with its 5-byte `[len: u32 BE][type: u8]` header.
    pub fn encode_frame(&self) -> Vec<u8> {
        let (ty, payload) = self.encode();
        pack_frame(ty, &payload)
    }

    /// Decodes a client frame strictly, rejecting unknown types, zero resize dimensions,
    /// invalid UTF-8 metadata titles, truncated payloads, and trailing bytes.
    pub fn decode(ty: u8, payload: &[u8]) -> io::Result<Self> {
        match decode_client_inner(ty, payload).map_err(invalid)? {
            Some(frame) => Ok(frame),
            None => Err(invalid("unknown client frame type")),
        }
    }

    /// Decodes a client frame for the holder server, returning `Ok(None)` for unknown frame types
    /// for forward compatibility while still validating every known frame strictly.
    pub(crate) fn decode_server(ty: u8, payload: &[u8]) -> Result<Option<Self>, &'static str> {
        decode_client_inner(ty, payload)
    }
}

fn decode_client_inner(kind: u8, p: &[u8]) -> Result<Option<ClientFrame>, &'static str> {
    let mut c = Cur(p);
    let frame = match kind {
        T_INPUT => ClientFrame::Input(c.rest().to_vec()),
        T_RESIZE => {
            if p.len() != 4 {
                return Err("Resize: bad length");
            }
            let cols = c.u16()?;
            let rows = c.u16()?;
            if cols == 0 || rows == 0 {
                return Err("Resize: zero size");
            }
            ClientFrame::Resize { cols, rows }
        }
        T_REQUEST_SNAPSHOT => ClientFrame::RequestSnapshot,
        T_READ_SCREEN => {
            if p.len() != 9 {
                return Err("ReadScreen: bad length");
            }
            ClientFrame::ReadScreen {
                req_id: c.u32()?,
                max_lines: c.u32()?,
                include_scrollback: c.u8()? != 0,
            }
        }
        T_CHECK_FOREGROUND => {
            if p.len() != 4 {
                return Err("CheckForeground: bad length");
            }
            ClientFrame::CheckForeground { req_id: c.u32()? }
        }
        T_CLOSE => {
            if p.len() != 1 {
                return Err("Close: bad length");
            }
            ClientFrame::Close {
                force: c.u8()? != 0,
            }
        }
        T_UPDATE_METADATA => {
            if p.len() < 3 {
                return Err("UpdateMetadata: short");
            }
            let share_mode = c.u8()?;
            let title = c
                .str16_utf8()
                .map_err(|_| "UpdateMetadata: invalid title")?;
            ClientFrame::UpdateMetadata { share_mode, title }
        }
        T_GET_TERMINAL_STATE => {
            if p.len() != 4 {
                return Err("GetTerminalState: bad length");
            }
            ClientFrame::GetTerminalState { req_id: c.u32()? }
        }
        _ => return Ok(None),
    };
    c.end()?;
    Ok(Some(frame))
}

/// Pops every complete known client frame from the front of `buf`, skipping unknown frame types.
pub(crate) fn drain_frames(buf: &mut Vec<u8>) -> Result<Vec<ClientFrame>, &'static str> {
    let mut out = Vec::new();
    let mut off = 0;
    loop {
        let rest = &buf[off..];
        if rest.len() < HEADER_LEN {
            break;
        }
        let len = u32::from_be_bytes([rest[0], rest[1], rest[2], rest[3]]) as usize;
        if len > MAX_INBOUND_FRAME {
            return Err("inbound frame too large");
        }
        if rest.len() < HEADER_LEN + len {
            break;
        }
        if let Some(frame) =
            ClientFrame::decode_server(rest[4], &rest[HEADER_LEN..HEADER_LEN + len])?
        {
            out.push(frame);
        }
        off += HEADER_LEN + len;
    }
    buf.drain(..off);
    Ok(out)
}

/// Writes one `[len: u32 BE][ty: u8][payload]` frame to `w`.
///
/// Rejects payloads larger than [`MAX_INBOUND_FRAME`].
pub fn write_frame(w: &mut impl Write, ty: u8, payload: &[u8]) -> io::Result<()> {
    if payload.len() > MAX_INBOUND_FRAME {
        return Err(invalid("frame over MAX_INBOUND_FRAME"));
    }
    let len = u32::try_from(payload.len()).map_err(|_| invalid("frame too large"))?;
    let mut header = [0u8; HEADER_LEN];
    header[..4].copy_from_slice(&len.to_be_bytes());
    header[4] = ty;
    w.write_all(&header)?;
    w.write_all(payload)
}

/// Reads one `[len: u32 BE][ty: u8][payload]` frame from `r`.
///
/// Rejects payloads larger than [`MAX_INBOUND_FRAME`] before allocating the body buffer.
pub fn read_frame(r: &mut impl Read) -> io::Result<(u8, Vec<u8>)> {
    let mut head = [0u8; HEADER_LEN];
    r.read_exact(&mut head)?;
    let len = u32::from_be_bytes([head[0], head[1], head[2], head[3]]) as usize;
    if len > MAX_INBOUND_FRAME {
        return Err(invalid("frame over MAX_INBOUND_FRAME"));
    }
    let mut payload = vec![0u8; len];
    r.read_exact(&mut payload)?;
    Ok((head[4], payload))
}

/// Encodes and writes a [`ClientFrame`] to `w`.
pub fn write_client_frame(w: &mut impl Write, frame: &ClientFrame) -> io::Result<()> {
    let (ty, payload) = frame.encode();
    write_frame(w, ty, &payload)
}

/// Reads and decodes a [`HolderFrame`] from `r`.
pub fn read_holder_frame(r: &mut impl Read) -> io::Result<HolderFrame> {
    let (ty, payload) = read_frame(r)?;
    HolderFrame::decode(ty, &payload)
}

/// Performs the client half of the `TPTH` handshake: sends `MAGIC + token` and reads the
/// holder's one-byte verdict.
pub fn client_handshake(
    stream: &mut (impl Read + Write),
    token: &[u8; TOKEN_LEN],
) -> io::Result<()> {
    let mut hello = [0u8; HANDSHAKE_LEN];
    hello[..MAGIC.len()].copy_from_slice(MAGIC);
    hello[MAGIC.len()..].copy_from_slice(token);
    stream.write_all(&hello)?;
    let mut verdict = [0u8; 1];
    stream.read_exact(&mut verdict)?;
    if verdict[0] == ACCEPT {
        Ok(())
    } else {
        Err(io::Error::new(
            ErrorKind::PermissionDenied,
            "holder rejected the token",
        ))
    }
}

fn frame_header(kind: u8, payload_len: usize) -> Vec<u8> {
    let mut f = Vec::with_capacity(HEADER_LEN + payload_len);
    f.extend_from_slice(&(payload_len as u32).to_be_bytes());
    f.push(kind);
    f
}

fn pack_frame(kind: u8, payload: &[u8]) -> Vec<u8> {
    let mut f = frame_header(kind, payload.len());
    f.extend_from_slice(payload);
    f
}

/// Appends `s` truncated to `u16::MAX` bytes on a char boundary, prefixed by `u16 BE` length.
fn put_str16(f: &mut Vec<u8>, s: &str) {
    let mut n = s.len().min(usize::from(u16::MAX));
    while !s.is_char_boundary(n) {
        n -= 1;
    }
    f.extend_from_slice(&(n as u16).to_be_bytes());
    f.extend_from_slice(&s.as_bytes()[..n]);
}

fn write_output_delta_body(out: &mut Vec<u8>, seq: u64, cols: u16, rows: u16, data: &[u8]) {
    out.reserve(12 + data.len());
    out.extend_from_slice(&seq.to_be_bytes());
    out.extend_from_slice(&cols.to_be_bytes());
    out.extend_from_slice(&rows.to_be_bytes());
    out.extend_from_slice(data);
}

fn write_snapshot_body(out: &mut Vec<u8>, seq: u64, cols: u16, rows: u16, resync: bool, vt: &[u8]) {
    out.reserve(13 + vt.len());
    out.extend_from_slice(&seq.to_be_bytes());
    out.extend_from_slice(&cols.to_be_bytes());
    out.extend_from_slice(&rows.to_be_bytes());
    out.push(u8::from(resync));
    out.extend_from_slice(vt);
}

fn write_attention_body(out: &mut Vec<u8>, state: u8, message: &str, raw: &str) {
    out.push(state);
    put_str16(out, message);
    put_str16(out, raw);
}

fn write_exited_body(out: &mut Vec<u8>, code: i32) {
    out.extend_from_slice(&code.to_be_bytes());
}

fn write_screen_reply_body(out: &mut Vec<u8>, r: &ScreenResult) {
    out.reserve(48 + r.message.len() + r.text.len());
    out.extend_from_slice(&r.req_id.to_be_bytes());
    out.extend_from_slice(&r.cursor_col.to_be_bytes());
    out.extend_from_slice(&r.cursor_row.to_be_bytes());
    out.push(r.attention_state);
    out.extend_from_slice(&r.stripped_escape_sequences.to_be_bytes());
    out.extend_from_slice(&r.stripped_control_chars.to_be_bytes());
    out.push(u8::from(r.truncated));
    out.extend_from_slice(&r.original_bytes.to_be_bytes());
    out.extend_from_slice(&r.sanitized_bytes.to_be_bytes());
    put_str16(out, &r.message);
    out.extend_from_slice(r.text.as_bytes());
}

fn write_foreground_status_body(out: &mut Vec<u8>, req_id: u32, tripped: bool, reason: &str) {
    out.reserve(5 + reason.len());
    out.extend_from_slice(&req_id.to_be_bytes());
    out.push(u8::from(tripped));
    out.extend_from_slice(reason.as_bytes());
}

fn write_terminal_state_body(
    out: &mut Vec<u8>,
    req_id: u32,
    alt_screen_active: bool,
    password_prompt: bool,
    foreground_process: &str,
) {
    let flags = (u8::from(alt_screen_active) * FLAG_ALT_SCREEN)
        | (u8::from(password_prompt) * FLAG_PASSWORD_PROMPT);
    out.reserve(7 + foreground_process.len());
    out.extend_from_slice(&req_id.to_be_bytes());
    out.push(flags);
    put_str16(out, foreground_process);
}

fn finalize_frame(kind: u8, write_body: impl FnOnce(&mut Vec<u8>)) -> Vec<u8> {
    let mut body = Vec::new();
    write_body(&mut body);
    pack_frame(kind, &body)
}

/// Encodes a `0x81 OutputDelta` frame.
pub(crate) fn output_delta(seq: u64, cols: u16, rows: u16, data: &[u8]) -> Vec<u8> {
    let mut f = frame_header(T_OUTPUT_DELTA, 12 + data.len());
    write_output_delta_body(&mut f, seq, cols, rows, data);
    f
}

/// Encodes a `0x82 Snapshot` frame.
pub(crate) fn snapshot(seq: u64, cols: u16, rows: u16, resync: bool, vt: &[u8]) -> Vec<u8> {
    let mut f = frame_header(T_SNAPSHOT, 13 + vt.len());
    write_snapshot_body(&mut f, seq, cols, rows, resync, vt);
    f
}

/// Encodes a `0x83 Attention` frame.
pub(crate) fn attention(state: u8, message: &str, raw: &str) -> Vec<u8> {
    finalize_frame(T_ATTENTION, |b| {
        write_attention_body(b, state, message, raw);
    })
}

/// Encodes a `0x84 Exited` frame.
pub(crate) fn exited(code: i32) -> Vec<u8> {
    let mut f = frame_header(T_EXITED, 4);
    write_exited_body(&mut f, code);
    f
}

/// Encodes a `0x85 ScreenResult` frame.
pub(crate) fn screen_reply(r: &ScreenResult) -> Vec<u8> {
    finalize_frame(T_SCREEN_REPLY, |b| write_screen_reply_body(b, r))
}

/// Encodes a `0x86 ForegroundStatus` frame.
pub(crate) fn foreground_status(req_id: u32, tripped: bool, reason: &str) -> Vec<u8> {
    let mut f = frame_header(T_FOREGROUND_STATUS, 5 + reason.len());
    write_foreground_status_body(&mut f, req_id, tripped, reason);
    f
}

/// Encodes a `0x87 TerminalState` frame:
/// `[req_id: u32 BE][flags: u8][fg_len: u16 BE][fg: utf8]`.
/// `flags` bit 0 is `alt_screen_active`, bit 1 is `password_prompt`.
pub(crate) fn terminal_state(
    req_id: u32,
    alt_screen_active: bool,
    password_prompt: bool,
    foreground_process: &str,
) -> Vec<u8> {
    finalize_frame(T_TERMINAL_STATE, |b| {
        write_terminal_state_body(
            b,
            req_id,
            alt_screen_active,
            password_prompt,
            foreground_process,
        );
    })
}

/// One queued outbound frame.
struct OutFrame {
    kind: u8,
    data: Vec<u8>,
    off: usize,
}

/// The authenticated client connection and outbound queue owned by the holder event loop.
pub(crate) struct Client {
    pub(crate) stream: UnixStream,
    pub(crate) inbuf: Vec<u8>,
    out: VecDeque<OutFrame>,
    pub(crate) out_bytes: usize,
    pub(crate) resync: bool,
}

impl Client {
    /// Whether nothing is queued.
    pub(crate) fn drained(&self) -> bool {
        self.out.is_empty()
    }

    pub(crate) fn new(stream: UnixStream) -> Self {
        Self {
            stream,
            inbuf: Vec::new(),
            out: VecDeque::new(),
            out_bytes: 0,
            resync: false,
        }
    }

    /// Queues a frame that is never dropped; `false` means the client must be disconnected.
    pub(crate) fn push(&mut self, kind: u8, data: Vec<u8>) -> bool {
        self.out_bytes += data.len();
        self.out.push_back(OutFrame { kind, data, off: 0 });
        self.out_bytes <= OUTBOUND_HARD_CAP
    }

    /// Queues an `OutputDelta`, or on overflow drops every unstarted delta and snapshot
    /// and marks the client for a resync snapshot.
    pub(crate) fn push_delta(&mut self, data: Vec<u8>) {
        if self.resync {
            return;
        }
        if self.out_bytes + data.len() > OUTBOUND_CAP {
            let mut freed = 0;
            self.out.retain(|f| {
                let droppable = f.off == 0 && (f.kind == T_OUTPUT_DELTA || f.kind == T_SNAPSHOT);
                if droppable {
                    freed += f.data.len();
                }
                !droppable
            });
            self.out_bytes -= freed;
            self.resync = true;
            return;
        }
        self.push(T_OUTPUT_DELTA, data);
    }

    /// Writes as much as the socket takes; `Err` means the connection is gone.
    pub(crate) fn flush(&mut self) -> io::Result<()> {
        while let Some(f) = self.out.front_mut() {
            match self.stream.write(&f.data[f.off..]) {
                Ok(0) => return Err(ErrorKind::WriteZero.into()),
                Ok(n) => {
                    f.off += n;
                    self.out_bytes -= n;
                    if f.off == f.data.len() {
                        self.out.pop_front();
                    }
                }
                Err(e) if e.kind() == ErrorKind::WouldBlock => return Ok(()),
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }
}

/// Wire byte for an OSC 7501 state.
pub(crate) fn attention_byte(s: Option<&AgentStatus>) -> u8 {
    match s.map(|s| s.state) {
        None => 0,
        Some(AgentState::Idle) => 1,
        Some(AgentState::Working) => 2,
        Some(AgentState::Blocked | AgentState::Error) => 3,
        Some(AgentState::Done) => 4,
        Some(_) => 0,
    }
}

/// The OSC 7501 payload (`7501;state=...`) describing `s`, without introducer and terminator.
fn osc7501_raw(s: Option<&AgentStatus>) -> String {
    let full = String::from_utf8_lossy(&format_osc_7501_reply(s, true)).into_owned();
    full.trim_start_matches("\x1b]")
        .trim_end_matches('\x07')
        .to_string()
}

pub(crate) fn attention_frame(s: Option<&AgentStatus>) -> Vec<u8> {
    let msg = s.and_then(|s| s.message.as_deref()).unwrap_or("");
    attention(attention_byte(s), msg, &osc7501_raw(s))
}

/// A coalesced `0x82 Snapshot` of the authoritative viewport, cursor included.
pub(crate) fn snapshot_of(
    sb: &Scrollback,
    seq: u64,
    cols: u16,
    rows: u16,
    resync: bool,
) -> Vec<u8> {
    let opts = FormatOptions {
        kind: FormatKind::Vt,
        scope: FormatScope::Viewport,
        trim_trailing_spaces: true,
        ..FormatOptions::default()
    };
    let body = format_scrollback(sb, &opts);
    let cur = sb.cursor();
    let mut vt = String::with_capacity(body.len() + 32);
    vt.push_str("\x1b[0m\x1b[H\x1b[2J");
    vt.push_str(&body);
    vt.push_str(&format!(
        "\x1b[0m\x1b[{};{}H\x1b[?25{}",
        u32::from(cur.row) + 1,
        u32::from(cur.col) + 1,
        if cur.visible { 'h' } else { 'l' }
    ));
    snapshot(seq, cols, rows, resync, vt.as_bytes())
}

/// Keeps the last [`MAX_SCREEN_TEXT_BYTES`] of `text`, cut on a char boundary; `true` if cut.
fn cap_screen_text(text: &mut String) -> bool {
    if text.len() <= MAX_SCREEN_TEXT_BYTES {
        return false;
    }
    let start = text.ceil_char_boundary(text.len() - MAX_SCREEN_TEXT_BYTES);
    text.drain(..start);
    true
}

/// Builds the `ReadScreen` reply from sanitized plain text (tail-truncated to `max_lines`,
/// then to [`MAX_SCREEN_TEXT_BYTES`]).
pub(crate) fn read_screen(
    sb: &Scrollback,
    req_id: u32,
    max_lines: u32,
    include_scrollback: bool,
) -> ScreenResult {
    let scope = if include_scrollback {
        FormatScope::All
    } else {
        FormatScope::Viewport
    };
    let (mut text, rep) = format_plain_sanitized(sb, scope, &PlainFormatOptions::default());
    let raw = FormatOptions {
        kind: FormatKind::Plain,
        scope,
        trim_trailing_spaces: true,
        ..FormatOptions::default()
    };
    let original = format_scrollback(sb, &raw).len();
    let mut truncated = false;
    if max_lines > 0 {
        let lines: Vec<&str> = text.split('\n').collect();
        let keep = max_lines as usize;
        if lines.len() > keep {
            text = lines[lines.len() - keep..].join("\n");
            truncated = true;
        }
    }
    truncated |= cap_screen_text(&mut text);
    let sat = |n: usize| u32::try_from(n).unwrap_or(u32::MAX);
    let status = sb.agent_status();
    let cur = sb.cursor();
    ScreenResult {
        req_id,
        cursor_col: u32::from(cur.col),
        cursor_row: u32::from(cur.row),
        attention_state: attention_byte(status),
        stripped_escape_sequences: sat(rep.hidden_cells_stripped
            + rep.low_contrast_cells_stripped
            + rep.hyperlinks_stripped),
        stripped_control_chars: sat(rep.invisible_codepoints_stripped
            + rep.bidi_controls_stripped
            + rep.tag_codepoints_stripped
            + rep.variation_selectors_stripped
            + rep.combining_marks_trimmed),
        truncated,
        original_bytes: original as u64,
        sanitized_bytes: text.len() as u64,
        message: status.and_then(|s| s.message.clone()).unwrap_or_default(),
        text,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn screen_text_is_capped_on_a_char_boundary_under_the_frame_cap() {
        let mut short = "abc".to_string();
        assert!(!cap_screen_text(&mut short));
        assert_eq!(short, "abc");
        let mut text = format!("x{}", "\u{20ac}".repeat(MAX_SCREEN_TEXT_BYTES / 3 + 10));
        assert!(text.len() > MAX_SCREEN_TEXT_BYTES);
        assert!(cap_screen_text(&mut text));
        assert!(text.len() <= MAX_SCREEN_TEXT_BYTES);
        assert!(text.chars().all(|c| c == '\u{20ac}'));
        let r = ScreenResult {
            truncated: true,
            message: "m".repeat(usize::from(u16::MAX) + 10),
            text,
            ..ScreenResult::default()
        };
        let f = screen_reply(&r);
        let len = u32::from_be_bytes([f[0], f[1], f[2], f[3]]) as usize;
        assert_eq!(len, f.len() - HEADER_LEN);
        assert!(len < MAX_INBOUND_FRAME, "{len}");
        assert_eq!(f[4], T_SCREEN_REPLY);
    }

    #[test]
    fn drains_split_frames_and_skips_unknown() {
        let mut buf = ClientFrame::Input(b"ls\n".to_vec()).encode_frame();
        buf.extend(
            ClientFrame::Resize {
                cols: 100,
                rows: 30,
            }
            .encode_frame(),
        );
        buf.extend(pack_frame(0x7f, b"future"));
        buf.extend(
            ClientFrame::ReadScreen {
                req_id: 9,
                max_lines: 5,
                include_scrollback: true,
            }
            .encode_frame(),
        );
        let tail = ClientFrame::CheckForeground { req_id: 1 }.encode_frame();
        buf.extend(&tail[..3]);
        let got = drain_frames(&mut buf);
        assert_eq!(
            got,
            Ok(vec![
                ClientFrame::Input(b"ls\n".to_vec()),
                ClientFrame::Resize {
                    cols: 100,
                    rows: 30
                },
                ClientFrame::ReadScreen {
                    req_id: 9,
                    max_lines: 5,
                    include_scrollback: true
                },
            ])
        );
        buf.extend(&tail[3..]);
        assert_eq!(
            drain_frames(&mut buf),
            Ok(vec![ClientFrame::CheckForeground { req_id: 1 }])
        );
        assert!(buf.is_empty());
    }

    #[test]
    fn rejects_oversized_and_malformed_frames() {
        let mut big = ((MAX_INBOUND_FRAME + 1) as u32).to_be_bytes().to_vec();
        big.push(T_INPUT);
        assert_eq!(drain_frames(&mut big), Err("inbound frame too large"));
        assert_eq!(
            read_frame(&mut big.as_slice()).map_err(|e| e.kind()),
            Err(ErrorKind::InvalidData)
        );

        assert!(ClientFrame::decode(T_RESIZE, &[0, 1]).is_err());
        assert!(ClientFrame::decode(T_RESIZE, &[0, 0, 0, 24]).is_err());
        assert!(ClientFrame::decode(T_REQUEST_SNAPSHOT, &[1]).is_err());
        assert!(ClientFrame::decode(T_UPDATE_METADATA, &[1, 0, 2, b'a']).is_err());
        assert!(ClientFrame::decode(T_UPDATE_METADATA, &[1, 0, 1, 0xff]).is_err());
        assert!(ClientFrame::decode(0x7f, &[]).is_err());
        assert!(HolderFrame::decode(0x99, &[]).is_err());
        assert!(HolderFrame::decode(T_EXITED, &[0, 1]).is_err());
        assert!(HolderFrame::decode(T_EXITED, &[0, 0, 0, 1, 2]).is_err());

        let huge = vec![0u8; MAX_INBOUND_FRAME + 1];
        let mut sink = Vec::new();
        assert_eq!(
            write_frame(&mut sink, T_INPUT, &huge).map_err(|e| e.kind()),
            Err(ErrorKind::InvalidData)
        );

        match ClientFrame::decode(T_UPDATE_METADATA, &[3, 0, 1, b'a']) {
            Ok(frame) => assert_eq!(
                frame,
                ClientFrame::UpdateMetadata {
                    share_mode: 3,
                    title: "a".into()
                }
            ),
            Err(e) => panic!("unexpected decode error: {e}"),
        }
    }

    #[test]
    fn every_client_and_holder_frame_round_trips() {
        let client = [
            ClientFrame::Input(b"ls\r".to_vec()),
            ClientFrame::Resize {
                cols: 120,
                rows: 40,
            },
            ClientFrame::RequestSnapshot,
            ClientFrame::ReadScreen {
                req_id: 7,
                max_lines: 10,
                include_scrollback: true,
            },
            ClientFrame::CheckForeground { req_id: 9 },
            ClientFrame::Close { force: true },
            ClientFrame::UpdateMetadata {
                share_mode: 3,
                title: "sh\u{00e9}ll".into(),
            },
            ClientFrame::GetTerminalState { req_id: 11 },
        ];
        for frame in client {
            let mut wire = Vec::new();
            if let Err(e) = write_client_frame(&mut wire, &frame) {
                panic!("write_client_frame failed: {e}");
            }
            let (ty, payload) = match read_frame(&mut wire.as_slice()) {
                Ok(v) => v,
                Err(e) => panic!("read_frame failed: {e}"),
            };
            let decoded = match ClientFrame::decode(ty, &payload) {
                Ok(v) => v,
                Err(e) => panic!("ClientFrame::decode failed: {e}"),
            };
            assert_eq!(decoded, frame);
            assert_eq!(
                ClientFrame::decode_server(ty, &payload),
                Ok(Some(frame.clone()))
            );
        }

        let holder = [
            HolderFrame::OutputDelta {
                seq: 1,
                cols: 80,
                rows: 24,
                data: b"x".to_vec(),
            },
            HolderFrame::Snapshot {
                seq: 2,
                cols: 80,
                rows: 24,
                resync_required: true,
                vt: b"vt".to_vec(),
            },
            HolderFrame::Attention {
                state: 3,
                message: "need".into(),
                raw: "state=blocked".into(),
            },
            HolderFrame::Exited { exit_code: -1 },
            HolderFrame::ScreenResult(ScreenResult {
                req_id: 3,
                cursor_col: 4,
                cursor_row: 5,
                attention_state: 3,
                stripped_escape_sequences: 1,
                stripped_control_chars: 2,
                truncated: true,
                original_bytes: 100,
                sanitized_bytes: 2,
                message: "m".into(),
                text: "hi".into(),
            }),
            HolderFrame::ForegroundStatus {
                req_id: 9,
                tripped: true,
                reason: "sudo".into(),
            },
            HolderFrame::TerminalState {
                req_id: 11,
                alt_screen_active: true,
                password_prompt: true,
                foreground_process: "vim".into(),
            },
        ];
        for frame in holder {
            let wire = frame.encode_frame();
            let decoded = match read_holder_frame(&mut wire.as_slice()) {
                Ok(v) => v,
                Err(e) => panic!("read_holder_frame failed: {e}"),
            };
            assert_eq!(decoded, frame);
        }
    }

    #[test]
    fn server_encoders_match_holder_frame_codec() {
        let f = output_delta(5, 80, 24, b"hi");
        assert_eq!(&f[..5], &[0, 0, 0, 14, T_OUTPUT_DELTA]);
        assert_eq!(
            f,
            HolderFrame::OutputDelta {
                seq: 5,
                cols: 80,
                rows: 24,
                data: b"hi".to_vec(),
            }
            .encode_frame()
        );
        let s = snapshot(1, 80, 24, true, b"vt");
        assert_eq!(s[5 + 12], 1);
        assert_eq!(
            s,
            HolderFrame::Snapshot {
                seq: 1,
                cols: 80,
                rows: 24,
                resync_required: true,
                vt: b"vt".to_vec(),
            }
            .encode_frame()
        );
        let a = attention(2, "m", "r");
        assert_eq!(&a[5..], &[2, 0, 1, b'm', 0, 1, b'r']);
        assert_eq!(
            a,
            HolderFrame::Attention {
                state: 2,
                message: "m".into(),
                raw: "r".into(),
            }
            .encode_frame()
        );
        assert_eq!(
            exited(7),
            HolderFrame::Exited { exit_code: 7 }.encode_frame()
        );
        assert_eq!(
            foreground_status(4, true, "ssh"),
            HolderFrame::ForegroundStatus {
                req_id: 4,
                tripped: true,
                reason: "ssh".into(),
            }
            .encode_frame()
        );
        let t = terminal_state(7, true, true, "vim");
        assert_eq!(&t[..5], &[0, 0, 0, 10, T_TERMINAL_STATE]);
        assert_eq!(&t[5..], &[0, 0, 0, 7, 0b11, 0, 3, b'v', b'i', b'm']);
        assert_eq!(
            t,
            HolderFrame::TerminalState {
                req_id: 7,
                alt_screen_active: true,
                password_prompt: true,
                foreground_process: "vim".into(),
            }
            .encode_frame()
        );
    }

    #[test]
    fn req_id_and_token_eq_and_handshake() {
        assert_eq!(
            HolderFrame::ForegroundStatus {
                req_id: 5,
                tripped: false,
                reason: String::new(),
            }
            .req_id(),
            Some(5)
        );
        assert_eq!(
            HolderFrame::TerminalState {
                req_id: 6,
                alt_screen_active: false,
                password_prompt: false,
                foreground_process: String::new(),
            }
            .req_id(),
            Some(6)
        );
        assert_eq!(HolderFrame::Exited { exit_code: 0 }.req_id(), None);

        let tok = [0x42u8; TOKEN_LEN];
        assert!(token_eq(&tok, &tok));
        let mut wrong = tok;
        wrong[0] ^= 1;
        assert!(!token_eq(&tok, &wrong));
        assert!(!token_eq(&tok, &tok[..TOKEN_LEN - 1]));

        let (mut cli, mut srv) = match UnixStream::pair() {
            Ok(p) => p,
            Err(e) => panic!("socketpair: {e}"),
        };
        let handle = std::thread::spawn(move || {
            let mut hs = [0u8; HANDSHAKE_LEN];
            if let Err(e) = srv.read_exact(&mut hs) {
                panic!("read hs: {e}");
            }
            assert_eq!(&hs[..MAGIC.len()], MAGIC);
            assert!(token_eq(&tok, &hs[MAGIC.len()..]));
            let _ = srv.write_all(&[ACCEPT]);
        });
        if let Err(e) = client_handshake(&mut cli, &tok) {
            panic!("client_handshake failed: {e}");
        }
        if handle.join().is_err() {
            panic!("server thread panicked");
        }
    }

    fn pair() -> (Client, UnixStream) {
        let (a, b) = match UnixStream::pair() {
            Ok(p) => p,
            Err(e) => panic!("socketpair: {e}"),
        };
        let _ = a.set_nonblocking(true);
        (Client::new(a), b)
    }

    #[test]
    fn overflow_drops_unstarted_deltas_and_requests_resync() {
        let (mut c, _peer) = pair();
        c.push(T_SCREEN_REPLY, vec![1; 10]);
        c.push_delta(vec![0; OUTBOUND_CAP / 2]);
        c.push_delta(vec![0; OUTBOUND_CAP / 2]);
        assert!(c.resync);
        assert_eq!(c.out.len(), 1);
        assert_eq!(c.out_bytes, 10);
        c.push_delta(vec![0; 4]);
        assert_eq!(
            c.out.len(),
            1,
            "deltas are skipped while a resync is pending"
        );
    }

    #[test]
    fn attention_mapping() {
        assert_eq!(attention_byte(None), 0);
        assert_eq!(
            attention_byte(Some(&AgentStatus::new(AgentState::Working))),
            2
        );
        assert_eq!(attention_byte(Some(&AgentStatus::new(AgentState::Done))), 4);
        assert_eq!(osc7501_raw(None), "7501;none");
    }
}
