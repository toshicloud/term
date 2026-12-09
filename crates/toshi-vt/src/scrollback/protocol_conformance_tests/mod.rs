//! Conformance tests for dynamic tab stops, DECRQSS, XTGETTCAP, the extra
//! DEC/ANSI modes and XTSAVE/XTRESTORE. Everything is driven through the real
//! parser so escape-sequence routing is covered, not just the helpers.

use super::*;
use crate::{MouseTracking, VtParser};

fn feed(sb: &mut Scrollback, bytes: &[u8]) {
    VtParser::new().feed(bytes, sb);
}

fn replies(sb: &mut Scrollback) -> Vec<String> {
    sb.take_replies()
        .into_iter()
        .map(|r| String::from_utf8(r).expect("utf8 reply"))
        .collect()
}

/// DECRQM answer for a DEC private mode: 0 unsupported, 1 set, 2 reset.
fn dec_mode(sb: &mut Scrollback, mode: i32) -> u8 {
    sb.take_replies();
    feed(sb, format!("\x1b[?{mode}$p").as_bytes());
    let r = replies(sb);
    let prefix = format!("\x1b[?{mode};");
    let body = r[0].strip_prefix(&prefix).expect("DECRQM prefix");
    body.strip_suffix("$y")
        .expect("DECRQM suffix")
        .parse()
        .unwrap()
}

fn ansi_mode(sb: &mut Scrollback, mode: i32) -> u8 {
    sb.take_replies();
    feed(sb, format!("\x1b[{mode}$p").as_bytes());
    let r = replies(sb);
    let prefix = format!("\x1b[{mode};");
    let body = r[0].strip_prefix(&prefix).expect("DECRQM prefix");
    body.strip_suffix("$y")
        .expect("DECRQM suffix")
        .parse()
        .unwrap()
}

fn query(sb: &mut Scrollback, request: &[u8]) -> String {
    sb.take_replies();
    feed(sb, request);
    let mut r = replies(sb);
    assert_eq!(r.len(), 1, "exactly one reply for {request:?}: {r:?}");
    r.remove(0)
}

fn hex(s: &str) -> String {
    s.bytes().map(|b| format!("{b:02X}")).collect()
}

// ---- tab stops -----------------------------------------------------------

#[test]
fn ht_uses_default_stops_and_clamps_to_last_column() {
    let mut sb = Scrollback::new(20, 3, 10);
    feed(&mut sb, b"\t");
    assert_eq!(sb.cursor().col, 8);
    feed(&mut sb, b"\t");
    assert_eq!(sb.cursor().col, 16);
    feed(&mut sb, b"\t");
    assert_eq!(sb.cursor().col, 19);
    feed(&mut sb, b"\t");
    assert_eq!(sb.cursor().col, 19);
}

#[test]
fn hts_sets_and_tbc_clears_stops() {
    let mut sb = Scrollback::new(30, 3, 10);
    feed(&mut sb, b"\x1b[1;4H\x1bH\r\t");
    assert_eq!(sb.cursor().col, 3, "HTS at col 3 adds a stop");
    assert!(sb.tabstops().is_set(3));

    feed(&mut sb, b"\x1b[g");
    assert!(!sb.tabstops().is_set(3), "CSI g clears the cursor column");
    feed(&mut sb, b"\r\t");
    assert_eq!(sb.cursor().col, 8, "cleared stop is skipped");

    feed(&mut sb, b"\x1b[0g");
    assert!(
        !sb.tabstops().is_set(8),
        "CSI 0 g clears the stop at the cursor"
    );

    feed(&mut sb, b"\x1b[3g\r\t");
    assert_eq!(sb.cursor().col, 29, "CSI 3 g clears every stop");

    // Unsupported TBC params are ignored.
    let before = sb.tabstops().clone();
    feed(&mut sb, b"\x1b[1;1H\x1b[2g\x1b[5g\x1b[0;3g");
    assert_eq!(*sb.tabstops(), before);
}

