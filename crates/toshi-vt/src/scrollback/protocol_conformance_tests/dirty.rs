use super::*;

use crate::{
    DirtyRows, FormatKind, FormatOptions, FormatScope, FrameSnapshot, GraphicsPolicy,
    format_scrollback,
};

fn settled(cols: u16, rows: u16) -> Scrollback {
    let mut sb = Scrollback::new(cols, rows, 100);
    sb.take_dirty_state();
    sb
}

#[test]
fn single_row_write_reports_only_that_row() {
    let mut sb = settled(10, 4);
    assert!(!sb.dirty());
    let before = sb.dirty_generation();
    feed(&mut sb, b"\x1b[3;1Hab");
    assert!(sb.dirty());
    let state = sb.take_dirty_state();
    assert_eq!(state.rows, DirtyRows::Rows(vec![2]));
    assert_eq!(state.generation, before + 1);
    assert_eq!(sb.dirty_generation(), before + 1);
    assert!(!sb.dirty());

    // Nothing changed: clean, and the generation holds.
    let again = sb.take_dirty_state();
    assert_eq!(again.rows, DirtyRows::Clean);
    assert_eq!(again.generation, before + 1);
}

#[test]
fn row_scoped_edits_collect_ascending_rows() {
    let mut sb = settled(10, 5);
    feed(&mut sb, b"\x1b[4;1Hx\x1b[1;1Hy");
    assert_eq!(sb.take_dirty_state().rows, DirtyRows::Rows(vec![0, 3]));

    for (seq, row) in [
        (&b"\x1b[2;1H\x1b[2K"[..], 1),
        (b"\x1b[3;2H\x1b[2X", 2),
        (b"\x1b[4;2H\x1b[2P", 3),
        (b"\x1b[5;2H\x1b[2@", 4),
    ] {
        // Cursor addressing alone does not change content; take it away first.
        feed(
            &mut sb,
            &seq[..seq.iter().position(|b| *b == b'H').unwrap() + 1],
        );
        sb.take_dirty_state();
        feed(
            &mut sb,
            &seq[seq.iter().position(|b| *b == b'H').unwrap() + 1..],
        );
        assert_eq!(
            sb.take_dirty_state().rows,
            DirtyRows::Rows(vec![row]),
            "{:?}",
            String::from_utf8_lossy(seq)
        );
    }
}

#[test]
fn wrapping_text_marks_each_touched_row() {
    let mut sb = settled(4, 4);
    feed(&mut sb, b"abcdefghij");
    assert_eq!(sb.take_dirty_state().rows, DirtyRows::Rows(vec![0, 1, 2]));
}

#[test]
fn structural_changes_report_full_repaint() {
    let mut sb = settled(10, 3);
    feed(&mut sb, b"a\r\nb\r\nc\r\nd");
    assert_eq!(sb.take_dirty_state().rows, DirtyRows::Full, "scroll");

    sb.resize(8, 5);
    assert_eq!(sb.take_dirty_state().rows, DirtyRows::Full, "resize");

    feed(&mut sb, b"\x1b[2J");
    assert_eq!(sb.take_dirty_state().rows, DirtyRows::Full, "erase display");

    feed(&mut sb, b"\x1b[?1049h");
    assert_eq!(sb.take_dirty_state().rows, DirtyRows::Full, "screen switch");
    feed(&mut sb, b"\x1b[?1049l");
    assert_eq!(sb.take_dirty_state().rows, DirtyRows::Full, "switch back");

    feed(&mut sb, b"1\r\n2\r\n3\r\n4\r\n5\r\n6\r\n7");
    sb.take_dirty_state();
    sb.scroll_view(2);
    assert_eq!(sb.take_dirty_state().rows, DirtyRows::Full, "scroll view");
    sb.scroll_to_cursor();
    assert_eq!(sb.take_dirty_state().rows, DirtyRows::Full, "to cursor");
    sb.clear_scrollback();
    assert_eq!(sb.take_dirty_state().rows, DirtyRows::Full, "clear history");
}

#[test]
fn writes_while_scrolled_back_repaint_everything() {
    let mut sb = settled(10, 2);
    feed(&mut sb, b"1\r\n2\r\n3\r\n4");
    sb.scroll_view(1);
    sb.take_dirty_state();
    feed(&mut sb, b"\x1b[1;1Hz");
    assert_eq!(sb.take_dirty_state().rows, DirtyRows::Full);
}

