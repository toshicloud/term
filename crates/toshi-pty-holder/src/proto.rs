//! Holder <-> client binary wire protocol.

use std::collections::VecDeque;
use std::io::{ErrorKind, Write};
use std::os::unix::net::UnixStream;

use toshi_vt::{
    AgentState, AgentStatus, FormatKind, FormatOptions, FormatScope, PlainFormatOptions,
    Scrollback, format_osc_7501_reply, format_plain_sanitized, format_scrollback,
};

/// Outbound queue cap per client; beyond it pending `OutputDelta` frames are dropped.
pub(crate) const OUTBOUND_CAP: usize = 2 * 1024 * 1024;
/// A client whose non-droppable backlog grows past this is disconnected.
const OUTBOUND_HARD_CAP: usize = 32 * 1024 * 1024;

/// Handshake magic.
pub(crate) const MAGIC: &[u8; 4] = b"TPTH";
/// Handshake length: magic + 32-byte token.
pub(crate) const HANDSHAKE_LEN: usize = 36;
/// Largest inbound payload; a bigger frame drops the connection.
pub(crate) const MAX_INBOUND_FRAME: usize = 4 * 1024 * 1024;
/// Largest `ReadScreen` text; keeps every `0x85` frame well under the 4 MiB frame cap.
pub(crate) const MAX_SCREEN_TEXT_BYTES: usize = 3 * 1024 * 1024;
/// Frame header: `len: u32 BE` + `frame_type: u8`.
pub(crate) const HEADER_LEN: usize = 5;

/// `OutputDelta` frame type.
pub(crate) const T_OUTPUT_DELTA: u8 = 0x81;
/// `Snapshot` frame type.
pub(crate) const T_SNAPSHOT: u8 = 0x82;
/// `Attention` frame type.
pub(crate) const T_ATTENTION: u8 = 0x83;
/// `Exited` frame type.
pub(crate) const T_EXITED: u8 = 0x84;
/// `ScreenResult` frame type.
pub(crate) const T_SCREEN_REPLY: u8 = 0x85;
/// `ForegroundStatus` frame type.
pub(crate) const T_FOREGROUND_STATUS: u8 = 0x86;
/// `TerminalState` frame type (`alt_screen_active`, `password_prompt`, `foreground_process`).
pub(crate) const T_TERMINAL_STATE: u8 = 0x87;

/// A decoded client frame.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum ClientFrame {
    /// `0x01`: bytes for the PTY.
    Input(Vec<u8>),
    /// `0x02`: new size.
    Resize { cols: u16, rows: u16 },
    /// `0x03`: send a `Snapshot`.
    RequestSnapshot,
    /// `0x04`: sanitized screen text.
    ReadScreen {
        req_id: u32,
        max_lines: u32,
        include_scrollback: bool,
    },
    /// `0x05`: tripwire inspection.
    CheckForeground { req_id: u32 },
    /// `0x06`: terminate the child.
    Close { force: bool },
    /// `0x07`: new share mode byte and title.
    UpdateMetadata { share_mode: u8, title: String },
    /// `0x08`: best-effort terminal state metadata (`alt_screen`, `password_prompt`, `fg`).
    GetTerminalState { req_id: u32 },
    /// An unknown frame type, ignored for forward compatibility.
    Unknown(u8),
}

fn be16(b: &[u8]) -> u16 {
    u16::from_be_bytes([b[0], b[1]])
}

fn be32(b: &[u8]) -> u32 {
    u32::from_be_bytes([b[0], b[1], b[2], b[3]])
}

/// Decodes one frame body; `Err` is a protocol violation.
pub(crate) fn decode(kind: u8, p: &[u8]) -> Result<ClientFrame, &'static str> {
    Ok(match kind {
        0x01 => ClientFrame::Input(p.to_vec()),
        0x02 => {
            if p.len() != 4 {
                return Err("Resize: bad length");
            }
            let (cols, rows) = (be16(p), be16(&p[2..]));
            if cols == 0 || rows == 0 {
                return Err("Resize: zero size");
            }
            ClientFrame::Resize { cols, rows }
        }
        0x03 => ClientFrame::RequestSnapshot,
        0x04 => {
            if p.len() != 9 {
                return Err("ReadScreen: bad length");
            }
            ClientFrame::ReadScreen {
                req_id: be32(p),
                max_lines: be32(&p[4..]),
                include_scrollback: p[8] != 0,
            }
        }
        0x05 => {
            if p.len() != 4 {
                return Err("CheckForeground: bad length");
            }
            ClientFrame::CheckForeground { req_id: be32(p) }
        }
        0x06 => {
            if p.len() != 1 {
                return Err("Close: bad length");
            }
            ClientFrame::Close { force: p[0] != 0 }
        }
        0x07 => {
            if p.len() < 3 {
                return Err("UpdateMetadata: short");
            }
            let n = usize::from(be16(&p[1..]));
            if p.len() != 3 + n {
                return Err("UpdateMetadata: bad title length");
            }
            let title = std::str::from_utf8(&p[3..])
                .map_err(|_| "UpdateMetadata: title not UTF-8")?
                .to_string();
            ClientFrame::UpdateMetadata {
                share_mode: p[0],
                title,
            }
        }
        0x08 => {
            if p.len() != 4 {
                return Err("GetTerminalState: bad length");
            }
            ClientFrame::GetTerminalState { req_id: be32(p) }
        }
        k => ClientFrame::Unknown(k),
    })
}