#[test]
fn cht_and_cbt_move_over_multiple_stops() {
    let mut sb = Scrollback::new(40, 3, 10);
    feed(&mut sb, b"\x1b[I");
    assert_eq!(sb.cursor().col, 8, "CHT defaults to one stop");
    feed(&mut sb, b"\x1b[2I");
    assert_eq!(sb.cursor().col, 24);
    feed(&mut sb, b"\x1b[0I");
    assert_eq!(sb.cursor().col, 32, "CHT 0 behaves like 1");
    feed(&mut sb, b"\x1b[99I");
    assert_eq!(sb.cursor().col, 39);
    feed(&mut sb, b"\x1b[Z");
    assert_eq!(sb.cursor().col, 32);
    feed(&mut sb, b"\x1b[2Z");
    assert_eq!(sb.cursor().col, 16);
    feed(&mut sb, b"\x1b[0Z");
    assert_eq!(sb.cursor().col, 8);
    feed(&mut sb, b"\x1b[99Z");
    assert_eq!(sb.cursor().col, 0);
}

#[test]
fn cht_and_cbt_clear_pending_wrap() {
    let mut sb = Scrollback::new(10, 3, 10);
    feed(&mut sb, b"0123456789");
    assert_eq!(sb.cursor().col, 9);
    feed(&mut sb, b"\x1b[Zx");
    assert!(sb.line_text(0).starts_with("01234567"));
    assert_eq!(sb.cursor().row, 0, "CBT cancelled the pending wrap");
}

#[test]
fn ht_is_bounded_by_the_right_margin() {
    let mut sb = Scrollback::new(40, 3, 10);
    feed(&mut sb, b"\x1b[?69h\x1b[1;12s\x1b[1;1H");
    feed(&mut sb, b"\t");
    assert_eq!(sb.cursor().col, 8);
    feed(&mut sb, b"\t");
    assert_eq!(sb.cursor().col, 11, "right margin stops HT");
    // Outside the margins HT runs to the next stop as usual.
    feed(&mut sb, b"\x1b[1;14H\t");
    assert_eq!(sb.cursor().col, 16);
}

#[test]
fn tabstops_follow_resize_and_ris() {
    let mut sb = Scrollback::new(20, 3, 10);
    feed(&mut sb, b"\x1b[1;4H\x1bH\x1b[3g\x1b[1;4H\x1bH");
    assert!(sb.tabstops().is_set(3));
    assert!(!sb.tabstops().is_set(8));

    sb.resize(40, 3);
    assert_eq!(sb.tabstops().cols(), 40);
    assert!(sb.tabstops().is_set(3), "custom stop survives growth");
    assert!(!sb.tabstops().is_set(8), "cleared stop stays cleared");
    assert!(sb.tabstops().is_set(24), "new columns get default stops");

    sb.resize(10, 3);
    assert_eq!(sb.tabstops().cols(), 10);
    assert!(sb.tabstops().is_set(3));

    feed(&mut sb, b"\x1bc");
    assert_eq!(
        *sb.tabstops(),
        Tabstops::new(10),
        "RIS restores default stops"
    );
}

// ---- DECRQSS ---------------------------------------------------------------

#[test]
fn decrqss_sgr_reflects_the_pen() {
    let mut sb = Scrollback::new(20, 5, 10);
    assert_eq!(query(&mut sb, b"\x1bP$qm\x1b\\"), "\x1bP1$r0m\x1b\\");

    feed(
        &mut sb,
        b"\x1b[1;3;4:3;7;9;53m\x1b[38;2;1;2;3;48;5;200m\x1b[58;2;9;8;7m",
    );
    assert_eq!(
        query(&mut sb, b"\x1bP$qm\x1b\\"),
        "\x1bP1$r0;1;3;4:3;7;9;53;38:2::1:2:3;48:5:200;58:2::9:8:7m\x1b\\"
    );

    feed(&mut sb, b"\x1b[0;2;4;5;8;31;102m");
    assert_eq!(
        query(&mut sb, b"\x1bP$qm\x1b\\"),
        "\x1bP1$r0;2;4;5;8;31;102m\x1b\\"
    );
    feed(&mut sb, b"\x1b[91;44m");
    assert_eq!(
        query(&mut sb, b"\x1bP$qm\x1b\\"),
        "\x1bP1$r0;2;4;5;8;91;44m\x1b\\"
    );
    feed(&mut sb, b"\x1b[m");
    assert_eq!(query(&mut sb, b"\x1bP$qm\x1b\\"), "\x1bP1$r0m\x1b\\");
}