fn replay_viewport(vt: &str, cols: u16, rows: u16) -> FrameSnapshot {
    let mut sb = Scrollback::new(cols, rows, 10);
    feed(&mut sb, vt.as_bytes());
    let mut frame = FrameSnapshot::empty(cols, rows);
    sb.snapshot_viewport(&mut frame);
    frame
}

#[test]
fn all_scope_keeps_styling_and_links_of_history_rows() {
    let mut sb = Scrollback::new(10, 2, 100);
    feed(
        &mut sb,
        b"\x1b[1;31mred\x1b[0m\r\n\x1b]8;;http://a.test\x1b\\link\x1b]8;;\x1b\\\r\nl3\r\n\x1b[4;32mscreen\x1b[0m",
    );
    assert_eq!(sb.history_text().lines().count(), 4);
    let opts = |kind| FormatOptions {
        kind,
        scope: FormatScope::All,
        trim_trailing_spaces: true,
        palette: None,
    };

    // The two oldest rows have scrolled off the screen.
    let vt = format_scrollback(&sb, &opts(FormatKind::Vt));
    assert!(vt.contains("\x1b]8;;http://a.test\x1b\\link"), "{vt:?}");
    let mut original = FrameSnapshot::empty(10, 2);
    sb.scroll_view(2);
    sb.snapshot_viewport(&mut original);
    sb.scroll_to_cursor();
    let replay = replay_viewport(&vt, 10, 4);
    for col in 0..3 {
        let (a, b) = (original.cells[col], replay.cells[col]);
        assert_eq!(a.ch, b.ch);
        assert_eq!((a.fg, a.bg, a.attrs), (b.fg, b.bg, b.attrs), "col {col}");
    }
    assert!(replay.cells[0].attrs.contains(Attr::BOLD));
    assert_eq!(replay.hyperlinks.len(), 1);
    assert_eq!(replay.hyperlinks[0].uri, "http://a.test");
    assert_eq!(replay.hyperlinks[0].row, 1);
    // A style on a screen row survives too.
    let screen = replay.cells[3 * 10];
    assert_eq!(screen.ch, u32::from('s'));
    assert!(screen.attrs.contains(Attr::UNDERLINE));

    let html = format_scrollback(&sb, &opts(FormatKind::Html));
    assert!(html.contains("<a href=\"http://a.test\""), "{html}");
    assert!(html.contains("link</a>"), "{html}");
    assert!(html.contains("<span style="), "{html}");
    assert!(html.contains("red"), "{html}");
    assert!(html.contains("screen"), "{html}");
}

#[test]
fn graphics_policy_round_trips_and_limits_transmissions() {
    let mut sb = Scrollback::new(10, 4, 10);
    assert_eq!(sb.graphics_policy(), &GraphicsPolicy::default());
    sb.set_graphics_policy(GraphicsPolicy {
        max_bytes: 12,
        ..GraphicsPolicy::default()
    });
    assert_eq!(sb.graphics_policy().max_bytes, 12);

    feed(&mut sb, b"\x1b_Ga=t,f=32,s=2,v=1,i=1;/wAA/wD/AP8=\x1b\\");
    assert!(replies(&mut sb)[0].contains("OK"));
    // The second 8-byte image exceeds the 12-byte budget.
    feed(&mut sb, b"\x1b_Ga=t,f=32,s=2,v=1,i=2;/wAA/wD/AP8=\x1b\\");
    assert!(replies(&mut sb)[0].contains("ENOSPC"));
}

#[test]
fn advance_animations_marks_full_dirty_only_when_a_frame_changes() {
    let mut sb = Scrollback::new(10, 4, 10);
    feed(&mut sb, b"\x1b_Ga=t,f=32,s=2,v=1,i=401;/wAA/wD/AP8=\x1b\\");
    feed(&mut sb, b"\x1b_Ga=p,i=401,p=1\x1b\\");
    feed(
        &mut sb,
        b"\x1b_Ga=f,i=401,f=32,s=1,v=1,x=1,c=1,z=100;AAD//w==\x1b\\",
    );
    feed(&mut sb, b"\x1b_Ga=a,i=401,r=1,z=10\x1b\\");
    feed(&mut sb, b"\x1b_Ga=a,i=401,s=3,v=1\x1b\\");
    replies(&mut sb);
    sb.take_dirty_state();

    assert!(!sb.advance_animations(5), "root frame still shown");
    assert!(!sb.dirty());
    assert!(sb.advance_animations(5), "second frame is due");
    assert!(sb.dirty());
    assert_eq!(sb.take_dirty_state().rows, DirtyRows::Full);
}

