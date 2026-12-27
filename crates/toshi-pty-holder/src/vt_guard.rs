//! Strict VT query reply allowlist, resize clamping, and panic-isolated VT helpers.
//!
//! Defends the PTY input path against terminal reply-injection CVEs (`CVE-2022-45872`,
//! `CVE-2024-38396`, `CVE-2024-56803`, `CVE-2026-41253`, `CVE-2026-54057`, `CVE-2026-95832`)
//! and oversized resize DoS (`CVE-2024-37535`).

use std::ops::RangeInclusive;
use std::panic::{AssertUnwindSafe, catch_unwind};

use crate::proto::{self, ScreenResult};

/// Smallest allowed terminal column count.
pub const MIN_COLS: u16 = 1;
/// Smallest allowed terminal row count.
pub const MIN_ROWS: u16 = 1;
/// Largest allowed terminal column count (`CVE-2024-37535` allocation cap).
pub const MAX_COLS: u16 = 1024;
/// Largest allowed terminal row count (`CVE-2024-37535` allocation cap).
pub const MAX_ROWS: u16 = 512;
/// Hard byte cap on any VT query reply written back to the PTY master.
pub(crate) const MAX_VT_REPLY_BYTES: usize = 64;

/// Clamps terminal dimensions to `[MIN_COLS..=MAX_COLS]` x `[MIN_ROWS..=MAX_ROWS]`.
pub(crate) fn clamp_size(cols: u16, rows: u16) -> (u16, u16) {
    (
        cols.clamp(MIN_COLS, MAX_COLS),
        rows.clamp(MIN_ROWS, MAX_ROWS),
    )
}

/// Returns `true` iff `reply` matches the strict allowlist of bounded VT query replies that may
/// be written back to the PTY master:
/// - `DA1` (`\x1b[?...c`)
/// - `DA2` (`\x1b[>...c`)
/// - `DSR` (`\x1b[0n`, `\x1b[row;colR`, `\x1b[?row;colR`)
/// - `DECRPM` (`\x1b[mode;status$y`, `\x1b[?mode;status$y`)
/// - Kitty keyboard query (`\x1b[?flags u`)
/// - `OSC 10/11` color replies (`\x1b]10;rgb:R/G/B` / `\x1b]11;rgb:R/G/B` with BEL or ST)
///
/// Everything else (`DECRQSS`, `XTGETTCAP`, `XTVERSION`, `DA3`, `CSI ... t` title/window/resize
/// reports, `OSC 4/12/21/50/52/7501`, `DCS`, `APC`, or anything containing `\r`/`\n`) is dropped.
pub(crate) fn is_allowed_vt_reply(reply: &[u8]) -> bool {
    if reply.is_empty() || reply.len() > MAX_VT_REPLY_BYTES {
        return false;
    }
    if reply.iter().any(|&b| b == b'\r' || b == b'\n') {
        return false;
    }
    // DSR device-status OK.
    if reply == b"\x1b[0n" {
        return true;
    }
    // DA1: `\x1b[?<digits;...>c`.
    if let Some(body) = reply
        .strip_prefix(b"\x1b[?")
        .and_then(|s| s.strip_suffix(b"c"))
    {
        return is_semicolon_numbers(body, 1..=16, 1..=5);
    }
    // DA2: `\x1b[><digits;...>c`.
    if let Some(body) = reply
        .strip_prefix(b"\x1b[>")
        .and_then(|s| s.strip_suffix(b"c"))
    {
        return is_semicolon_numbers(body, 1..=8, 1..=5);
    }
    // DSR CPR / DECXCPR: `\x1b[?[row;col]R`.
    if let Some(body) = reply
        .strip_prefix(b"\x1b[")
        .and_then(|s| s.strip_suffix(b"R"))
    {
        let body = body.strip_prefix(b"?").unwrap_or(body);
        return is_semicolon_numbers(body, 2..=2, 1..=5);
    }
    // DECRPM: `\x1b[?[mode;status]$y`.
    if let Some(body) = reply
        .strip_prefix(b"\x1b[")
        .and_then(|s| s.strip_suffix(b"$y"))
    {
        let body = body.strip_prefix(b"?").unwrap_or(body);
        return is_decrpm_body(body);
    }
    // Kitty keyboard query: `\x1b[?<flags>u`.
    if let Some(body) = reply
        .strip_prefix(b"\x1b[?")
        .and_then(|s| s.strip_suffix(b"u"))
    {
        return is_ascii_digits(body, 1..=5);
    }
    // OSC 10 / 11 color replies: `\x1b]10;rgb:R/G/B(\x07|\x1b\\)`.
    if let Some(rest) = reply
        .strip_prefix(b"\x1b]10;rgb:")
        .or_else(|| reply.strip_prefix(b"\x1b]11;rgb:"))
        && let Some(rgb) = rest
            .strip_suffix(b"\x07")
            .or_else(|| rest.strip_suffix(b"\x1b\\"))
    {
        return is_osc_rgb_triple(rgb);
    }
    false
}

