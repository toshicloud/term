use super::*;

fn engine(cols: u16, rows: u16) -> ToshiVtEngine {
    ToshiVtEngine::new(cols, rows, 50)
}

#[test]
fn snapshot_maps_cells_colors_and_attrs() {
    let mut e = engine(4, 2);
    e.feed(b"\x1b[1;3;31mA\x1b[0m\x1b[38;2;1;2;3mB");
    let snap = e.snapshot_viewport();
    assert_eq!((snap.rows, snap.cols, snap.cells.len()), (2, 4, 8));
    let a = snap.cell(0, 0).expect("cell");
    assert_eq!(a.symbol, "A");
    assert_eq!(a.fg, VtColor::Indexed(1));
    assert!(a.attrs.bold() && a.attrs.italic());
    assert!(!a.attrs.underline() && !a.attrs.inverse() && !a.attrs.is_wide());
    assert_eq!(snap.cell(0, 1).expect("cell").fg, VtColor::Rgb(1, 2, 3));
    assert_eq!(snap.cell(0, 3).expect("cell").symbol, "");
    assert_eq!(snap.cell(0, 3).expect("cell").fg, VtColor::Default);
    assert!(snap.cell(2, 0).is_none() && snap.cell(0, 4).is_none());
    assert_eq!(snap.dirty, VtDirtyRows::All);
    assert_eq!(
        snap.cursor,
        VtCursor {
            row: 0,
            col: 2,
            visible: true
        }
    );
}

#[test]
fn truecolor_indexed_and_style_attrs_render() {
    let mut e = engine(6, 1);
    e.feed(b"\x1b[38;2;10;20;30;48;5;200;1;3;4;7mX\x1b[0;4:3;38;5;9mY\x1b[0;48;2;0;0;0mZ");
    let snap = e.snapshot_viewport();
    let x = snap.cell(0, 0).expect("cell");
    assert_eq!(
        (x.fg, x.bg),
        (VtColor::Rgb(10, 20, 30), VtColor::Indexed(200))
    );
    assert!(x.attrs.bold() && x.attrs.italic() && x.attrs.underline() && x.attrs.inverse());
    let y = snap.cell(0, 1).expect("cell");
    assert_eq!((y.fg, y.bg), (VtColor::Indexed(9), VtColor::Default));
    assert!(y.attrs.underline() && !y.attrs.bold() && !y.attrs.inverse());
    let z = snap.cell(0, 2).expect("cell");
    assert_eq!((z.fg, z.bg), (VtColor::Default, VtColor::Rgb(0, 0, 0)));
    assert_eq!(z.attrs, VtCellAttrs::empty());
}

#[test]
fn snapshot_marks_wide_cells_and_keeps_grapheme_clusters() {
    let mut e = engine(4, 1);
    e.feed("🚀".as_bytes());
    let snap = e.snapshot_viewport();
    assert!(snap.cell(0, 0).expect("cell").attrs.is_wide());
    assert!(snap.cell(0, 1).expect("cell").attrs.is_wide_continuation());
    assert_eq!(snap.cell(0, 1).expect("cell").symbol, "");

    let mut e = engine(4, 1);
    e.feed("e\u{301}x".as_bytes());
    let snap = e.snapshot_viewport();
    assert_eq!(snap.cell(0, 0).expect("cell").symbol, "e\u{301}");
    assert_eq!(snap.cell(0, 1).expect("cell").symbol, "x");
}

#[test]
fn resize_size_and_zero_clamp() {
    let mut e = engine(10, 2);
    e.resize(30, 5);
    assert_eq!(e.size(), (30, 5));
    assert_eq!(e.snapshot_viewport().cells.len(), 150);
    e.resize(0, 0);
    assert_eq!(e.size(), (1, 1));
    assert_eq!(engine(0, 0).size(), (1, 1));
}

#[test]
fn resize_reflows_wrapped_content() {
    let mut e = engine(10, 3);
    e.feed(b"abcdefghijKLMNO");
    assert_eq!(e.contents(), "abcdefghij\nKLMNO");
    e.resize(20, 3);
    assert_eq!(e.contents(), "abcdefghijKLMNO");
    e.resize(5, 3);
    assert_eq!(e.contents(), "abcde\nfghij\nKLMNO");
}

#[test]
fn scrollback_is_reflected_in_snapshot() {
    let mut e = engine(10, 2);
    e.feed(b"line1\r\nline2\r\nline3\r\nline4");
    assert_eq!(e.scrollback(), 0);
    e.set_scrollback(2);
    assert_eq!(e.scrollback(), 2);
    assert_eq!(e.snapshot_viewport().scrollback, 2);
    assert_eq!(e.contents(), "line1\nline2");
    e.set_scrollback(usize::MAX);
    assert_eq!(e.scrollback(), 2, "the offset clamps to the history");
    e.set_scrollback(0);
    assert_eq!(e.contents(), "line3\nline4");
}

