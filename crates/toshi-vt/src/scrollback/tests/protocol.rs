use super::*;

/// F1: XTGETTCAP names with control, space, non-ASCII or non-hex bytes
/// (including odd-length hex) are dropped, never echoed into a PTY reply;
/// only the valid hex token `544e` replies here.
#[test]
fn xtgettcap_drops_names_with_non_printable_bytes() {
    let mut g = Scrollback::new(10, 3, 20);
    g.dcs(b"+q544e;54\r4e;5x;\x1b[2J;Z Z;\xe9\x9c;\x7f;ZZ");
    let replies = g.take_replies();
    assert_eq!(replies.len(), 1, "{replies:02x?}");
    assert!(replies[0].starts_with(b"\x1bP1+r544e="));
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

// ---------------------------------------------------------------------------
// Stage 0B: RIS graphics policy, bounded side channels, OSC 7501, cold packing
// ---------------------------------------------------------------------------

#[test]
fn ris_preserves_graphics_policy() {
    let mut g = Scrollback::new(10, 3, 20);
    let policy = GraphicsPolicy {
        allow_file_transmission: true,
        max_bytes: 0,
        max_placements: 3,
        max_animation_frames: 2,
    };
    g.set_graphics_policy(policy.clone());
    g.esc(&[], b'c');
    assert_eq!(g.graphics_policy(), &policy);
}

#[test]
fn bounded_replies_cap_count_and_bytes_in_order() {
    let mut g = Scrollback::new(10, 3, 20);
    for _ in 0..100 {
        g.csi(&[5], &[], b'n');
    }
    assert_eq!(g.replies.len(), MAX_REPLIES);
    assert_eq!(g.take_replies().len(), MAX_REPLIES);
    assert!(g.replies.is_empty());

    let mut q = BoundedReplies::default();
    for i in 0..10u8 {
        q.push(vec![i; 8 * 1024]);
    }
    q.push(vec![0xFF]);
    let got = q.take();
    assert_eq!(got.len(), 8, "64 KiB total");
    assert!(got.iter().enumerate().all(|(i, r)| r[0] == i as u8));
    // The byte budget resets on drain.
    q.extend([vec![1; MAX_REPLY_BYTES]]);
    assert_eq!(q.len(), 1);
}

#[test]
fn bounded_side_channels_drop_oldest() {
    let mut g = Scrollback::new(10, 3, 20);
    for i in 0..200 {
        g.osc(format!("9;n{i}").as_bytes());
        g.effects.push(crate::TerminalEffect::ClipboardWrite {
            selection: "c".into(),
            text: i.to_string(),
        });
        g.host_events.push(crate::HostEvent::TabSpawned { id: i });
        let state = if i % 2 == 0 { "working" } else { "idle" };
        g.osc(format!("7501;{state}").as_bytes());
    }
    let notes = g.take_notifications();
    assert_eq!(notes.len(), MAX_SIDE_EVENTS);
    assert_eq!(notes[0].1, "n72");
    assert_eq!(notes[MAX_SIDE_EVENTS - 1].1, "n199");
    assert_eq!(g.take_effects().len(), MAX_SIDE_EVENTS);
    let hosts = g.take_host_events();
    assert_eq!(hosts.len(), MAX_SIDE_EVENTS);
    assert!(matches!(hosts[0], crate::HostEvent::TabSpawned { id: 72 }));
    assert_eq!(g.agent_status_events.len(), MAX_SIDE_EVENTS);
    assert_eq!(g.take_agent_status_events().len(), MAX_SIDE_EVENTS);
    assert!(g.notifications.is_empty() && g.agent_status_events.is_empty());
}

#[test]
fn title_and_cwd_are_capped_on_char_boundary() {
    let mut g = Scrollback::new(10, 3, 20);
    let long = format!("a{}", "\u{e9}".repeat(5000));
    g.osc(format!("2;{long}").as_bytes());
    assert_eq!(g.title().len(), MAX_TITLE_BYTES - 1);
    assert!(long.starts_with(g.title()));
    // "/" + 2-byte chars: the 4096-byte cut lands mid-char.
    g.osc(format!("7;file:///{}", "\u{e9}".repeat(3000)).as_bytes());
    assert_eq!(g.cwd().len(), MAX_CWD_BYTES - 1);
    assert!(g.cwd().starts_with("/\u{e9}"));
    g.osc(b"0;short");
    assert_eq!(g.title(), "short");
}

#[test]
fn osc_7501_tracks_transitions_and_suppresses_duplicates() {
    use crate::{AgentState, Osc7501Event};
    let mut g = Scrollback::new(10, 3, 20);
    assert_eq!(g.agent_status(), None);
    g.osc(b"7501;working;building");
    let working = g.agent_status().cloned().expect("status");
    assert_eq!(working.state, AgentState::Working);
    assert_eq!(working.message.as_deref(), Some("building"));
    g.osc(b"7501;working;building");
    g.osc(b"7501;bogus-state");
    g.osc(b"7501;state=blocked;msg=approve?");
    let blocked = g.agent_status().cloned().expect("status");
    assert_eq!(blocked.state, AgentState::Blocked);
    g.osc(b"7501");
    g.osc(b"7501;clear");
    assert_eq!(g.agent_status(), None);
    let events = g.take_agent_status_events();
    let pairs: Vec<_> = events
        .iter()
        .map(|e: &Osc7501Event| (e.previous.clone(), e.current.clone()))
        .collect();
    assert_eq!(
        pairs,
        vec![
            (None, Some(working.clone())),
            (Some(working), Some(blocked.clone())),
            (Some(blocked), None),
        ]
    );

    // Query replies follow the OSC terminator.
    g.osc_terminated(b"7501;?", true);
    g.osc(b"7501;done");
    g.osc_terminated(b"7501;?", false);
    assert_eq!(
        g.take_replies(),
        vec![
            b"\x1b]7501;none\x07".to_vec(),
            b"\x1b]7501;state=done\x1b\\".to_vec(),
        ]
    );

    // RIS clears the status without emitting a stale event.
    g.take_agent_status_events();
    g.esc(&[], b'c');
    assert_eq!(g.agent_status(), None);
    assert!(g.take_agent_status_events().is_empty());
}

fn feed_numbered_rows(g: &mut Scrollback, n: usize) {
    for i in 0..n {
        g.print_utf8_run(&format!("row {i:06} lorem ipsum dolor sit amet"));
        g.carriage_return();
        g.line_feed();
    }
}

#[test]
fn pack_cold_history_and_compact_cold_are_lossless() {
    let mut g = Scrollback::new(80, 24, 100_000);
    g.set_auto_pack_cold(false);
    assert!(!g.auto_pack_cold());
    feed_numbered_rows(&mut g, 3000);
    let before = g.history_text();
    let first = g.pack_cold_history(1);
    assert_eq!(first.chunks_packed, 1);
    let rest = g.pack_cold_history(usize::MAX);
    assert!(rest.chunks_packed > 0);
    assert!(rest.cold_chunks + rest.packed_chunks > 1);
    assert!(rest.raw_rows > 0, "hot tail stays raw");
    assert_eq!(g.history_text(), before);
    let again = g.compact_cold();
    assert_eq!(g.history_text(), before);
    assert!(again.cold_chunks + again.packed_chunks >= rest.cold_chunks + rest.packed_chunks);
}

#[test]
fn auto_pack_cold_only_packs_beyond_the_hot_tail() {
    let mut off = Scrollback::new(80, 24, 100_000);
    off.set_auto_pack_cold(false);
    let mut on = Scrollback::new(80, 24, 100_000);
    assert!(on.auto_pack_cold());
    feed_numbered_rows(&mut off, 4000);
    feed_numbered_rows(&mut on, 4000);
    let small = on.history_accounting();
    assert_eq!(
        small.cold_chunks + small.packed_chunks,
        0,
        "small history untouched"
    );
    feed_numbered_rows(&mut off, 4000);
    feed_numbered_rows(&mut on, 4000);
    let a_on = on.history_accounting();
    let a_off = off.history_accounting();
    assert_eq!(a_off.cold_chunks + a_off.packed_chunks, 0);
    assert!(a_on.cold_chunks + a_on.packed_chunks > 0);
    assert_eq!(on.history_text(), off.history_text());
}