#[test]
fn decrqss_margins() {
    let mut sb = Scrollback::new(40, 24, 10);
    assert_eq!(query(&mut sb, b"\x1bP$qr\x1b\\"), "\x1bP1$r1;24r\x1b\\");
    feed(&mut sb, b"\x1b[3;10r");
    assert_eq!(query(&mut sb, b"\x1bP$qr\x1b\\"), "\x1bP1$r3;10r\x1b\\");

    assert_eq!(query(&mut sb, b"\x1bP$qs\x1b\\"), "\x1bP1$r1;40s\x1b\\");
    feed(&mut sb, b"\x1b[?69h\x1b[5;20s");
    assert_eq!(query(&mut sb, b"\x1bP$qs\x1b\\"), "\x1bP1$r5;20s\x1b\\");
}

#[test]
fn decrqss_cursor_style_maps_shape_and_blink() {
    let mut sb = Scrollback::new(20, 5, 10);
    for (set, want) in [(1, 1), (2, 2), (3, 3), (4, 4), (5, 5), (6, 6)] {
        feed(&mut sb, format!("\x1b[{set} q").as_bytes());
        assert_eq!(
            query(&mut sb, b"\x1bP$q q\x1b\\"),
            format!("\x1bP1$r{want} q\x1b\\")
        );
    }
}

#[test]
fn decrqss_unknown_request_is_invalid() {
    let mut sb = Scrollback::new(20, 5, 10);
    for req in [
        &b"\x1bP$qz\x1b\\"[..],
        b"\x1bP$q\"p\x1b\\",
        b"\x1bP$qmm\x1b\\",
    ] {
        assert_eq!(query(&mut sb, req), "\x1bP0$r\x1b\\", "{req:?}");
    }
}

// ---- XTGETTCAP -------------------------------------------------------------

#[test]
fn xtgettcap_reports_supported_capabilities() {
    let mut sb = Scrollback::new(20, 5, 10);
    let cases: &[(&str, Option<&str>)] = &[
        ("TN", Some("xterm-trex")),
        ("colors", Some("256")),
        ("Smulx", Some("\x1b[4:%p1%dm")),
        (
            "Setulc",
            Some("\x1b[58:2::%p1%{65536}%/%d:%p1%{256}%/%{255}%&%d:%p1%{255}%&%d%;m"),
        ),
        ("Sync", Some("\x1b[?2026$p")),
        ("Ms", Some("\x1b]52;%p1%s;%p2%s\x07")),
        ("RGB", None),
        ("Su", None),
        ("kitty", None),
    ];
    for (name, value) in cases {
        let req = format!("\x1bP+q{}\x1b\\", hex(name));
        let want = match value {
            Some(v) => format!("\x1bP1+r{}={}\x1b\\", hex(name), hex(v)),
            None => format!("\x1bP1+r{}\x1b\\", hex(name)),
        };
        assert_eq!(query(&mut sb, req.as_bytes()), want, "{name}");
    }
    assert_eq!(
        query(&mut sb, b"\x1bP+q524742\x1b\\"),
        "\x1bP1+r524742\x1b\\"
    );
}

#[test]
fn xtgettcap_accepts_lowercase_hex_and_multiple_names() {
    let mut sb = Scrollback::new(20, 5, 10);
    feed(&mut sb, b"\x1bP+q544e;524742;5A5a\x1b\\");
    assert_eq!(
        replies(&mut sb),
        [
            format!("\x1bP1+r544e={}\x1b\\", hex("xterm-trex")),
            "\x1bP1+r524742\x1b\\".to_owned(),
            "\x1bP0+r5A5a\x1b\\".to_owned(),
        ]
    );
    // Lowercase digits decode the same as uppercase.
    let lower = hex("colors").to_lowercase();
    assert_eq!(
        query(&mut sb, format!("\x1bP+q{lower}\x1b\\").as_bytes()),
        format!("\x1bP1+r{lower}={}\x1b\\", hex("256"))
    );
}

