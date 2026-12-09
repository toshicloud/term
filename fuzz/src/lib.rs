//! Fuzz drivers for `toshi-vt`.
//!
//! Each `fuzz_*` function is a pure driver over arbitrary bytes: the
//! `fuzz/` binaries (built only under the `libfuzzer` feature via
//! `cargo-fuzz`) are thin `libfuzzer-sys` wrappers around them, and the
//! unit tests at the bottom of this file exercise the same drivers
//! deterministically on seed inputs so the targets also run on stable Rust
//! under `cargo test`.

#![forbid(unsafe_code)]

use toshi_vt::encode::sanitize_paste;
use toshi_vt::formatter::{
    FormatKind, FormatOptions, FormatScope, PlainFormatOptions, format_plain_sanitized,
    format_scrollback,
};
use toshi_vt::{Scrollback, VtParser, encode_paste, paste_is_safe};

const COLS: u16 = 80;
const ROWS: u16 = 24;
const HISTORY_ROWS: usize = 1024;

fn terminal() -> (Scrollback, VtParser) {
    (Scrollback::new(COLS, ROWS, HISTORY_ROWS), VtParser::new())
}

/// Feed arbitrary bytes into a fresh scrollback through the VT parser.
pub fn fuzz_feed(data: &[u8]) {
    let (mut sb, mut parser) = terminal();
    parser.feed(data, sb.as_sink());
}

/// Derive dimensions from `header`/`next`, alternating edge sizes
/// (including `0x0`, which the grid clamps) with bounded derived sizes.
fn derived_dims(header: u8, next: u8, round: usize) -> (u16, u16) {
    const EDGES: [(u16, u16); 8] = [
        (0, 0),
        (1, 1),
        (1, 24),
        (80, 1),
        (2, 3),
        (256, 1),
        (1, 256),
        (120, 40),
    ];
    if round.is_multiple_of(2) {
        EDGES[(usize::from(header) + round) % EDGES.len()]
    } else {
        (
            1 + u16::from(header % 240),
            1 + u16::from(next.rotate_left(3) % 120),
        )
    }
}

/// Feed `data` in chunks, resizing the grid between chunks across derived
/// and edge sizes (`0x0`, `1x1`, wide, tall). Sizes are bounded so a fuzz
/// input cannot force a huge allocation.
pub fn fuzz_resize(data: &[u8]) {
    let (mut sb, mut parser) = terminal();
    sb.resize(0, 0);
    sb.resize(1, 1);
    let mut offset = 0usize;
    let mut round = 0usize;
    while offset < data.len() {
        let header = data[offset];
        let next = if offset + 1 < data.len() {
            data[offset + 1]
        } else {
            0
        };
        let (cols, rows) = derived_dims(header, next, round);
        sb.resize(cols, rows);
        offset += 1;
        let end = (offset + 32).min(data.len());
        parser.feed(&data[offset..end], sb.as_sink());
        offset = end;
        round += 1;
    }
    let _ = sb.dimensions();
}

/// True for paste chars removed by sanitisation: C0 other than tab/LF/CR,
/// DEL, and C1 controls (mirrors the documented `sanitize_paste` contract).
fn is_unsafe_paste_char(ch: char) -> bool {
    ((ch as u32) < 0x20 && !matches!(ch, '\t' | '\n' | '\r'))
        || ch == '\u{7f}'
        || ('\u{80}'..='\u{9f}').contains(&ch)
}

/// Run paste encoding/sanitisation on arbitrary bytes read as lossy UTF-8,
/// for both bracketed modes, asserting the safety invariants: no paste
/// markers or unsafe controls survive sanitisation, unbracketed encoding is
/// exactly the sanitised body, bracketed encoding wraps that body, and safe
/// text is unchanged by sanitisation.
pub fn fuzz_encode_paste(data: &[u8]) {
    let text = String::from_utf8_lossy(data);
    let safe = paste_is_safe(&text);
    for bracketed in [true, false] {
        let encoded = encode_paste(&text, bracketed);
        let sanitized = sanitize_paste(&text, bracketed);
        assert!(
            !sanitized.contains("\u{1b}[200~")
                && !sanitized.contains("\u{1b}[201~")
                && !sanitized.contains("\u{9b}200~")
                && !sanitized.contains("\u{9b}201~"),
            "paste marker survived sanitisation (bracketed={bracketed})"
        );
        assert!(
            sanitized.chars().all(|c| !is_unsafe_paste_char(c)),
            "unsafe paste char survived sanitisation (bracketed={bracketed})"
        );
        if text.is_empty() {
            assert!(encoded.is_empty(), "empty paste must encode to nothing");
        } else if bracketed {
            let mut expected = Vec::with_capacity(sanitized.len() + 12);
            expected.extend_from_slice(b"\x1b[200~");
            expected.extend_from_slice(sanitized.as_bytes());
            expected.extend_from_slice(b"\x1b[201~");
            assert_eq!(encoded, expected, "bracketed paste must wrap the body");
        } else {
            assert_eq!(
                encoded,
                sanitized.as_bytes(),
                "unbracketed paste must be exactly the sanitised body"
            );
        }
        if safe && bracketed {
            assert_eq!(sanitized, text.as_ref(), "safe text must survive verbatim");
        }
    }
}