// ---- Round-1 verifier fixes -------------------------------------------------

#[test]
fn g1_ending_synchronized_output_marks_full_dirty_after_a_take() {
    let mut sb = settled(10, 4);
    // One parser throughout: it owns the DECSET 2026 state.
    let mut parser = VtParser::new();
    parser.feed(b"\x1b[?2026hheld", &mut sb);
    // A consumer drains the dirty state while the held frame is shown.
    sb.take_dirty_state();
    assert!(!sb.dirty());
    parser.feed(b"\x1b[?2026l", &mut sb);
    assert!(sb.dirty(), "releasing the hold must request a repaint");
    assert_eq!(sb.take_dirty_state().rows, DirtyRows::Full);
}

#[test]
fn g2_soft_wrap_marks_the_row_it_leaves() {
    for text in ["f", "\u{e9}"] {
        let mut sb = settled(5, 3);
        feed(&mut sb, b"abcde");
        sb.take_dirty_state();
        feed(&mut sb, text.as_bytes());
        assert_eq!(
            sb.take_dirty_state().rows,
            DirtyRows::Rows(vec![0, 1]),
            "wrapping with {text:?}"
        );
    }
}

#[test]
fn f8_vs16_wrap_marks_the_row_that_lost_the_narrow_glyph() {
    let mut sb = settled(5, 3);
    // U+2600 is narrow on its own and lands in the last column.
    feed(&mut sb, "abcd\u{2600}".as_bytes());
    sb.take_dirty_state();
    feed(&mut sb, "\u{FE0F}".as_bytes());
    assert_eq!(sb.take_dirty_state().rows, DirtyRows::Rows(vec![0, 1]));
    assert_eq!(sb.cursor().row, 1, "the widened glyph wrapped");
}

#[test]
fn f8_erase_in_line_over_an_image_marks_full_dirty() {
    let mut sb = settled(10, 4);
    feed(&mut sb, b"\x1b_Ga=T,f=32,s=2,v=1,i=1;/wAA/wD/AP8=\x1b\\");
    replies(&mut sb);
    feed(&mut sb, b"\x1b[1;1H");
    sb.take_dirty_state();
    feed(&mut sb, b"\x1b[2K");
    assert_eq!(sb.take_dirty_state().rows, DirtyRows::Full);

    // Without an image the erase stays a single-row change.
    feed(&mut sb, b"\x1b[3;1H");
    sb.take_dirty_state();
    feed(&mut sb, b"\x1b[2K");
    assert_eq!(sb.take_dirty_state().rows, DirtyRows::Rows(vec![2]));
}

#[test]
fn g3_ris_keeps_the_dirty_generation_monotonic() {
    let mut sb = settled(10, 4);
    feed(&mut sb, b"a");
    let first = sb.take_dirty_state().generation;
    feed(&mut sb, b"b");
    let second = sb.take_dirty_state().generation;
    assert!(second > first);

    feed(&mut sb, b"\x1bc");
    assert_eq!(sb.dirty_generation(), second, "RIS must not rewind");
    assert!(sb.dirty());
    let after = sb.take_dirty_state();
    assert!(after.generation > second);
    assert_eq!(after.rows, DirtyRows::Full);
}

#[test]
fn g4_xtrestore_applies_alt_screen_resets_before_sets() {
    let mut sb = Scrollback::new(20, 5, 10);
    // Save 47 as set and 1049 as reset.
    feed(&mut sb, b"\x1b[?47h\x1b[?47s\x1b[?1049s");
    feed(&mut sb, b"\x1b[?47l\x1b[?1049h");
    assert!(sb.in_alt());
    // Resetting 1049 after setting 47 would land on the primary screen.
    feed(&mut sb, b"\x1b[?47;1049r");
    assert!(sb.in_alt(), "47 was saved set and must win");
    assert_eq!(dec_mode(&mut sb, 47), 1);
    assert_eq!(dec_mode(&mut sb, 1049), 2);
}