fn is_ascii_digits(bytes: &[u8], len_range: RangeInclusive<usize>) -> bool {
    len_range.contains(&bytes.len()) && bytes.iter().all(u8::is_ascii_digit)
}

fn is_semicolon_numbers(
    bytes: &[u8],
    count_range: RangeInclusive<usize>,
    digit_range: RangeInclusive<usize>,
) -> bool {
    if bytes.is_empty() {
        return false;
    }
    let mut count = 0usize;
    for part in bytes.split(|&b| b == b';') {
        if !is_ascii_digits(part, digit_range.clone()) {
            return false;
        }
        count += 1;
    }
    count_range.contains(&count)
}

fn is_decrpm_body(bytes: &[u8]) -> bool {
    let mut parts = bytes.split(|&b| b == b';');
    let (Some(mode), Some(status), None) = (parts.next(), parts.next(), parts.next()) else {
        return false;
    };
    is_ascii_digits(mode, 1..=6) && matches!(status, [b'0'..=b'4'])
}

fn is_osc_rgb_triple(bytes: &[u8]) -> bool {
    let mut parts = bytes.split(|&b| b == b'/');
    let (Some(r), Some(g), Some(b), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return false;
    };
    [r, g, b]
        .into_iter()
        .all(|c| (1..=4).contains(&c.len()) && c.iter().all(u8::is_ascii_hexdigit))
}

/// Runs a fallible snapshot builder under `catch_unwind`, returning an empty resync snapshot on panic.
pub(crate) fn run_snapshot_guarded(
    seq: u64,
    cols: u16,
    rows: u16,
    f: impl FnOnce() -> Vec<u8>,
) -> Vec<u8> {
    match catch_unwind(AssertUnwindSafe(f)) {
        Ok(frame) => frame,
        Err(_) => {
            eprintln!("toshi-pty-holder: snapshot_of panicked; returning empty resync snapshot");
            proto::snapshot(seq, cols, rows, true, b"")
        }
    }
}

/// Runs a fallible `ReadScreen` formatter under `catch_unwind`, returning an error reply on panic.
pub(crate) fn run_read_screen_guarded(
    req_id: u32,
    f: impl FnOnce() -> ScreenResult,
) -> ScreenResult {
    match catch_unwind(AssertUnwindSafe(f)) {
        Ok(res) => res,
        Err(_) => {
            eprintln!("toshi-pty-holder: read_screen panicked; returning error screen reply");
            ScreenResult {
                req_id,
                message: "internal error: terminal screen formatting failed".to_owned(),
                ..ScreenResult::default()
            }
        }
    }
}