#[test]
fn xtgettcap_declines_unknown_and_malformed_names() {
    let mut sb = Scrollback::new(20, 5, 10);
    assert_eq!(
        query(&mut sb, format!("\x1bP+q{}\x1b\\", hex("nope")).as_bytes()),
        format!("\x1bP0+r{}\x1b\\", hex("nope"))
    );
    // Non-hex and odd-length tokens are dropped rather than echoed into replies.
    feed(&mut sb, b"\x1bP+qzz\x1b\\\x1bP+q544\x1b\\");
    assert!(replies(&mut sb).is_empty());
    // Empty payload and empty segments produce nothing.
    feed(&mut sb, b"\x1bP+q\x1b\\\x1bP+q;;\x1b\\");
    assert!(replies(&mut sb).is_empty());
}

#[test]
fn unknown_dcs_is_ignored() {
    let mut sb = Scrollback::new(20, 5, 10);
    feed(&mut sb, b"\x1bP1$r0m\x1b\\\x1bPqabc\x1b\\");
    assert!(replies(&mut sb).is_empty());
}

// ---- modes ------------------------------------------------------------------

#[test]
fn lnm_makes_line_feed_return_the_carriage() {
    let mut sb = Scrollback::new(10, 5, 10);
    assert!(!sb.linefeed_mode());
    feed(&mut sb, b"ab\n");
    assert_eq!((sb.cursor().row, sb.cursor().col), (1, 2));

    feed(&mut sb, b"\x1b[20h");
    assert!(sb.linefeed_mode());
    assert_eq!(ansi_mode(&mut sb, 20), 1);
    for lf in [b"cd\n", b"cd\x0b", b"cd\x0c"] {
        feed(&mut sb, b"\r");
        feed(&mut sb, lf);
        assert_eq!(sb.cursor().col, 0, "{lf:?}");
    }
    // NEL/IND semantics are unchanged.
    feed(&mut sb, b"xy\x1bD");
    assert_eq!(sb.cursor().col, 2);

    feed(&mut sb, b"\x1b[20l");
    assert!(!sb.linefeed_mode());
    assert_eq!(ansi_mode(&mut sb, 20), 2);
    feed(&mut sb, b"z\n");
    assert_ne!(sb.cursor().col, 0);
}

#[test]
fn decscnm_tracks_reverse_video() {
    let mut sb = Scrollback::new(10, 3, 10);
    assert!(!sb.reverse_video());
    assert_eq!(dec_mode(&mut sb, 5), 2);
    feed(&mut sb, b"\x1b[?5h");
    assert!(sb.reverse_video());
    assert_eq!(dec_mode(&mut sb, 5), 1);
    feed(&mut sb, b"\x1b[?5l");
    assert!(!sb.reverse_video());
}

#[test]
fn reverse_wraparound_backs_onto_soft_wrapped_rows_only() {
    for mode in [45, 1045] {
        let mut sb = Scrollback::new(5, 4, 10);
        feed(&mut sb, b"abcdefg\r\x08");
        assert_eq!((sb.cursor().row, sb.cursor().col), (1, 0), "off by default");

        feed(&mut sb, format!("\x1b[?{mode}h").as_bytes());
        assert!(sb.reverse_wraparound());
        assert_eq!(dec_mode(&mut sb, 45), 1);
        assert_eq!(dec_mode(&mut sb, 1045), 1);
        feed(&mut sb, b"\x08");
        assert_eq!((sb.cursor().row, sb.cursor().col), (0, 4), "mode {mode}");

        // Row 0 is the top: nothing to wrap onto.
        feed(&mut sb, b"\r\x08");
        assert_eq!((sb.cursor().row, sb.cursor().col), (0, 0));

        // A hard newline is not a wrapped row.
        feed(&mut sb, b"\x1b[3;1H");
        feed(&mut sb, b"\x08");
        assert_eq!((sb.cursor().row, sb.cursor().col), (2, 0));

        feed(&mut sb, format!("\x1b[?{mode}l").as_bytes());
        assert!(!sb.reverse_wraparound());
    }
}

