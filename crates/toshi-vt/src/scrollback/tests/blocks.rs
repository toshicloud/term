use super::*;

#[test]
fn osc7_and_notify_and_dsr() {
    let mut g = Scrollback::new(20, 3, 10);
    g.osc(b"7;file://host/tmp/work");
    assert_eq!(g.cwd(), "/tmp/work");
    g.osc(b"9;hi there");
    let n = g.take_notifications();
    assert_eq!(n[0].1, "hi there");
    g.csi(&[6], &[], b'n');
    let r = g.take_replies();
    assert!(r.iter().any(|b| b.starts_with(b"\x1b[")));
}

#[test]
fn osc133_builds_command_block_and_fires_command_finished() {
    let mut g = Scrollback::new(40, 6, 64);
    feed_osc_text(
            &mut g,
            b"\x1b]7;file://h/tmp\x07 \x1b]133;A\x07 <prompt> \x1b]133;B\x07 printf hi \x1b]133;C\x07 hi \x1b]133;D;0\x07",
        );
    assert_eq!(g.blocks().len(), 1);
    let block = g.blocks()[0].clone();
    assert_eq!(block.command, "printf hi");
    assert_eq!(block.output, "hi");
    assert_eq!(block.cwd, "/tmp");
    assert_eq!(block.exit, Some(0));
    assert!(block.started.is_some(), "started must be set at 133;C");
    assert!(block.finished.is_some(), "finished must be set at 133;D");
    let events = g.take_host_events();
    let finished: Vec<_> = events
        .iter()
        .filter(|e| matches!(e, crate::HostEvent::CommandFinished { .. }))
        .collect();
    assert_eq!(finished.len(), 1);
    match &finished[0] {
        crate::HostEvent::CommandFinished { cwd, exit } => {
            assert_eq!(cwd, "/tmp");
            assert_eq!(*exit, 0);
        }
        other => panic!("expected CommandFinished, got {other:?}"),
    }
    let text = g.block_text(block.id, false).expect("block_text");
    assert!(text.contains("printf hi"));
    assert!(text.contains("hi"));
}

#[test]
fn osc133_block_timestamps_use_caller_supplied_ms() {
    let mut g = Scrollback::new(40, 6, 64);
    feed_osc_text(&mut g, b"\x1b]133;A\x07$ \x1b]133;B\x07echo hi");
    g.set_now_ms(1000);
    feed_osc_text(&mut g, b"\x1b]133;C\x07hi");
    g.set_now_ms(2500);
    feed_osc_text(&mut g, b"\x1b]133;D;0\x07");
    assert_eq!(g.blocks().len(), 1);
    let block = &g.blocks()[0];
    assert_eq!(block.started, Some(1000));
    assert_eq!(block.finished, Some(2500));
}

#[test]
fn osc133_end_on_pending_wrap_keeps_the_full_row() {
    let mut g = Scrollback::new(4, 4, 16);
    feed_osc_text(
        &mut g,
        b"\x1b]133;A\x07$\x1b]133;B\x07\x1b]133;C\x07\r\nabcd\x1b]133;D;0\x07",
    );
    let block = g.blocks()[0].clone();
    assert_eq!(
        block.output_end.col, 4,
        "exclusive end is cols, not cols - 1"
    );
    assert!(block.output.ends_with("abcd"), "got {:?}", block.output);
    let view = block.viewport_view(0, 4).expect("view");
    assert_eq!(view.output_end_col, Some(4));
}

#[test]
fn open_block_prompt_row_tracks_the_open_block() {
    let mut g = Scrollback::new(40, 6, 64);
    assert_eq!(g.open_block_prompt_row(), None);
    feed_osc_text(
        &mut g,
        b"\x1b]7;file://h/tmp\x07\x1b]133;A\x07$ \x1b]133;B\x07echo hi\x1b]133;C\x07hi",
    );
    assert_eq!(g.open_block_prompt_row(), Some(0));
    feed_osc_text(&mut g, b"\x1b]133;D;0\x07");
    assert_eq!(g.open_block_prompt_row(), None);
    assert_eq!(g.blocks().len(), 1);
}