/// Runs a fallible scrollback resize under `catch_unwind`; returns `false` if it panicked.
pub(crate) fn run_resize_guarded(f: impl FnOnce()) -> bool {
    catch_unwind(AssertUnwindSafe(f)).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn allowlist_accepts_expected_safe_vt_replies() {
        let allowed: &[&[u8]] = &[
            b"\x1b[?62;1;6;22c",
            b"\x1b[?1;2c",
            b"\x1b[>0;10;1c",
            b"\x1b[0n",
            b"\x1b[1;1R",
            b"\x1b[24;80R",
            b"\x1b[?24;80R",
            b"\x1b[?2027;1$y",
            b"\x1b[?2031;2$y",
            b"\x1b[20;2$y",
            b"\x1b[4;0$y",
            b"\x1b[?0u",
            b"\x1b[?31u",
            b"\x1b]10;rgb:ffff/0000/1a2b\x07",
            b"\x1b]11;rgb:0000/1111/2222\x1b\\",
            b"\x1b]10;rgb:ff/00/aa\x07",
            b"\x1b]11;rgb:A/B/C\x1b\\",
        ];
        for reply in allowed {
            assert!(
                is_allowed_vt_reply(reply),
                "expected allowed: {:?}",
                String::from_utf8_lossy(reply)
            );
        }
    }

    #[test]
    fn allowlist_drops_dangerous_or_malformed_vt_replies() {
        let denied: &[&[u8]] = &[
            // Empty / raw command injection
            b"",
            b"whoami\r",
            b"rm -rf /\n",
            // DECRQSS / XTGETTCAP / XTVERSION / DA3 (DCS replies)
            b"\x1bP1$r0m\x1b\\",
            b"\x1bP0$r\x1b\\",
            b"\x1bP1+r544e=787465726d\x1b\\",
            b"\x1bP>|term 0.1.0\x1b\\",
            b"\x1bP!|00000000\x1b\\",
            // CSI 21 t title report and CSI 4/6/8/48 t window/resize reports
            b"\x1b]lmalicious-title\x1b\\",
            b"\x1b[4;384;640t",
            b"\x1b[6;16;8t",
            b"\x1b[8;24;80t",
            b"\x1b[48;24;80;384;640t",
            // OSC 4, 12, 21, 50, 52 clipboard read, 7501
            b"\x1b]4;1;rgb:ff/00/00\x07",
            b"\x1b]12;rgb:ffff/ffff/ffff\x07",
            b"\x1b]21;rgb:ffff/ffff/ffff\x07",
            b"\x1b]50;fixed\x07",
            b"\x1b]52;c;c2VjcmV0\x07",
            b"\x1b]7501;state=working\x07",
            // APC Kitty graphics reply
            b"\x1b_Gi=1;OK\x1b\\",
            // Smuggled CR/LF or non-hex in OSC 10/11
            b"\x1b]10;rgb:ffff/ffff/ffff\r\nwhoami\x07",
            b"\x1b]10;rgb:ffff/ffff/ffff\n\x07",
            b"\x1b]10;rgb:zzzz/0000/0000\x07",
            b"\x1b]10;rgb:ffff/0000\x07",
            b"\x1b]10;rgb:ffff/0000/0000/0000\x07",
            b"\x1b]10;rgb:fffff/0000/0000\x07",
            b"\x1b]10;rgb:ffff/0000/0000",
            // Malformed DA / DSR / DECRPM / Kitty
            b"\x1b[?c",
            b"\x1b[?62;;1c",
            b"\x1b[>c",
            b"\x1b[?997;2n",
            b"\x1b[1n",
            b"\x1b[1R",
            b"\x1b[1;2;3R",
            b"\x1b[?2027;9$y",
            b"\x1b[?u",
            b"\x1b[?1;2u",
            b"\x1b[?62;1\nc",
        ];
        for reply in denied {
            assert!(
                !is_allowed_vt_reply(reply),
                "expected dropped: {:?}",
                String::from_utf8_lossy(reply)
            );
        }
        // Oversized reply over MAX_VT_REPLY_BYTES is dropped even if syntactically DA1-like.
        let mut long_da1 = b"\x1b[?1".to_vec();
        while long_da1.len() <= MAX_VT_REPLY_BYTES {
            long_da1.extend_from_slice(b";1");
        }
        long_da1.push(b'c');
        assert!(!is_allowed_vt_reply(&long_da1));
    }

    #[test]
    fn clamp_size_bounds_oversized_and_zero_dimensions() {
        assert_eq!(clamp_size(0, 0), (MIN_COLS, MIN_ROWS));
        assert_eq!(clamp_size(80, 24), (80, 24));
        assert_eq!(clamp_size(u16::MAX, u16::MAX), (MAX_COLS, MAX_ROWS));
        assert_eq!(clamp_size(MAX_COLS + 1, 10), (MAX_COLS, 10));
        assert_eq!(clamp_size(10, MAX_ROWS + 1), (10, MAX_ROWS));
    }

    #[test]
    fn panic_guards_recover_cleanly_without_unwinding() {
        let snap = run_snapshot_guarded(7, 80, 24, || panic!("simulated snapshot panic"));
        assert_eq!(snap[4], proto::T_SNAPSHOT);
        // resync byte is set at header(5) + seq(8) + cols(2) + rows(2) = index 17.
        assert_eq!(snap[17], 1);

        let screen = run_read_screen_guarded(42, || panic!("simulated read_screen panic"));
        assert_eq!(screen.req_id, 42);
        assert!(
            screen.message.contains("formatting failed"),
            "{}",
            screen.message
        );

        assert!(!run_resize_guarded(|| panic!("simulated resize panic")));
        assert!(run_resize_guarded(|| {}));
    }
}