#[test]
fn alternate_scroll_sgr_pixels_and_in_band_resize_flags() {
    let mut sb = Scrollback::new(10, 3, 10);
    assert!(!sb.alternate_scroll() && !sb.mouse_sgr_pixels() && !sb.in_band_resize());
    for mode in [1007, 1016, 2048] {
        assert_eq!(dec_mode(&mut sb, mode), 2, "{mode}");
    }
    feed(&mut sb, b"\x1b[?1007;1016;2048h");
    assert!(sb.alternate_scroll() && sb.mouse_sgr_pixels() && sb.in_band_resize());
    for mode in [1007, 1016, 2048] {
        assert_eq!(dec_mode(&mut sb, mode), 1, "{mode}");
    }
    feed(&mut sb, b"\x1b[?1016l");
    assert!(sb.alternate_scroll() && !sb.mouse_sgr_pixels() && sb.in_band_resize());
    // 1016 is independent of 1006.
    assert!(!sb.input_modes().mouse_sgr);
    feed(&mut sb, b"\x1b[?1007l\x1b[?2048l");
    assert!(!sb.alternate_scroll() && !sb.in_band_resize());
}

#[test]
fn mode_1048_saves_and_restores_the_cursor() {
    let mut sb = Scrollback::new(20, 10, 10);
    assert_eq!(dec_mode(&mut sb, 1048), 2);
    feed(&mut sb, b"\x1b[4;6H\x1b[?1048h");
    assert_eq!(dec_mode(&mut sb, 1048), 1);
    feed(&mut sb, b"\x1b[1;1H");
    feed(&mut sb, b"\x1b[?1048l");
    assert_eq!((sb.cursor().row, sb.cursor().col), (3, 5));
    assert_eq!(dec_mode(&mut sb, 1048), 2);
    // Shares storage with DECSC/DECRC.
    feed(&mut sb, b"\x1b[2;2H\x1b[?1048h\x1b[9;9H\x1b8");
    assert_eq!((sb.cursor().row, sb.cursor().col), (1, 1));
}

#[test]
fn decrqm_reports_new_modes_and_still_rejects_unknown() {
    let mut sb = Scrollback::new(10, 3, 10);
    for mode in [5, 45, 1045, 1007, 1016, 1048, 2048] {
        assert_eq!(dec_mode(&mut sb, mode), 2, "{mode} reset");
        feed(&mut sb, format!("\x1b[?{mode}h").as_bytes());
        assert_eq!(dec_mode(&mut sb, mode), 1, "{mode} set");
        if mode != 1048 {
            feed(&mut sb, format!("\x1b[?{mode}l").as_bytes());
            assert_eq!(dec_mode(&mut sb, mode), 2, "{mode} reset again");
        }
    }
    assert_eq!(ansi_mode(&mut sb, 20), 2);
    assert_eq!(dec_mode(&mut sb, 9999), 0);
    assert_eq!(ansi_mode(&mut sb, 21), 0);
}

#[test]
fn ris_resets_the_new_modes() {
    let mut sb = Scrollback::new(10, 3, 10);
    feed(
        &mut sb,
        b"\x1b[20h\x1b[?5;45;1007;1016;2048h\x1b[?1048h\x1b[?7s",
    );
    feed(&mut sb, b"\x1bc");
    assert!(!sb.linefeed_mode());
    assert!(!sb.reverse_video() && !sb.reverse_wraparound());
    assert!(!sb.alternate_scroll() && !sb.mouse_sgr_pixels() && !sb.in_band_resize());
    assert_eq!(dec_mode(&mut sb, 1048), 2);
    // Saved XTSAVE state does not survive a reset either.
    feed(&mut sb, b"\x1b[?7l\x1b[?7r");
    assert_eq!(dec_mode(&mut sb, 7), 2);
}

// ---- XTSAVE / XTRESTORE ----------------------------------------------------