#[test]
fn jump_to_prompt_walks_osc_133_prompts_and_returns_live() {
    let mut g = Scrollback::new(40, 4, 256);
    for n in 0..3 {
        let block = format!(
            "\x1b]133;A\x07$ \x1b]133;B\x07cmd{n}\x1b]133;C\x07\r\nout{n}a\r\nout{n}b\r\nout{n}c\r\n\x1b]133;D;0\x07"
        );
        feed_osc_text(&mut g, block.as_bytes());
    }
    feed_osc_text(&mut g, b"\x1b]133;A\x07$ ");
    assert_eq!(g.blocks().len(), 3);
    let prompts: Vec<u32> = g.blocks().iter().map(|b| b.prompt_start.row).collect();
    assert_eq!(g.scroll_offset(), 0);

    // Up from the live view: the newest finished prompt above the top row.
    assert!(g.jump_to_prompt(false));
    assert_eq!(g.view_start(), prompts[2]);
    assert!(g.jump_to_prompt(false));
    assert_eq!(g.view_start(), prompts[1]);
    assert!(g.jump_to_prompt(false));
    assert_eq!(g.view_start(), prompts[0]);
    // Nothing older: the view stays.
    assert!(!g.jump_to_prompt(false));
    assert_eq!(g.view_start(), prompts[0]);

    // Down again, then past the newest back to the live bottom.
    assert!(g.jump_to_prompt(true));
    assert_eq!(g.view_start(), prompts[1]);
    assert!(g.jump_to_prompt(true));
    assert!(g.jump_to_prompt(true));
    assert_eq!(g.scroll_offset(), 0);
    assert!(!g.jump_to_prompt(true));
}

#[test]
fn host_clipboard_reply_ignores_the_grid_policy_but_not_the_limits() {
    let g = Scrollback::new(10, 2, 8);
    assert_eq!(
        g.clipboard_reply("c", "hi", true),
        None,
        "grid read policy is off"
    );
    assert_eq!(
        Scrollback::clipboard_reply_for_host("c", "hi", true).as_deref(),
        Some(&b"\x1b]52;c;aGk=\x07"[..])
    );
    assert_eq!(
        Scrollback::clipboard_reply_for_host("p", "hi", false).as_deref(),
        Some(&b"\x1b]52;p;aGk=\x1b\\"[..])
    );
    assert_eq!(Scrollback::clipboard_reply_for_host("x", "hi", true), None);
}