/// Pops every complete frame from the front of `buf`.
pub(crate) fn drain_frames(buf: &mut Vec<u8>) -> Result<Vec<ClientFrame>, &'static str> {
    let mut out = Vec::new();
    let mut off = 0;
    loop {
        let rest = &buf[off..];
        if rest.len() < HEADER_LEN {
            break;
        }
        let len = be32(rest) as usize;
        if len > MAX_INBOUND_FRAME {
            return Err("inbound frame too large");
        }
        if rest.len() < HEADER_LEN + len {
            break;
        }
        out.push(decode(rest[4], &rest[HEADER_LEN..HEADER_LEN + len])?);
        off += HEADER_LEN + len;
    }
    buf.drain(..off);
    Ok(out)
}

fn frame(kind: u8, payload_len: usize) -> Vec<u8> {
    let mut f = Vec::with_capacity(HEADER_LEN + payload_len);
    f.extend_from_slice(&(payload_len as u32).to_be_bytes());
    f.push(kind);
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

/// `0x81 OutputDelta`.
pub(crate) fn output_delta(seq: u64, cols: u16, rows: u16, data: &[u8]) -> Vec<u8> {
    let mut f = frame(T_OUTPUT_DELTA, 12 + data.len());
    f.extend_from_slice(&seq.to_be_bytes());
    f.extend_from_slice(&cols.to_be_bytes());
    f.extend_from_slice(&rows.to_be_bytes());
    f.extend_from_slice(data);
    f
}

/// `0x82 Snapshot`.
pub(crate) fn snapshot(seq: u64, cols: u16, rows: u16, resync: bool, vt: &[u8]) -> Vec<u8> {
    let mut f = frame(T_SNAPSHOT, 13 + vt.len());
    f.extend_from_slice(&seq.to_be_bytes());
    f.extend_from_slice(&cols.to_be_bytes());
    f.extend_from_slice(&rows.to_be_bytes());
    f.push(u8::from(resync));
    f.extend_from_slice(vt);
    f
}

/// `0x83 Attention`.
pub(crate) fn attention(state: u8, msg: &str, raw: &str) -> Vec<u8> {
    let mut body = vec![state];
    put_str16(&mut body, msg);
    put_str16(&mut body, raw);
    let mut f = frame(T_ATTENTION, body.len());
    f.extend_from_slice(&body);
    f
}

/// `0x84 Exited`.
pub(crate) fn exited(code: i32) -> Vec<u8> {
    let mut f = frame(T_EXITED, 4);
    f.extend_from_slice(&code.to_be_bytes());
    f
}

/// Fields of a `0x85 ScreenResult`.
#[derive(Debug, Default)]
pub(crate) struct ScreenResult {
    pub(crate) req_id: u32,
    pub(crate) cursor_col: u32,
    pub(crate) cursor_row: u32,
    pub(crate) attention_state: u8,
    pub(crate) stripped_escape_sequences: u32,
    pub(crate) stripped_control_chars: u32,
    pub(crate) truncated: bool,
    pub(crate) original_bytes: u64,
    pub(crate) sanitized_bytes: u64,
    pub(crate) msg: String,
    pub(crate) text: String,
}

/// `0x85 ScreenResult`.
pub(crate) fn screen_reply(r: &ScreenResult) -> Vec<u8> {
    let mut b = Vec::with_capacity(48 + r.msg.len() + r.text.len());
    b.extend_from_slice(&r.req_id.to_be_bytes());
    b.extend_from_slice(&r.cursor_col.to_be_bytes());
    b.extend_from_slice(&r.cursor_row.to_be_bytes());
    b.push(r.attention_state);
    b.extend_from_slice(&r.stripped_escape_sequences.to_be_bytes());
    b.extend_from_slice(&r.stripped_control_chars.to_be_bytes());
    b.push(u8::from(r.truncated));
    b.extend_from_slice(&r.original_bytes.to_be_bytes());
    b.extend_from_slice(&r.sanitized_bytes.to_be_bytes());
    put_str16(&mut b, &r.msg);
    b.extend_from_slice(r.text.as_bytes());
    let mut f = frame(T_SCREEN_REPLY, b.len());
    f.extend_from_slice(&b);
    f
}

/// `0x86 ForegroundStatus`.
pub(crate) fn foreground_status(req_id: u32, tripped: bool, reason: &str) -> Vec<u8> {
    let mut f = frame(T_FOREGROUND_STATUS, 5 + reason.len());
    f.extend_from_slice(&req_id.to_be_bytes());
    f.push(u8::from(tripped));
    f.extend_from_slice(reason.as_bytes());
    f
}

/// `0x87 TerminalState`: `[req_id: u32 BE][flags: u8][fg_len: u16 BE][fg: utf8]`.
/// `flags` bit 0 is `alt_screen_active`, bit 1 is `password_prompt`.
pub(crate) fn terminal_state(
    req_id: u32,
    alt_screen_active: bool,
    password_prompt: bool,
    foreground_process: &str,
) -> Vec<u8> {
    let flags = u8::from(alt_screen_active) | (u8::from(password_prompt) << 1);
    let mut body = Vec::with_capacity(7 + foreground_process.len());
    body.extend_from_slice(&req_id.to_be_bytes());
    body.push(flags);
    put_str16(&mut body, foreground_process);
    let mut f = frame(T_TERMINAL_STATE, body.len());
    f.extend_from_slice(&body);
    f
}

/// One queued outbound frame.
struct OutFrame {
    kind: u8,
    data: Vec<u8>,
    off: usize,
}

/// The authenticated client and its outbound queue.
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
    pub(crate) fn flush(&mut self) -> std::io::Result<()> {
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
        msg: status.and_then(|s| s.message.clone()).unwrap_or_default(),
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
        // 3-byte chars plus one leading byte, so the cut point falls inside a char.
        let mut text = format!("x{}", "\u{20ac}".repeat(MAX_SCREEN_TEXT_BYTES / 3 + 10));
        assert!(text.len() > MAX_SCREEN_TEXT_BYTES);
        assert!(cap_screen_text(&mut text));
        assert!(text.len() <= MAX_SCREEN_TEXT_BYTES);
        assert!(text.chars().all(|c| c == '\u{20ac}'));
        let r = ScreenResult {
            truncated: true,
            msg: "m".repeat(usize::from(u16::MAX) + 10),
            text,
            ..ScreenResult::default()
        };
        let f = screen_reply(&r);
        let len = u32::from_be_bytes([f[0], f[1], f[2], f[3]]) as usize;
        assert_eq!(len, f.len() - HEADER_LEN);
        assert!(len < MAX_INBOUND_FRAME, "{len}");
        assert_eq!(f[4], T_SCREEN_REPLY);
    }

    fn enc(kind: u8, p: &[u8]) -> Vec<u8> {
        let mut f = frame(kind, p.len());
        f.extend_from_slice(p);
        f
    }

    #[test]
    fn drains_split_frames() {
        let mut buf = enc(0x01, b"ls\n");
        buf.extend(enc(0x02, &[0, 100, 0, 30]));
        buf.extend(enc(0x04, &[0, 0, 0, 9, 0, 0, 0, 5, 1]));
        let tail = enc(0x05, &[0, 0, 0, 1]);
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
    fn rejects_oversized_and_malformed() {
        let mut big = ((MAX_INBOUND_FRAME + 1) as u32).to_be_bytes().to_vec();
        big.push(0x01);
        assert!(drain_frames(&mut big).is_err());
        assert!(decode(0x02, &[0, 1]).is_err());
        assert!(decode(0x07, &[1, 0, 2, b'a']).is_err());
        assert_eq!(
            decode(0x07, &[3, 0, 1, b'a']),
            Ok(ClientFrame::UpdateMetadata {
                share_mode: 3,
                title: "a".into()
            })
        );
    }

    #[test]
    fn encodes_outbound_headers() {
        let f = output_delta(5, 80, 24, b"hi");
        assert_eq!(&f[..5], &[0, 0, 0, 14, T_OUTPUT_DELTA]);
        let s = snapshot(1, 80, 24, true, b"");
        assert_eq!(s[5 + 12], 1);
        let a = attention(2, "m", "r");
        assert_eq!(&a[5..], &[2, 0, 1, b'm', 0, 1, b'r']);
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

    #[test]
    fn terminal_state_request_and_reply_encode_and_decode() {
        assert_eq!(
            decode(0x08, &[0, 0, 0, 7]),
            Ok(ClientFrame::GetTerminalState { req_id: 7 })
        );
        assert!(decode(0x08, &[0, 1]).is_err());
        let f = terminal_state(7, true, true, "vim");
        assert_eq!(&f[..5], &[0, 0, 0, 10, T_TERMINAL_STATE]);
        assert_eq!(&f[5..], &[0, 0, 0, 7, 0b11, 0, 3, b'v', b'i', b'm']);
        let f_alt = terminal_state(9, true, false, "");
        assert_eq!(&f_alt[5..], &[0, 0, 0, 9, 0b01, 0, 0]);
    }
}