/// Feed bytes into a scrollback, format it in every kind/scope combination,
/// and replay any `Vt` output into a second scrollback.
pub fn fuzz_vt_formatter(data: &[u8]) {
    let (mut sb, mut parser) = terminal();
    parser.feed(data, sb.as_sink());
    for kind in [FormatKind::Plain, FormatKind::Vt, FormatKind::Html] {
        for scope in [FormatScope::Viewport, FormatScope::All] {
            let out = format_scrollback(
                &sb,
                &FormatOptions {
                    kind,
                    scope,
                    trim_trailing_spaces: true,
                    palette: None,
                },
            );
            if kind == FormatKind::Vt {
                let (cols, rows) = sb.dimensions();
                let mut replay = Scrollback::new(cols, rows, HISTORY_ROWS);
                let mut replay_parser = VtParser::new();
                replay_parser.feed(out.as_bytes(), replay.as_sink());
            }
        }
    }
}

/// Feed bytes into a scrollback, run the plain-text sanitising formatter in
/// both scopes, and assert stripped output carries no bidi controls or
/// Unicode Tag codepoints.
pub fn fuzz_plain_sanitizer(data: &[u8]) {
    let (mut sb, mut parser) = terminal();
    parser.feed(data, sb.as_sink());
    for scope in [FormatScope::Viewport, FormatScope::All] {
        let (out, report) = format_plain_sanitized(&sb, scope, &PlainFormatOptions::default());
        let _ = report.had_stealth_content();
        let _ = report.total_stripped();
        assert!(
            !out.chars().any(|c| matches!(
                c,
                '\u{202a}'..='\u{202e}'
                    | '\u{2066}'..='\u{2069}'
                    | '\u{e0000}'..='\u{e007f}'
            )),
            "bidi/tag codepoint survived plain sanitisation (scope={scope:?})"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seeds() -> Vec<Vec<u8>> {
        let mut seeds: Vec<Vec<u8>> = vec![
            Vec::new(),
            b"hello\r\nworld".to_vec(),
            b"\x1b[1;31mred\x1b[0m plain".to_vec(),
            b"\x1b[?1049h alt screen \x1b[?1049l back".to_vec(),
            "\u{65e5}\u{672c}\u{8a9e} \u{30c6}\u{30b9}\u{30c8}"
                .as_bytes()
                .to_vec(),
            b"\xff\xfe invalid utf8 \x80\x81\xc3\x28".to_vec(),
            b"\x1b]8;;https://example.com\x07link\x1b]8;;\x07".to_vec(),
            "\u{202e}bidi\u{e0067}tag\u{2066}isolate"
                .as_bytes()
                .to_vec(),
            b"\x1b[38;5;231;49mwhite on default\x1b[0m".to_vec(),
            b"\x1b[7minverse\x1b[0m\x1b[8mhiddentext\x1b[0m".to_vec(),
            b"\x1b[200~pasted\x1b[201~".to_vec(),
            "paste \u{9b}201~ crlf\r\nline\ntab\t".as_bytes().to_vec(),
            b"\x00\x01\x07\x1b[999;999Hab\x1b[H\x1b[2J".to_vec(),
            b"no trailing newline".to_vec(),
        ];
        seeds.push(b"wrapped ".repeat(64));
        seeds.push(b"\x1b[38;2;1;2;3mtruecolor\x1b[48;5;200;4:3my".to_vec());
        seeds
    }

    #[test]
    fn feed_seeds() {
        for seed in seeds() {
            fuzz_feed(&seed);
        }
    }

    #[test]
    fn resize_seeds() {
        for seed in seeds() {
            fuzz_resize(&seed);
        }
        // A longer input exercises several resize rounds and edge sizes.
        let mut long = b"line one\r\nline two\r\n".repeat(40);
        long.extend_from_slice(b"\x1b[1;31mcolored\x1b[0m");
        fuzz_resize(&long);
    }

    #[test]
    fn encode_paste_seeds() {
        for seed in seeds() {
            fuzz_encode_paste(&seed);
        }
        assert!(encode_paste("", true).is_empty());
        assert!(encode_paste("", false).is_empty());
        assert_eq!(
            encode_paste("plain", true),
            b"\x1b[200~plain\x1b[201~".to_vec()
        );
        assert_eq!(encode_paste("a\r\nb\n", false), b"a\rb\r".to_vec());
        assert_eq!(sanitize_paste("\u{1b}[201~evil", true), "evil");
    }

    #[test]
    fn vt_formatter_seeds() {
        for seed in seeds() {
            fuzz_vt_formatter(&seed);
        }
    }

    #[test]
    fn plain_sanitizer_seeds() {
        for seed in seeds() {
            fuzz_plain_sanitizer(&seed);
        }
    }
}