/// Ghostty Screen.resize prompt_redraw (v1.3.1 Screen.zig L1627-1748,
/// tests L7343-7500) plus Terminal.flags.shell_redraws_prompt default
/// `.true` and OSC 133;A `redraw=0|1|last`.
#[test]
fn osc133_resize_clears_only_current_redrawable_prompt_input() {
    struct Case {
        name: &'static str,
        cols: u16,
        rows: u16,
        feed: &'static [u8],
        new_cols: u16,
        keep: &'static [&'static str],
        drop: &'static [&'static str],
    }

    let cases = [
            Case {
                name: "default redraw=true clears current prompt+input",
                cols: 10,
                rows: 3,
                feed: b"ABCDE\r\n\x1b]133;A\x07> \x1b]133;B\x07echo",
                new_cols: 20,
                keep: &["ABCDE"],
                drop: &["> echo", "echo", "> "],
            },
            Case {
                name: "explicit redraw=1 same as default true",
                cols: 10,
                rows: 3,
                feed: b"ABCDE\r\n\x1b]133;A;redraw=1\x07> \x1b]133;B\x07echo",
                new_cols: 20,
                keep: &["ABCDE"],
                drop: &["echo"],
            },
            Case {
                name: "unmarked session retains prompt text",
                cols: 10,
                rows: 3,
                feed: b"ABCDE\r\n> echo",
                new_cols: 20,
                keep: &["ABCDE", "> echo"],
                drop: &[],
            },
            Case {
                name: "cursor on command output is not cleared",
                cols: 10,
                rows: 3,
                feed: b"ABCDE\r\n\x1b]133;A\x07> \x1b]133;B\x07echo\r\n\x1b]133;C\x07output",
                new_cols: 20,
                keep: &["ABCDE", "> echo", "output"],
                drop: &[],
            },
            Case {
                name: "redraw=0 disables clearing",
                cols: 10,
                rows: 3,
                feed: b"ABCDE\r\n\x1b]133;A;redraw=0\x07> \x1b]133;B\x07echo",
                new_cols: 20,
                keep: &["ABCDE", "> echo"],
                drop: &[],
            },
            Case {
                name: "redraw=last clears only the cursor line",
                cols: 10,
                rows: 4,
                feed: b"ABCDE\r\n\x1b]133;A;redraw=last\x07> \x1b]133;B\x07hello\r\nworld",
                new_cols: 20,
                keep: &["ABCDE", "> hello"],
                drop: &["world"],
            },
            Case {
                name: "redraw=last multiline prompt clears only last line",
                cols: 20,
                rows: 5,
                feed: b"\x1b]133;A;redraw=last\x07line1\r\n\x1b]133;P;k=c\x07line2\r\n\x1b]133;P;k=c\x07line3",
                new_cols: 30,
                keep: &["line1", "line2"],
                drop: &["line3"],
            },
            Case {
                name: "redraw=last with history clears only the original cursor abs row",
                cols: 20,
                rows: 3,
                feed: b"PRIOR\r\n\x1b]133;A;redraw=last\x07line1\r\nline2\r\nline3",
                new_cols: 30,
                keep: &["PRIOR", "line1", "line2"],
                drop: &["line3"],
            },
            Case {
                name: "default true clears full multiline prompt+input",
                cols: 20,
                rows: 5,
                feed: b"\x1b]133;A\x07line1\r\n\x1b]133;P;k=c\x07line2\r\n\x1b]133;P;k=c\x07line3",
                new_cols: 30,
                keep: &[],
                drop: &["line1", "line2", "line3"],
            },
            Case {
                name: "old finished marks are not wiped for a later prompt",
                cols: 20,
                rows: 6,
                feed: b"\x1b]133;A\x07old$ \x1b]133;B\x07ls\r\n\x1b]133;C\x07out\r\n\x1b]133;D;0\x07\x1b]133;A\x07new$ \x1b]133;B\x07cmd",
                new_cols: 30,
                keep: &["old$", "ls", "out"],
                drop: &["new$", "cmd"],
            },
        ];

    for case in cases {
        let mut g = Scrollback::new(case.cols, case.rows, 40);
        feed_osc_text(&mut g, case.feed);
        g.resize(case.new_cols, case.rows);
        let text = grid_plain(&g);
        for needle in case.keep {
            assert!(
                text.contains(needle),
                "{}: expected to keep {needle:?} in {text:?}",
                case.name
            );
        }
        for needle in case.drop {
            assert!(
                !text.contains(needle),
                "{}: expected to drop {needle:?} from {text:?}",
                case.name
            );
        }
    }

    // Cursor and an output-area selection survive a prompt-line clear.
    let mut g = Scrollback::new(10, 3, 40);
    feed_osc_text(&mut g, b"ABCDE\r\n\x1b]133;A\x07> \x1b]133;B\x07echo");
    g.set_selection(Some(SelectionRange {
        start_row: 0,
        start_col: 0,
        end_row: 0,
        end_col: 4,
    }));
    let cursor = g.cursor();
    g.resize(20, 3);
    assert_eq!((g.cursor().row, g.cursor().col), (cursor.row, cursor.col));
    assert_eq!(g.copy_selection().as_deref(), Some("ABCDE"));

    // Prompt prefix already in history must clear; prior output stays.
    let mut g = Scrollback::new(20, 2, 20);
    feed_osc_text(
        &mut g,
        b"PRIOR\r\n\x1b]133;A\x07L1\r\n\x1b]133;P;k=c\x07L2\r\n\x1b]133;P;k=c\x07L3",
    );
    assert!(
        g.history_text().contains("L1"),
        "fixture needs the first prompt line in history"
    );
    g.resize(30, 2);
    let text = grid_plain(&g);
    assert!(
        text.contains("PRIOR"),
        "history-prefix: keep prior output in {text:?}"
    );
    for drop in ["L1", "L2", "L3"] {
        assert!(
            !text.contains(drop),
            "history-prefix: drop {drop} from {text:?}"
        );
    }

    // Cursor parked on the prompt while input continues in screen/tail.
    let mut g = Scrollback::new(20, 3, 40);
    feed_osc_text(
        &mut g,
        b"PRIOR\r\n\x1b]133;A\x07> \x1b]133;B\x07abcdefghijklmnopqrstuvwxyz0123456789",
    );
    g.csi(&[2, 1], &[], b'H');
    g.resize(6, 3);
    let text = grid_plain(&g);
    assert!(
        text.contains("PRIOR"),
        "tail-suffix: keep prior output in {text:?}"
    );
    assert!(
        !text.contains("abcd") && !text.contains("0123"),
        "tail-suffix: long input below the cursor must clear, got {text:?}"
    );

    // Eviction + a second resize must not start using a stale abs row.
    let mut g = Scrollback::new(8, 2, 3);
    feed_osc_text(&mut g, b"AAA\r\nBBB\r\nCCC\r\nDDD\r\nEEE\r\n");
    assert!(
        !grid_plain(&g).contains("AAA"),
        "fixture must evict AAA before the prompt"
    );
    feed_osc_text(&mut g, b"\x1b]133;A\x07P1\r\nP2");
    let before = grid_plain(&g);
    g.resize(12, 2);
    let text = grid_plain(&g);
    for token in ["BBB", "CCC", "DDD", "EEE"] {
        if before.contains(token) {
            assert!(
                text.contains(token),
                "eviction: kept prior {token} before resize, lost in {text:?}"
            );
        }
    }
    assert!(
        !text.contains("P1") && !text.contains("P2"),
        "eviction: drop prompt {text:?}"
    );
    g.resize(16, 2);
    let text = grid_plain(&g);
    for token in ["BBB", "CCC", "DDD", "EEE"] {
        if before.contains(token) {
            assert!(
                text.contains(token),
                "repeated resize must not wipe remapped prior {token} in {text:?}"
            );
        }
    }

    let mut g = Scrollback::new(20, 4, 40);
    feed_osc_text(
        &mut g,
        b"OUT1\r\nOUT2\r\n\x1b]133;A\x07> \x1b]133;B\x07echo",
    );
    g.resize(8, 4);
    let text = grid_plain(&g);
    assert!(
        text.contains("OUT1") && text.contains("OUT2"),
        "first shrink keeps output {text:?}"
    );
    assert!(!text.contains("echo"), "first shrink drops prompt {text:?}");
    g.resize(24, 4);
    let text = grid_plain(&g);
    assert!(
        text.contains("OUT1") && text.contains("OUT2"),
        "second resize keeps remapped output {text:?}"
    );
    assert!(!text.contains("echo"));

    // Primary resize still clears the primary prompt while alt is up;
    // alt OSC 133 must not retarget that start onto prior primary output.
    let mut g = Scrollback::new(20, 3, 40);
    feed_osc_text(&mut g, b"PRIOR\r\n\x1b]133;A\x07> \x1b]133;B\x07echo");
    g.csi(&[1049], b"?", b'h');
    g.csi(&[1, 1], &[], b'H');
    g.osc(b"133;A");
    g.print_ascii(b"XXXX");
    g.resize(30, 3);
    assert!(
        g.in_alt(),
        "still on the alternate screen for the XXXX check"
    );
    assert!(
        g.line_text(0).contains("XXXX"),
        "widening alt resize must keep alt text, got {:?}",
        g.line_text(0)
    );
    g.csi(&[1049], b"?", b'l');
    let text = grid_plain(&g);
    assert!(
        text.contains("PRIOR"),
        "primary/alt: keep primary output {text:?}"
    );
    assert!(
        !text.contains("echo"),
        "primary/alt: primary prompt still cleared {text:?}"
    );
    assert!(
        !text.contains("XXXX"),
        "primary/alt: alt text is not primary {text:?}"
    );
}