#[test]
fn xtsave_xtrestore_round_trip_listed_modes() {
    let mut sb = Scrollback::new(20, 5, 10);
    assert_eq!(dec_mode(&mut sb, 7), 1);
    feed(&mut sb, b"\x1b[?7;2004s");
    feed(&mut sb, b"\x1b[?7l\x1b[?2004h\x1b[?1007h");
    assert_eq!(dec_mode(&mut sb, 7), 2);
    assert!(sb.bracketed_paste());

    feed(&mut sb, b"\x1b[?7;2004;1007r");
    assert_eq!(dec_mode(&mut sb, 7), 1, "restored to saved set");
    assert!(!sb.bracketed_paste(), "restored to saved reset");
    assert!(sb.alternate_scroll(), "never saved: left untouched");
}

#[test]
fn xtsave_xtrestore_without_params_cover_all_tracked_modes() {
    let mut sb = Scrollback::new(20, 5, 10);
    feed(&mut sb, b"\x1b[?1004h\x1b[?5h");
    feed(&mut sb, b"\x1b[?s");
    feed(
        &mut sb,
        b"\x1b[?1004l\x1b[?5l\x1b[?2004h\x1b[?25l\x1b[?7l\x1b[?2048h",
    );
    feed(&mut sb, b"\x1b[?r");
    assert!(sb.input_modes().focus_reporting);
    assert!(sb.reverse_video());
    assert!(!sb.bracketed_paste());
    assert_eq!(dec_mode(&mut sb, 25), 1);
    assert_eq!(dec_mode(&mut sb, 7), 1);
    assert!(!sb.in_band_resize());
}

#[test]
fn xtrestore_of_unsaved_mode_is_a_no_op() {
    let mut sb = Scrollback::new(20, 5, 10);
    feed(&mut sb, b"\x1b[?2004h\x1b[?2004r");
    assert!(sb.bracketed_paste());
}

#[test]
fn xtrestore_does_not_clobber_other_mouse_tracking_levels() {
    let mut sb = Scrollback::new(20, 5, 10);
    feed(&mut sb, b"\x1b[?1000s\x1b[?1002h\x1b[?1000r");
    assert_eq!(sb.input_modes().mouse_tracking, MouseTracking::ButtonMotion);
    feed(&mut sb, b"\x1b[?1000h\x1b[?1000s\x1b[?1000l\x1b[?1000r");
    assert_eq!(sb.input_modes().mouse_tracking, MouseTracking::PressRelease);
}

#[test]
fn private_s_and_r_do_not_touch_cursor_or_margins() {
    let mut sb = Scrollback::new(20, 10, 10);
    // Non-private CSI r / CSI s keep their meaning.
    feed(&mut sb, b"\x1b[3;8r");
    assert_eq!(query(&mut sb, b"\x1bP$qr\x1b\\"), "\x1bP1$r3;8r\x1b\\");
    feed(&mut sb, b"\x1b[5;5H\x1b[s\x1b[1;1H\x1b8");
    assert_eq!(
        (sb.cursor().row, sb.cursor().col),
        (4, 4),
        "SCOSC saves the cursor"
    );

    // Private variants neither reset DECSTBM (+ home) nor save the cursor.
    feed(&mut sb, b"\x1b[7;7H\x1b[?s\x1b[?r");
    assert_eq!(query(&mut sb, b"\x1bP$qr\x1b\\"), "\x1bP1$r3;8r\x1b\\");
    assert_eq!((sb.cursor().row, sb.cursor().col), (6, 6));
    feed(&mut sb, b"\x1b[1;1H\x1b8");
    assert_eq!(
        (sb.cursor().row, sb.cursor().col),
        (4, 4),
        "saved cursor untouched by CSI ? s"
    );
}

// ---------------------------------------------------------------------------
// Stage 3 wiring: per-row dirty tracking, full-scope formatter, graphics policy
// ---------------------------------------------------------------------------

mod dirty;

// ---------------------------------------------------------------------------
// Stage 0B: SCORC, CUU/CUD margins, DA3, DECXCPR, OSC 7501 wire order
// ---------------------------------------------------------------------------