#[test]
fn g4_xtrestore_reenters_alt_screen_when_a_reset_left_primary_active() {
    let mut sb = Scrollback::new(20, 5, 10);
    feed(&mut sb, b"\x1b[?47h\x1b[?47;1049s\x1b[?1049h");
    assert!(sb.in_alt());
    // Restoring 1049 (reset) switches to primary; 47's flag still reads set,
    // but restoring it must switch back to the alternate screen.
    feed(&mut sb, b"\x1b[?47;1049r");
    assert!(sb.in_alt(), "47 was saved set and must win");
    assert_eq!(dec_mode(&mut sb, 47), 1);
    assert_eq!(dec_mode(&mut sb, 1049), 2);
}

/// Placed images as `(id, placement, col, row)` on the primary screen.
fn image_positions(sb: &Scrollback) -> Vec<(u32, u32, u16, i32)> {
    let mut out: Vec<_> = sb
        .graphics
        .snapshot(0, sb.rows, false, sb.cell_pixels)
        .iter()
        .map(|i| (i.id, i.placement_id, i.col, i.row))
        .collect();
    out.sort_unstable();
    out
}

#[test]
fn f8_erase_in_line_uses_resolved_child_row_and_marks_full_dirty() {
    let mut sb = settled(10, 8);
    feed(
        &mut sb,
        b"\x1b_Ga=t,f=32,s=2,v=1,i=1,q=2;/wAA/wD/AP8=\x1b\\",
    );
    feed(
        &mut sb,
        b"\x1b_Ga=t,f=32,s=2,v=1,i=2,q=2;/wAA/wD/AP8=\x1b\\",
    );
    feed(&mut sb, b"\x1b[1;1H\x1b_Ga=p,i=1,p=1,c=1,r=1,C=1,q=2\x1b\\");
    feed(&mut sb, b"\x1b_Ga=p,i=2,p=1,P=1,Q=1,V=1,c=1,r=1,q=2\x1b\\");
    assert_eq!(image_positions(&sb), [(1, 1, 0, 0), (2, 1, 0, 1)]);
    // Move the parent to row 5: the child now resolves to row 6.
    feed(&mut sb, b"\x1b[6;1H\x1b_Ga=p,i=1,p=1,c=1,r=1,C=1,q=2\x1b\\");
    assert_eq!(image_positions(&sb), [(1, 1, 0, 5), (2, 1, 0, 6)]);

    // Row 1 only holds the child's stale origin: nothing is erased there.
    feed(&mut sb, b"\x1b[2;1H");
    sb.take_dirty_state();
    feed(&mut sb, b"\x1b[2K");
    assert_eq!(sb.take_dirty_state().rows, DirtyRows::Rows(vec![1]));
    assert_eq!(image_positions(&sb), [(1, 1, 0, 5), (2, 1, 0, 6)]);

    // Row 6 is where the child is drawn: it is erased and repainted.
    feed(&mut sb, b"\x1b[7;1H");
    sb.take_dirty_state();
    feed(&mut sb, b"\x1b[2K");
    assert_eq!(sb.take_dirty_state().rows, DirtyRows::Full);
    assert_eq!(image_positions(&sb), [(1, 1, 0, 5)]);
}

#[test]
fn f10_vs16_widens_only_real_emoji_bases() {
    let width_after = |ch: char| {
        let mut sb = Scrollback::new(20, 2, 10);
        feed(&mut sb, format!("{ch}\u{FE0F}").as_bytes());
        sb.cursor().col
    };
    // Real standardized emoji bases widen to 2.
    for ch in ['\u{2764}', '\u{2600}', '\u{26A0}', '\u{2702}', '\u{1F321}'] {
        assert_eq!(width_after(ch), 2, "U+{:04X}", ch as u32);
    }
    // Non-emoji symbols inside the old U+2600..U+27BF range stay narrow.
    for ch in ['\u{2606}', '\u{2605}', '\u{2610}', '\u{2700}', '\u{27A0}'] {
        assert_eq!(width_after(ch), 1, "U+{:04X}", ch as u32);
    }
}

#[test]
fn g7_parse_osc_777_matches_the_sink() {
    for payload in [
        &b"777;hello"[..],
        b"777;notify;Build;done",
        b"777;notify;;only body",
        b"777;notify;no separator",
        b"777;Build;all green; really",
        b"777;;only body",
    ] {
        let mut sb = Scrollback::new(10, 2, 10);
        sb.osc(payload);
        let sunk = sb.take_notifications();
        let OscCommand::Notification { title, body } = parse_osc(payload) else {
            panic!("not a notification: {payload:?}");
        };
        assert_eq!(
            sunk,
            vec![(title.expect("always titled"), body)],
            "{payload:?}"
        );
    }
}