#[test]
fn command_blocks_survive_reflow_and_block_text_redacts() {
    let mut g = Scrollback::new(40, 6, 64);
    feed_osc_text(
            &mut g,
            b"\x1b]7;file://h/tmp\x07 \x1b]133;A\x07 $ \x1b]133;B\x07 echo AKIAIOSFODNN7EXAMPLE \x1b]133;C\x07 AKIAIOSFODNN7EXAMPLE\n\x1b]133;D;0\x07",
        );
    assert_eq!(g.blocks().len(), 1);
    g.resize(20, 8);
    assert_eq!(g.blocks().len(), 1);
    assert_eq!(g.blocks()[0].command, "echo AKIAIOSFODNN7EXAMPLE");
    let redacted = g.block_text(g.blocks()[0].id, true).unwrap();
    assert!(!redacted.contains("AKIAIOSFODNN7EXAMPLE"));
    assert!(redacted.contains("***"));
}

#[test]
fn kitty_graphics_apc_stores() {
    let mut g = Scrollback::new(20, 4, 10);
    g.apc(b"Ga=T,f=24,s=1,v=1,c=2,r=1;/wAA");
    let mut frame = FrameSnapshot::empty(20, 4);
    g.snapshot_viewport(&mut frame);
    assert_eq!(frame.images.len(), 1);
}