#[test]
fn bare_csi_u_restores_cursor_and_kitty_arms_still_work() {
    let mut sb = Scrollback::new(20, 10, 0);
    feed(&mut sb, b"\x1b[4;6H\x1b7\x1b[9;2H\x1b[u");
    assert_eq!((sb.cursor().row, sb.cursor().col), (3, 5), "SCORC");
    feed(&mut sb, b"\x1b[>5u\x1b[?u");
    assert_eq!(replies(&mut sb), vec!["\x1b[?5u".to_string()]);
    feed(&mut sb, b"\x1b[<u\x1b[?u");
    assert_eq!(replies(&mut sb), vec!["\x1b[?0u".to_string()]);
    feed(&mut sb, b"\x1b[=3;1u\x1b[?u");
    assert_eq!(replies(&mut sb), vec!["\x1b[?3u".to_string()]);
}

#[test]
fn cuu_cud_respect_decstbm_without_decom() {
    let mut sb = Scrollback::new(10, 10, 0);
    // Margins rows 3..=7 (0-based 2..=6); DECOM stays off.
    feed(&mut sb, b"\x1b[3;7r");
    feed(&mut sb, b"\x1b[5;4H\x1b[20A");
    assert_eq!(
        (sb.cursor().row, sb.cursor().col),
        (2, 3),
        "CUU stops at top margin"
    );
    feed(&mut sb, b"\x1b[20B");
    assert_eq!(
        (sb.cursor().row, sb.cursor().col),
        (6, 3),
        "CUD stops at bottom margin"
    );
    // Outside the region: bounded by the screen only.
    feed(&mut sb, b"\x1b[2;1H\x1b[20A");
    assert_eq!(sb.cursor().row, 0);
    feed(&mut sb, b"\x1b[2;1H\x1b[20B");
    assert_eq!(sb.cursor().row, 9, "CUD from above the region");
    feed(&mut sb, b"\x1b[9;1H\x1b[20B");
    assert_eq!(sb.cursor().row, 9);
    feed(&mut sb, b"\x1b[9;1H\x1b[20A");
    assert_eq!(sb.cursor().row, 0, "CUU from below the region");
    // DECOM on still clamps to the region.
    feed(&mut sb, b"\x1b[?6h\x1b[20A");
    assert_eq!(sb.cursor().row, 2);
    feed(&mut sb, b"\x1b[20B");
    assert_eq!(sb.cursor().row, 6);
}

#[test]
fn da3_reports_unit_id() {
    let mut sb = Scrollback::new(10, 3, 0);
    feed(&mut sb, b"\x1b[=c\x1b[>c\x1b[c");
    assert_eq!(
        replies(&mut sb),
        vec![
            "\x1bP!|00000000\x1b\\".to_string(),
            "\x1b[>0;10;1c".to_string(),
            "\x1b[?62;1;6;22c".to_string(),
        ]
    );
}

#[test]
fn decxcpr_includes_private_marker() {
    let mut sb = Scrollback::new(20, 10, 0);
    feed(&mut sb, b"\x1b[3;5H\x1b[?6n\x1b[6n");
    assert_eq!(
        replies(&mut sb),
        vec!["\x1b[?3;5R".to_string(), "\x1b[3;5R".to_string()]
    );
}

#[test]
fn osc_7501_query_replies_in_wire_order_with_matching_terminator() {
    let mut sb = Scrollback::new(20, 3, 0);
    feed(&mut sb, b"\x1b[5n\x1b]7501;?\x07\x1b[6n");
    assert_eq!(
        replies(&mut sb),
        vec![
            "\x1b[0n".to_string(),
            "\x1b]7501;none\x07".to_string(),
            "\x1b[1;1R".to_string(),
        ]
    );
    feed(
        &mut sb,
        b"\x1b]7501;working;compiling\x1b\\\x1b]7501;?\x1b\\",
    );
    assert_eq!(
        replies(&mut sb),
        vec!["\x1b]7501;state=working;msg=compiling\x1b\\".to_string()]
    );
    let events = sb.take_agent_status_events();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].previous, None);
    assert_eq!(
        events[0].current.as_ref().map(|s| s.state),
        Some(crate::AgentState::Working)
    );
}
