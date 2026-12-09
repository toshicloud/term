use super::*;

/// F1: XTGETTCAP names with control, space or non-ASCII bytes are dropped,
/// never echoed into a PTY reply; printable invalid hex still gets `0+r`.
#[test]
fn xtgettcap_drops_names_with_non_printable_bytes() {
    let mut g = Scrollback::new(10, 3, 20);
    g.dcs(b"+q544e;54\r4e;5x;\x1b[2J;Z Z;\xe9\x9c;\x7f;ZZ");
    let replies = g.take_replies();
    assert_eq!(replies.len(), 3, "{replies:02x?}");
    assert!(replies[0].starts_with(b"\x1bP1+r544e="));
    assert_eq!(replies[1], b"\x1bP0+r5x\x1b\\");
    assert_eq!(replies[2], b"\x1bP0+rZZ\x1b\\");
    for reply in &replies {
        let body = &reply[3..reply.len() - 2];
        assert!(
            body.iter().all(|b| (0x21..=0x7E).contains(b)),
            "{reply:02x?}"
        );
    }
}

#[test]
fn da1_does_not_advertise_sixel() {
    let mut g = Scrollback::new(10, 3, 20);
    g.csi(&[], &[], b'c');
    assert_eq!(g.take_replies(), vec![b"\x1b[?62;1;6;22c".to_vec()]);
}

#[test]
fn osc_9_4_sets_and_clears_progress_without_notifications() {
    let mut g = Scrollback::new(10, 3, 20);
    g.osc(b"9;4;1;42");
    assert_eq!(progress_of(&g), Some((ProgressState::Normal, Some(42))));
    let mut frame = FrameSnapshot::empty(10, 3);
    g.snapshot_viewport(&mut frame);
    assert_eq!(frame.progress, g.progress());
    g.osc(b"9;4;1;250");
    assert_eq!(progress_of(&g), Some((ProgressState::Normal, Some(100))));
    g.osc(b"9;4;2;7");
    assert_eq!(progress_of(&g), Some((ProgressState::Error, Some(7))));
    g.osc(b"9;4;3");
    assert_eq!(progress_of(&g), Some((ProgressState::Indeterminate, None)));
    g.osc(b"9;4;4;30");
    assert_eq!(progress_of(&g), Some((ProgressState::Paused, Some(30))));
    g.osc(b"9;4;9;1");
    assert_eq!(progress_of(&g), Some((ProgressState::Paused, Some(30))));
    g.osc(b"9;4;0");
    assert_eq!(g.progress(), None);
    g.osc(b"9;4;1;5");
    g.osc(b"9;4");
    assert_eq!(g.progress(), None);
    assert!(g.take_notifications().is_empty());
    g.osc(b"9;build done");
    assert_eq!(
        g.take_notifications(),
        vec![("Trex".to_string(), "build done".to_string())]
    );
}

#[test]
fn osc_777_notify_splits_title_and_body() {
    let mut g = Scrollback::new(10, 3, 20);
    g.osc(b"777;notify;Build;all green; really");
    g.osc(b"777;notify;;only body");
    g.osc(b"777;notify;no separator");
    assert_eq!(
        g.take_notifications(),
        vec![
            ("Build".to_string(), "all green; really".to_string()),
            ("Trex".to_string(), "only body".to_string()),
            ("Trex".to_string(), "no separator".to_string()),
        ]
    );
}

#[test]
fn osc7_percent_decodes_utf8_and_keeps_invalid_escapes() {
    assert_eq!(vt_sink::osc7_path("file://host.local/a%20b"), "/a b");
    assert_eq!(vt_sink::osc7_path("file:///caf%C3%A9"), "/café");
    assert_eq!(vt_sink::osc7_path("file:///100%"), "/100%");
    assert_eq!(vt_sink::osc7_path("file:///x%zzy%2"), "/x%zzy%2");
    assert_eq!(vt_sink::osc7_path("file:///bad%FF"), "/bad%FF");
    let mut g = Scrollback::new(10, 3, 20);
    g.osc(b"7;file://host.local/tmp/my%20dir");
    assert_eq!(g.cwd(), "/tmp/my dir");
}