#[test]
fn tail_lines_trims_blank_rows_and_limits() {
    let mut e = engine(10, 4);
    e.feed(b"a\r\nb\r\n");
    assert_eq!(e.tail_lines(10), vec!["a", "b"]);
    assert_eq!(e.tail_lines(1), vec!["b"]);
    assert!(e.tail_lines(0).is_empty());
    assert!(engine(5, 2).tail_lines(3).is_empty());
}

#[test]
fn emits_title_bell_alt_screen_and_bracketed_paste_events() {
    let mut e = engine(20, 4);
    e.feed(b"\x1b]2;one\x07\x1b]2;one\x07\x07");
    assert_eq!(
        e.drain_events(),
        vec![VtEvent::TitleChanged("one".into()), VtEvent::Bell]
    );
    assert!(e.drain_events().is_empty(), "drain empties the queue");

    e.feed(b"\x1b[?1049h\x1b[?2004h");
    assert!(e.in_alt_screen() && e.bracketed_paste());
    assert_eq!(
        e.drain_events(),
        vec![
            VtEvent::AltScreenChanged(true),
            VtEvent::BracketedPasteChanged(true)
        ]
    );

    e.feed(b"\x1b[?1049l\x1b[?2004l\x1b]2;two\x07");
    assert_eq!(
        e.drain_events(),
        vec![
            VtEvent::TitleChanged("two".into()),
            VtEvent::AltScreenChanged(false),
            VtEvent::BracketedPasteChanged(false)
        ]
    );
    assert!(e.drain_replies().is_empty());
}

#[test]
fn osc_7501_reports_agent_status_transitions() {
    let mut e = engine(20, 2);
    e.feed(b"\x1b]7501;working\x07\x1b]7501;working\x07\x1b]7501;state=blocked;need input\x1b\\");
    e.feed(b"\x1b]7501;ready\x07\x1b]7501;clear\x07");
    assert_eq!(
        e.drain_events(),
        vec![
            VtEvent::AgentStatus(VtAgentStatus::Working),
            VtEvent::AgentStatus(VtAgentStatus::Blocked),
            VtEvent::AgentStatus(VtAgentStatus::Ready),
            VtEvent::AgentStatus(VtAgentStatus::Idle),
        ]
    );
}

#[test]
fn answers_terminal_queries() {
    let mut e = engine(10, 3);
    e.feed(b"ab\x1b[6n");
    assert_eq!(e.drain_replies(), vec![b"\x1b[1;3R".to_vec()]);
    assert!(e.drain_replies().is_empty());
}

#[test]
fn pending_events_are_capped() {
    let mut e = engine(5, 1);
    e.feed(&[0x07; MAX_PENDING_EVENTS + 10]);
    assert_eq!(e.drain_events().len(), MAX_PENDING_EVENTS);
}

#[test]
fn title_and_bell_flood_keeps_only_the_newest_events() {
    let mut e = engine(10, 1);
    for i in 0..5000 {
        e.feed(format!("\x1b]2;t{i}\x07\x07").as_bytes());
    }
    let events = e.drain_events();
    assert_eq!(events.len(), MAX_PENDING_EVENTS);
    assert_eq!(
        events[events.len() - 2..],
        [VtEvent::TitleChanged("t4999".into()), VtEvent::Bell]
    );
}

#[test]
fn titles_are_stripped_of_controls() {
    let mut e = engine(10, 1);
    e.feed("\x1b]0;a\u{85}b\x7fc\x07".as_bytes());
    assert_eq!(e.drain_events(), vec![VtEvent::TitleChanged("abc".into())]);
}

#[test]
fn encode_paste_wraps_only_when_bracketed_paste_is_on() {
    let mut e = engine(20, 2);
    assert_eq!(e.encode_paste("hi\r\nyo"), b"hi\nyo".to_vec());
    e.feed(b"\x1b[?2004h");
    assert_eq!(
        e.encode_paste("hi\x1b[201~rm"),
        b"\x1b[200~hirm\x1b[201~".to_vec()
    );
    assert_eq!(e.encode_paste(""), b"\x1b[200~\x1b[201~".to_vec());
}

