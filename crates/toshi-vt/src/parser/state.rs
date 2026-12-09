#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum State {
    Ground,
    Esc,
    EscIntermediate,
    CsiEntry,
    CsiParam,
    CsiIntermediate,
    /// Malformed control sequence: consumed up to its final byte, never dispatched.
    CsiIgnore,
    OscString,
    OscEsc,
    ApcString,
    ApcEsc,
    /// `ESC P` seen; the header (params, intermediates, final) is collected raw.
    DcsEntry,
    DcsParam,
    DcsIntermediate,
    /// Malformed DCS header: consumed up to ST, CAN or SUB, never dispatched.
    DcsIgnore,
    /// `ESC` inside an ignored DCS: only `\` ends it; anything else but
    /// CAN/SUB (abort) or another `ESC` resumes ignoring.
    DcsIgnoreEsc,
    DcsString,
    DcsEsc,
    /// `lo..=hi` is the valid range for the next continuation byte (RFC 3629 §4).
    Utf8 {
        need: u8,
        acc: u32,
        lo: u8,
        hi: u8,
    },
}

pub(super) const MAX_PARAMS: usize = 16;
/// Ghostty `termio/Thread.zig` `sync_reset_ms`.
pub(super) const SYNC_TIMEOUT: std::time::Duration = std::time::Duration::from_millis(1000);