#[test]
fn viewport_hyperlinks_merge_by_uri_and_id_and_fill_snapshot() {
    let mut g = Scrollback::new(12, 3, 20);
    g.osc(b"8;id=a;https://x.test/");
    g.print_ascii(b"ab");
    g.osc(b"8;id=b;https://x.test/");
    g.print_ascii(b"cd");
    g.osc(b"8;;");
    g.execute(b'\r');
    g.execute(b'\n');
    g.osc(b"8;;https://y.test/");
    g.print_ascii(b"xyz");
    g.osc(b"8;;");
    let spans = g.viewport_hyperlinks();
    let got: Vec<_> = spans
        .iter()
        .map(|s| {
            (
                s.row,
                s.start_col,
                s.end_col,
                s.uri.as_str(),
                s.id.as_deref(),
            )
        })
        .collect();
    assert_eq!(
        got,
        vec![
            (0, 0, 2, "https://x.test/", Some("a")),
            (0, 2, 4, "https://x.test/", Some("b")),
            (1, 0, 3, "https://y.test/", None),
        ]
    );
    let mut frame = FrameSnapshot::empty(12, 3);
    g.snapshot_viewport(&mut frame);
    assert_eq!(frame.hyperlinks, spans);
    assert_eq!(frame.kitty_keyboard, g.kitty_keyboard());
}

#[test]
fn osc8_id_survives_scrollback_history() {
    let mut g = Scrollback::new(6, 2, 20);
    g.osc(b"8;id=q;https://h.test/");
    g.print_ascii(b"abc");
    g.osc(b"8;;");
    for _ in 0..3 {
        g.execute(b'\r');
        g.execute(b'\n');
    }
    g.scroll_view(10);
    let spans = g.viewport_hyperlinks();
    assert_eq!(spans.len(), 1);
    assert_eq!(spans[0].id.as_deref(), Some("q"));
    assert_eq!(
        g.hyperlink_at(0, spans[0].row).as_deref(),
        Some("https://h.test/")
    );
}

#[test]
fn mode_2027_gates_grapheme_clustering() {
    let mut g = Scrollback::new(12, 3, 20);
    g.csi(&[2027], b"?$", b'p');
    assert_eq!(g.take_replies(), vec![b"\x1b[?2027;1$y".to_vec()]);
    g.csi(&[2027], b"?", b'l');
    g.csi(&[2027], b"?$", b'p');
    assert_eq!(g.take_replies(), vec![b"\x1b[?2027;2$y".to_vec()]);
    g.print('e');
    g.print('\u{301}');
    let mut frame = FrameSnapshot::empty(12, 3);
    g.snapshot_viewport(&mut frame);
    assert!(frame.graphemes.is_empty(), "combining mark must not join");
    g.csi(&[2027], b"?", b'h');
    g.csi(&[2027], b"?$", b'p');
    assert_eq!(g.take_replies(), vec![b"\x1b[?2027;1$y".to_vec()]);
    g.csi(&[2, 1], &[], b'H');
    g.print('e');
    g.print('\u{301}');
    g.snapshot_viewport(&mut frame);
    assert_eq!(frame.graphemes.len(), 1);
    assert_eq!(frame.graphemes[0].text.as_ref(), "e\u{301}");
}

#[test]
fn mode_2031_reports_and_dsr_996_queries_color_scheme() {
    let mut g = Scrollback::new(12, 3, 20);
    g.csi(&[2031], b"?$", b'p');
    assert_eq!(g.take_replies(), vec![b"\x1b[?2031;2$y".to_vec()]);
    // Reporting off: a change is recorded but not reported.
    assert_eq!(g.set_color_scheme_dark(false), None);
    g.csi(&[996], b"?", b'n');
    assert_eq!(g.take_replies(), vec![b"\x1b[?997;2n".to_vec()]);
    g.csi(&[2031], b"?", b'h');
    g.csi(&[2031], b"?$", b'p');
    assert_eq!(g.take_replies(), vec![b"\x1b[?2031;1$y".to_vec()]);
    assert_eq!(g.set_color_scheme_dark(false), None, "unchanged");
    assert_eq!(
        g.set_color_scheme_dark(true),
        Some(b"\x1b[?997;1n".to_vec())
    );
    assert_eq!(
        g.set_color_scheme_dark(false),
        Some(b"\x1b[?997;2n".to_vec())
    );
    g.csi(&[996], b"?", b'n');
    assert_eq!(g.take_replies(), vec![b"\x1b[?997;2n".to_vec()]);
    g.csi(&[2031], b"?", b'l');
    assert_eq!(g.set_color_scheme_dark(true), None);
}