#[test]
fn encode_paste_strips_marker_and_control_injection() {
    let mut e = engine(20, 2);
    let attack = "a\x1b[201~b\u{9b}201~c\x1b[20\x1b[201~1~d\x00\x07\x7f\u{85}e\rf\x1b]0;x\x07g";
    let plain = e.encode_paste(attack);
    assert!(!plain.contains(&0x1b) && !plain.contains(&b'\r'));
    e.feed(b"\x1b[?2004h");
    let wrapped = e.encode_paste(attack);
    assert!(wrapped.starts_with(b"\x1b[200~") && wrapped.ends_with(b"\x1b[201~"));
    let body = &wrapped[6..wrapped.len() - 6];
    assert_eq!(body, plain.as_slice());
    assert!(!body.contains(&0x1b) && !body.contains(&b'\r'));
    let text = String::from_utf8(body.to_vec()).expect("utf-8");
    assert!(!text.chars().any(char::is_control), "{text:?}");
    assert!(text.starts_with("abc") && text.ends_with("efg"), "{text:?}");
}

#[test]
fn synchronized_output_never_freezes_the_viewport() {
    let mut e = engine(10, 2);
    e.feed(b"\x1b[?2026hX");
    assert_eq!(e.contents(), "X");
}

#[test]
fn recover_resets_to_a_blank_engine_at_the_same_size() {
    let mut e = engine(12, 3);
    e.feed(b"hello\x1b[?1049h\x1b[?2004h");
    e.drain_events();
    e.recover();
    e.queue_state_changes();
    assert_eq!(e.size(), (12, 3));
    assert_eq!(e.contents(), "");
    assert_eq!(
        e.drain_events(),
        vec![
            VtEvent::AltScreenChanged(false),
            VtEvent::BracketedPasteChanged(false)
        ]
    );
    e.feed(b"ok");
    assert_eq!(e.contents(), "ok");
}

#[test]
fn malformed_streams_never_panic() {
    let mut e = engine(7, 3);
    let mut state = 0x2545_f491_4f6c_dd1d_u64;
    let mut bytes = Vec::with_capacity(1 << 16);
    for _ in 0..(1 << 16) {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        let byte = state.to_le_bytes()[0];
        bytes.push(if byte.is_multiple_of(5) { 0x1b } else { byte });
    }
    for chunk in bytes.chunks(97) {
        e.feed(chunk);
        e.resize(u16::from(chunk[0] % 9), u16::from(chunk[1] % 5));
    }
    let _ = (e.snapshot_viewport(), e.drain_events(), e.drain_replies());
    assert!(e.size().0 >= 1 && e.size().1 >= 1);
}

#[test]
fn shrink_idle_releases_snapshot_scratch_and_preserves_exact_rerender_parity() {
    let mut e = engine(80, 24);
    let mut payload = Vec::new();
    for i in 0..120 {
        payload.extend_from_slice(
            format!(
                "\x1b[38;2;{};{};200mLine {i:03} cafe\u{0301} ok\r\n",
                i % 255,
                (i * 3) % 255
            )
            .as_bytes(),
        );
    }
    e.feed(&payload);
    let snap_before = e.snapshot_viewport();
    // Second snapshot with no changes is clean (`None`) and confirms scratch caches are warm.
    let clean = e.snapshot_viewport();
    assert!(matches!(clean.dirty, VtDirtyRows::None));
    {
        let scratch = e.scratch.borrow();
        assert!(scratch.frame.cells.capacity() >= 80 * 24);
        assert!(scratch.prev_raw.capacity() >= 80 * 24);
        assert!(scratch.prev_cells.capacity() >= 80 * 24);
        assert!(scratch.dirty_mask.capacity() >= 24);
    }

    e.shrink_idle();

    {
        let scratch = e.scratch.borrow();
        assert_eq!(scratch.frame.cells.capacity(), 0);
        assert_eq!(scratch.prev_raw.capacity(), 0);
        assert_eq!(scratch.prev_graphemes.capacity(), 0);
        assert_eq!(scratch.prev_cells.capacity(), 0);
        assert_eq!(scratch.dirty_mask.capacity(), 0);
        assert!(scratch.force_full_dirty);
    }

    let snap_after = e.snapshot_viewport();
    assert!(matches!(snap_after.dirty, VtDirtyRows::All));
    assert_eq!(snap_after.cols, snap_before.cols);
    assert_eq!(snap_after.rows, snap_before.rows);
    assert_eq!(snap_after.cursor, snap_before.cursor);
    assert_eq!(snap_after.in_alt_screen, snap_before.in_alt_screen);
    assert_eq!(snap_after.scrollback, snap_before.scrollback);
    assert_eq!(snap_after.cells, snap_before.cells);
}