#[test]
fn kitty_empty_crop_does_not_clear_pending_wrap() {
    let mut g = Scrollback::new(4, 3, 10);
    g.print_ascii(b"abcd");
    assert_eq!((g.cursor.row, g.cursor.col, g.wrap_pending), (0, 3, true));
    g.apc(b"Ga=T,f=24,s=4,v=2,i=1,x=8,w=2,h=2;/wAAAP8AAAD///8AAP///wD/////AAAA");
    assert!(
        g.take_replies()
            .iter()
            .any(|r| r.windows(b"OK".len()).any(|w| w == b"OK"))
    );
    assert_eq!((g.cursor.row, g.cursor.col, g.wrap_pending), (0, 3, true));
    g.print_ascii(b"Z");
    assert_eq!(g.line_text(0).trim_end(), "abcd");
    assert_eq!(g.line_text(1).chars().next(), Some('Z'));
    assert_eq!(g.cursor.row, 1);
}

#[test]
fn osc133_caps_command_and_output_text_on_char_boundaries() {
    use crate::scrollback::blocks::{MAX_BLOCK_COMMAND_BYTES, MAX_BLOCK_OUTPUT_BYTES};
    let mut g = Scrollback::new(80, 6, 1000);
    g.osc(b"133;A");
    g.print_ascii(b"$ ");
    g.osc(b"133;B");
    // 1 ASCII byte then 2-byte chars: the cap (even) falls mid-character.
    g.print('a');
    for _ in 0..3000 {
        g.print('\u{e9}');
    }
    g.osc(b"133;C");
    g.execute(b'\r');
    g.execute(b'\n');
    g.print_ascii(&[b'o'; 20_000]);
    g.osc(b"133;D;0");
    let block = &g.blocks()[0];
    assert_eq!(block.command.len(), MAX_BLOCK_COMMAND_BYTES - 1);
    assert!(block.command.starts_with("a\u{e9}"));
    assert!(block.command[1..].chars().all(|c| c == '\u{e9}'));
    assert_eq!(block.output.len(), MAX_BLOCK_OUTPUT_BYTES);
    assert!(block.output.chars().all(|c| c == 'o'));
}

#[test]
fn osc133_evicts_oldest_blocks_past_total_byte_cap() {
    use crate::scrollback::blocks::{MAX_BLOCK_OUTPUT_BYTES, MAX_TOTAL_BLOCK_BYTES};
    // Wide rows and deep history so only the byte cap evicts blocks.
    let mut g = Scrollback::new(1024, 4, 4000);
    let rounds = MAX_TOTAL_BLOCK_BYTES / MAX_BLOCK_OUTPUT_BYTES + 8;
    let mut last_id = None;
    for _ in 0..rounds {
        g.osc(b"133;A");
        g.print_ascii(b"$ ");
        g.osc(b"133;B");
        g.print_ascii(b"cat big");
        g.osc(b"133;C");
        g.execute(b'\r');
        g.execute(b'\n');
        g.print_ascii(&[b'o'; MAX_BLOCK_OUTPUT_BYTES + 100]);
        g.execute(b'\r');
        g.execute(b'\n');
        g.osc(b"133;D;0");
        last_id = g.blocks().last().map(|b| b.id);
    }
    let last_id = last_id.expect("block");
    let blocks = g.blocks();
    let total: usize = blocks
        .iter()
        .map(|b| b.command.len() + b.output.len() + b.cwd.len())
        .sum();
    assert!(total <= MAX_TOTAL_BLOCK_BYTES, "{total}");
    assert!(blocks.len() < rounds, "{}", blocks.len());
    assert!(blocks.len() >= MAX_TOTAL_BLOCK_BYTES / MAX_BLOCK_OUTPUT_BYTES - 1);
    assert!(
        blocks
            .iter()
            .all(|b| b.output.len() == MAX_BLOCK_OUTPUT_BYTES)
    );
    // Eviction drops the oldest blocks; the newest survives.
    assert_eq!(blocks.last().map(|b| b.id), Some(last_id));
    assert!(blocks.windows(2).all(|w| w[1].id == w[0].id + 1));
}
