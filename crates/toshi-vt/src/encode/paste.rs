//! Bracketed paste: safety checks, sanitisation and wrapping.

pub(super) const PASTE_START: &str = "\x1b[200~";
/// End of a bracketed paste.
pub(super) const PASTE_END: &str = "\x1b[201~";

/// Whether pasting `text` cannot run a command or escape bracketed paste.
///
/// Unsafe text contains a line break, the bracketed-paste end marker
/// (`ESC [ 201 ~`), DEL, any C0 control character other than tab, or any C1
/// control character (U+0080..=U+009F, which includes the 8-bit CSI and NEL).
/// Empty text is safe.
pub fn paste_is_safe(text: &str) -> bool {
    !text.contains(PASTE_END)
        && !text
            .chars()
            .any(|c| ((c as u32) < 0x20 && c != '\t') || c == '\x7f' || is_c1(c))
}

/// Options for [`encode_paste_with_options`].
///
/// There is no option to keep paste markers or unsafe controls: they are
/// always removed.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct PasteOptions {
    /// Wrap the text in `ESC [ 200 ~` ... `ESC [ 201 ~` (mode 2004).
    pub bracketed: bool,
    /// Turn `\r\n` and `\n` into `\r`, as a typed Enter would send.
    pub normalize_newlines: bool,
    /// With `bracketed`, wrap empty text too instead of sending nothing.
    pub wrap_empty: bool,
}

/// Whether `ch` is removed from pasted text: a C0 control other than tab,
/// line feed and carriage return, DEL, or a C1 control (U+0080..=U+009F).
pub fn is_unsafe_paste_char(ch: char) -> bool {
    ((ch as u32) < 0x20 && !matches!(ch, '\t' | '\n' | '\r')) || ch == '\x7f' || is_c1(ch)
}

fn is_c1(ch: char) -> bool {
    matches!(ch, '\u{0080}'..='\u{009f}')
}

/// 7-bit and 8-bit (C1 CSI) forms of the bracketed-paste markers.
const PASTE_MARKERS: [&str; 4] = [PASTE_START, PASTE_END, "\u{009b}200~", "\u{009b}201~"];

/// Removes every bracketed-paste marker, including markers that removing
/// another would reassemble, in one linear pass.
///
/// `out` is kept free of markers: every marker ends in `~`, so a new one can
/// only appear when a `~` is pushed, and then only as a suffix. Removing that
/// suffix leaves the earlier, already marker-free prefix. Markers start with
/// `ESC` or U+009B and end with `~`, so no two can overlap and the result is
/// the same as removing them repeatedly until none is left.
pub(super) fn strip_paste_markers(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        out.push(ch);
        if ch == '~'
            && let Some(marker) = PASTE_MARKERS.iter().find(|m| out.ends_with(*m))
        {
            out.truncate(out.len() - marker.len());
        }
    }
    out
}

/// Turns `\r\n` and lone `\n` into `\r`.
fn normalize_paste_newlines(text: &str) -> String {
    text.replace("\r\n", "\r").replace('\n', "\r")
}

/// Pasted text as it may reach the application, without the bracketed-paste
/// wrapper: every 7-bit and 8-bit paste marker removed (including ones that
/// removal would reassemble), then every [`is_unsafe_paste_char`] removed.
/// Without `bracketed`, `\r\n` and `\n` become `\r`.
pub fn sanitize_paste(text: &str, bracketed: bool) -> String {
    paste_body(text, !bracketed)
}

fn paste_body(text: &str, normalize_newlines: bool) -> String {
    let mut body = strip_paste_markers(text);
    body.retain(|c| !is_unsafe_paste_char(c));
    if normalize_newlines {
        body = normalize_paste_newlines(&body);
    }
    body
}

/// Encode pasted text for the application under `opts`.
///
/// Every 7-bit and 8-bit bracketed-paste marker is removed first, so the
/// paste cannot end (or restart) bracketed mode early. Then every
/// [`is_unsafe_paste_char`] is removed, always, and line breaks are normalized
/// with `normalize_newlines`. With `bracketed` the result is wrapped in
/// `ESC [ 200 ~` ... `ESC [ 201 ~`, also when removal left it empty. Empty
/// text encodes to nothing unless both `bracketed` and `wrap_empty` are set.
pub fn encode_paste_with_options(text: &str, opts: PasteOptions) -> Vec<u8> {
    if text.is_empty() && !(opts.bracketed && opts.wrap_empty) {
        return Vec::new();
    }
    let body = paste_body(text, opts.normalize_newlines);
    if !opts.bracketed {
        return body.into_bytes();
    }
    let mut out = Vec::with_capacity(body.len() + PASTE_START.len() + PASTE_END.len());
    out.extend_from_slice(PASTE_START.as_bytes());
    out.extend_from_slice(body.as_bytes());
    out.extend_from_slice(PASTE_END.as_bytes());
    out
}

/// Encode pasted text for the application.
///
/// Removes every bracketed-paste marker and unsafe control (see
/// [`sanitize_paste`]). With `bracketed` (mode 2004) the text is wrapped in
/// `ESC [ 200 ~` ... `ESC [ 201 ~`; without it `\r\n` and `\n` become `\r`.
/// Empty text encodes to nothing.
pub fn encode_paste(text: &str, bracketed: bool) -> Vec<u8> {
    encode_paste_with_options(
        text,
        PasteOptions {
            bracketed,
            normalize_newlines: !bracketed,
            wrap_empty: false,
        },
    )
}
