use super::*;

#[test]
fn scrolled_view_stays_anchored_through_ascii_unicode_and_history() {
    let mut g = Scrollback::new(8, 3, 6);
    for (i, line) in ["AAA", "BBB", "CCC", "DDD", "EEE"].iter().enumerate() {
        if i > 0 {
            g.execute(b'\n');
            g.execute(b'\r');
        }
        g.print_ascii(line.as_bytes());
    }
    assert_eq!(visible_prefixes(&g, 3), ["CCC", "DDD", "EEE"]);

    g.scroll_view(2);
    assert_eq!(visible_prefixes(&g, 3), ["AAA", "BBB", "CCC"]);

    g.print_ascii(b"X");
    g.print('界');
    assert_eq!(
        visible_prefixes(&g, 3),
        ["AAA", "BBB", "CCC"],
        "live ASCII/Unicode must not yank a scrolled-up view"
    );
    assert!(
        g.history_text().contains("EEE"),
        "live screen still receives the new glyphs"
    );

    g.execute(b'\n');
    g.execute(b'\r');
    g.print_ascii(b"FFF");
    assert_eq!(
        visible_prefixes(&g, 3),
        ["AAA", "BBB", "CCC"],
        "new history must keep the same viewed rows, not slide them"
    );

    for line in ["GGG", "HHH", "III"] {
        g.execute(b'\n');
        g.execute(b'\r');
        g.print_ascii(line.as_bytes());
    }
    assert_eq!(
        visible_prefixes(&g, 3),
        ["AAA", "BBB", "CCC"],
        "exactly at the history limit the viewed rows stay put"
    );
    assert_eq!(
        g.history.len(),
        6,
        "III fills the limit; eviction is not exercised yet"
    );

    g.execute(b'\n');
    g.execute(b'\r');
    g.print_ascii(b"JJJ");
    assert_eq!(
        visible_prefixes(&g, 3),
        ["BBB", "CCC", "DDD"],
        "after actual eviction the oldest retained rows stay anchored"
    );
    assert!(
        !g.history_text().contains("AAA"),
        "oldest history is gone once the store evicts"
    );

    g.scroll_to_cursor();
    assert_eq!(visible_prefixes(&g, 3), ["HHH", "III", "JJJ"]);
    g.execute(b'\n');
    g.execute(b'\r');
    g.print_ascii(b"KKK");
    assert_eq!(
        visible_prefixes(&g, 3),
        ["III", "JJJ", "KKK"],
        "bottom-follow still tracks new output"
    );

    // Non-following view_offset=0 with a multi-row reflow tail: LF consumes
    // a tail row and pushes one history row, so retained count is unchanged
    // and the visible tail content must stay put.
    let mut g = Scrollback::new(8, 2, 20);
    g.print_ascii(b"abcdefgh");
    g.execute(b'\r');
    g.execute(b'\n');
    g.print_ascii(b"ijklmnop");
    g.csi(&[1, 1], &[], b'H');
    g.resize(4, 2);
    g.scroll_view(-100);
    assert!(
        g.reflow_tail.len() >= 2,
        "narrow+home keeps rows below the cursor in the tail"
    );
    assert_eq!(
        g.view_offset, 0,
        "scroll_view(-100) sits at the tail bottom"
    );
    let before = [g.line_text(0), g.line_text(1)];
    g.csi(&[2, 1], &[], b'H');
    g.execute(b'\n');
    assert_eq!(
        [g.line_text(0), g.line_text(1)],
        before,
        "tail pop + history push must not walk a bottom-of-tail view back a row"
    );
}

#[test]
fn decsc_restores_pen_wrap_and_per_screen_state() {
    let mut g = Scrollback::new(4, 3, 20);
    g.csi(&[31, 1], &[], b'm');
    g.print_ascii(b"abcd");
    assert!(g.wrap_pending, "full-width print leaves pending wrap");
    g.esc(&[], b'7');

    g.csi(&[0], &[], b'm');
    g.csi(&[], &[], b'K');
    g.origin = true;
    assert!(!g.wrap_pending);
    assert_eq!(g.pen.fg, Rgb::DEFAULT_FG);

    g.esc(&[], b'8');
    assert_eq!(g.pen.fg, ansi_color(1, false));
    assert!(g.pen.attrs.contains(Attr::BOLD));
    assert!(g.wrap_pending, "ESC 8 must restore pending wrap");
    assert!(!g.origin, "ESC 8 restores the saved origin flag");

    g.print('Z');
    assert_eq!(g.cursor.row, 1, "restored wrap prints on the next row");
    let mut snap = FrameSnapshot::empty(4, 3);
    g.snapshot_viewport(&mut snap);
    assert_eq!(snap.cell(0, 1).glyph(), 'Z');
    assert_eq!(snap.cell(0, 1).fg, ansi_color(1, false));
    assert!(snap.cell(0, 1).attrs.contains(Attr::BOLD));

    let mut g = Scrollback::new(8, 2, 20);
    g.csi(&[31], &[], b'm');
    g.esc(&[], b'7');
    g.csi(&[1049], b"?", b'h');
    g.csi(&[34], &[], b'm');
    g.esc(&[], b'7');
    g.csi(&[32], &[], b'm');
    g.esc(&[], b'8');
    assert_eq!(
        g.pen.fg,
        ansi_color(4, false),
        "alt ESC 8 uses the alt saved pen"
    );
    g.csi(&[1049], b"?", b'l');
    g.csi(&[33], &[], b'm');
    g.esc(&[], b'8');
    assert_eq!(
        g.pen.fg,
        ansi_color(1, false),
        "primary DECSC is not overwritten by alt"
    );

    let mut g = Scrollback::new(8, 2, 20);
    g.print_ascii(b"hello");
    g.esc(&[], b'7');
    g.resize(12, 4);
    g.csi(&[1, 1], &[], b'H');
    g.esc(&[], b'8');
    assert_eq!(g.cursor.col, 5);
    assert_eq!(g.cursor.row, 0);
}

#[test]
fn decom_origin_mode_positions_and_reports_relative_to_scroll_region() {
    let mut g = Scrollback::new(20, 24, 100);
    g.csi(&[5, 20], &[], b'r');
    g.csi(&[6], b"?", b'h');
    assert_eq!(
        (g.cursor().row, g.cursor().col),
        (4, 0),
        "CSI ?6h homes to the top of the scrolling region"
    );
    g.csi(&[1, 1], &[], b'H');
    assert_eq!(
        (g.cursor().row, g.cursor().col),
        (4, 0),
        "CUP 1;1 with origin is physical row 5"
    );
    g.print('*');
    let mut snap = FrameSnapshot::empty(20, 24);
    g.snapshot_viewport(&mut snap);
    assert_eq!(snap.cell(0, 4).glyph(), '*');
    assert_eq!(snap.cell(0, 0).glyph(), ' ');
    g.csi(&[6], &[], b'n');
    assert_eq!(
        g.take_replies(),
        vec![b"\x1b[1;2R".to_vec()],
        "CPR is origin-relative after printing in the region"
    );

    g.csi(&[1], &[], b'd');
    assert_eq!(g.cursor().row, 4, "VPA 1 is origin-relative");
    g.csi(&[16], &[], b'd');
    assert_eq!(g.cursor().row, 19, "VPA last region row is physical 20");
    g.csi(&[99], &[], b'd');
    assert_eq!(g.cursor().row, 19, "VPA clamps to the bottom margin");
    g.csi(&[1, 1], &[], b'H');
    g.csi(&[5], &[], b'A');
    assert_eq!(g.cursor().row, 4, "CUU stops at the origin top");

    g.csi(&[8, 12], &[], b'r');
    assert_eq!(
        (g.cursor().row, g.cursor().col),
        (7, 0),
        "DECSTBM while origin is on homes to the new region"
    );

    g.csi(&[1, 1], &[], b'H');
    g.print_ascii(&[b'x'; 20]);
    assert!(g.wrap_pending, "full-width print leaves pending wrap");
    g.csi(&[6], b"?", b'h');
    assert!(
        !g.wrap_pending,
        "mode 6 set homes and clears pending wrap even if already enabled"
    );
    assert_eq!((g.cursor().row, g.cursor().col), (7, 0));

    g.csi(&[1, 3], &[], b'H');
    g.esc(&[], b'7');
    g.csi(&[6], b"?", b'l');
    assert_eq!(
        (g.cursor().row, g.cursor().col),
        (0, 0),
        "CSI ?6l homes to screen row 1"
    );
    g.csi(&[10, 10], &[], b'H');
    g.esc(&[], b'8');
    assert_eq!(
        (g.cursor().row, g.cursor().col),
        (7, 2),
        "ESC 8 restores origin-relative saved position"
    );
    g.csi(&[1, 1], &[], b'H');
    assert_eq!(
        g.cursor().row,
        7,
        "ESC 8 restores origin so CUP 1;1 stays in the region"
    );
    g.csi(&[6], &[], b'n');
    assert_eq!(g.take_replies(), vec![b"\x1b[1;1R".to_vec()]);

    g.csi(&[6], b"?", b'l');
    assert_eq!((g.cursor().row, g.cursor().col), (0, 0));
    g.csi(&[1, 1], &[], b'H');
    assert_eq!(g.cursor().row, 0, "CUP 1;1 with origin off is screen row 1");
    g.csi(&[6], &[], b'n');
    assert_eq!(g.take_replies(), vec![b"\x1b[1;1R".to_vec()]);

    g.csi(&[5, 20], &[], b'r');
    g.csi(&[6], b"?", b'h');
    g.esc(&[], b'c');
    g.csi(&[1, 1], &[], b'H');
    assert_eq!(g.cursor().row, 0, "RIS clears origin so CUP is absolute");
    g.csi(&[6], &[], b'n');
    assert_eq!(g.take_replies(), vec![b"\x1b[1;1R".to_vec()]);
}

#[test]
fn alt_screen() {
    let mut g = Scrollback::new(8, 2, 10);
    g.print_ascii(b"main");
    g.csi(&[31], &[], b'm');
    g.csi(&[1049], b"?", b'h');
    assert!(g.in_alt());
    assert_eq!(
        g.cursor.col, 4,
        "1049 copies the primary cursor onto the cleared alt"
    );
    g.print_ascii(b"ALT");
    assert_eq!(
        &snapshot_row0(&g, 8, 2)[4..7],
        "ALT",
        "1049 entry is not a home"
    );
    g.csi(&[1049], b"?", b'h');
    assert!(g.in_alt());
    assert_eq!(
        snapshot_row0(&g, 8, 2).trim(),
        "",
        "repeated 1049h still clears alt"
    );
    assert_eq!(g.cursor.col, 7, "already-on-alt 1049h keeps the cursor");
    g.csi(&[1049], b"?", b'l');
    assert!(!g.in_alt());
    assert!(snapshot_row0(&g, 8, 2).starts_with("main"));
    assert_eq!(g.cursor.col, 4, "1049l restores the saved primary cursor");
    assert_eq!(g.pen.fg, ansi_color(1, false), "1049l restores saved pen");

    let mut g = Scrollback::new(5, 5, 10);
    g.print_ascii(b"1A");
    g.csi(&[47], b"?", b'h');
    g.print_ascii(b"2B");
    assert_eq!(&snapshot_row0(&g, 5, 5)[..4], "  2B");
    g.csi(&[47], b"?", b'l');
    assert_eq!(&snapshot_row0(&g, 5, 5)[..2], "1A");
    g.csi(&[47], b"?", b'h');
    assert_eq!(
        &snapshot_row0(&g, 5, 5)[..4],
        "  2B",
        "47 re-entry keeps alt"
    );
    g.csi(&[47], b"?", b'h');
    assert_eq!(
        &snapshot_row0(&g, 5, 5)[..4],
        "  2B",
        "47 same-screen is not a clear"
    );
    g.csi(&[32], &[], b'm');
    g.csi(&[47], b"?", b'l');
    assert_eq!(
        g.pen.fg,
        ansi_color(2, false),
        "47 copies pen back to primary"
    );

    let mut g = Scrollback::new(5, 5, 10);
    g.print_ascii(b"1A");
    g.csi(&[1047], b"?", b'h');
    g.print_ascii(b"2B");
    assert_eq!(&snapshot_row0(&g, 5, 5)[..4], "  2B");
    g.csi(&[1047], b"?", b'l');
    assert_eq!(&snapshot_row0(&g, 5, 5)[..2], "1A");
    g.csi(&[1047], b"?", b'h');
    assert_eq!(
        snapshot_row0(&g, 5, 5).trim(),
        "",
        "1047 clears alt on exit"
    );

    // Repeated 1049h on an already-alt full line: ED complete clears
    // wrap, so the next graphic overwrites the last cell.
    let mut g = Scrollback::new(8, 2, 10);
    g.csi(&[1049], b"?", b'h');
    g.csi(&[1, 1], &[], b'H');
    g.print_ascii(&[b'x'; 8]);
    g.csi(&[1049], b"?", b'h');
    g.print_ascii(b"Y");
    let mut snap = FrameSnapshot::empty(8, 2);
    g.snapshot_viewport(&mut snap);
    assert_eq!(
        snap.cell(7, 0).glyph(),
        'Y',
        "cleared wrap overwrites last cell"
    );
    assert_eq!(
        snap.cell(0, 1).glyph(),
        ' ',
        "repeated 1049h must not wrap the next print"
    );

    // 1047l erases wrap on alt before the cursor is copied to primary.
    let mut g = Scrollback::new(5, 2, 10);
    g.print_ascii(b"1A");
    g.csi(&[1047], b"?", b'h');
    g.csi(&[1, 1], &[], b'H');
    g.print_ascii(&[b'x'; 5]);
    g.csi(&[1047], b"?", b'l');
    g.print_ascii(b"Z");
    let mut snap = FrameSnapshot::empty(5, 2);
    g.snapshot_viewport(&mut snap);
    assert_eq!(
        snap.cell(4, 0).glyph(),
        'Z',
        "1047l copies wrap-cleared cursor"
    );
    assert_eq!(
        snap.cell(0, 1).glyph(),
        ' ',
        "1047l must not wrap on primary"
    );

    // Real 1049h copies the outgoing primary wrap after dest erase.
    let mut g = Scrollback::new(8, 2, 10);
    g.print_ascii(&[b'x'; 8]);
    g.csi(&[1049], b"?", b'h');
    g.print_ascii(b"Z");
    let mut snap = FrameSnapshot::empty(8, 2);
    g.snapshot_viewport(&mut snap);
    assert_eq!(
        snap.cell(0, 1).glyph(),
        'Z',
        "1049h copies primary pending wrap onto cleared alt"
    );
    assert_eq!(
        snap.cell(7, 0).glyph(),
        ' ',
        "dest erase dropped primary cells; wrap sent Z to the next row"
    );

    // Fresh alt erase uses default blanks, not the incoming primary BG.
    let mut g = Scrollback::new(8, 2, 10);
    g.csi(&[41, 31], &[], b'm');
    g.csi(&[1049], b"?", b'h');
    let mut snap = FrameSnapshot::empty(8, 2);
    g.snapshot_viewport(&mut snap);
    assert_eq!(
        snap.cell(0, 0).bg,
        Rgb::DEFAULT_BG,
        "new alt clears with default style, not primary red"
    );
    g.print_ascii(b"R");
    g.snapshot_viewport(&mut snap);
    assert_eq!(snap.cell(0, 0).fg, ansi_color(1, false));
    assert_eq!(snap.cell(0, 0).bg, ansi_color(1, false));
    assert_eq!(snap.cell(1, 0).bg, Rgb::DEFAULT_BG);

    // Retained alt blue is the dest clear style; then copy red for print.
    g.csi(&[44, 34], &[], b'm');
    g.csi(&[1049], b"?", b'l');
    g.csi(&[41, 31], &[], b'm');
    g.csi(&[1049], b"?", b'h');
    g.snapshot_viewport(&mut snap);
    assert_eq!(
        snap.cell(1, 0).bg,
        ansi_color(4, false),
        "1049h clears leftover alt with dest blue, not primary red"
    );
    g.print_ascii(b"R");
    g.snapshot_viewport(&mut snap);
    assert_eq!(snap.cell(0, 0).fg, ansi_color(1, false));
    assert_eq!(snap.cell(0, 0).bg, ansi_color(1, false));
    assert_eq!(snap.cell(1, 0).bg, ansi_color(4, false));
}

#[test]
fn resize_preserves() {
    let mut g = Scrollback::new(8, 2, 10);
    g.print_ascii(b"hello");
    g.resize(12, 4);
    assert!(g.line_text(0).starts_with("hello"));
}

#[test]
fn shrink_keeps_prompt_row() {
    let mut g = Scrollback::new(16, 6, 50);
    for _ in 0..5 {
        g.execute(b'\n');
        g.execute(b'\r');
    }
    g.print_ascii(b"$ prompt");
    g.resize(16, 2);
    let visible = (0..2).map(|r| g.line_text(r)).collect::<Vec<_>>().join("|");
    assert!(
        visible.contains("prompt"),
        "shrink must keep the cursor line, got {visible:?}"
    );
    g.resize(16, 8);
    let visible = (0..8).map(|r| g.line_text(r)).collect::<Vec<_>>().join("|");
    assert!(
        visible.contains("prompt"),
        "grow after shrink must not lose the prompt, got {visible:?}"
    );
}

#[test]
fn many_lines_ring_history() {
    let mut g = Scrollback::new(20, 4, 64);
    for i in 0..10_000u32 {
        g.print_ascii(format!("row {i:05} xxxxxxxxxx").as_bytes());
        g.execute(b'\n');
        g.execute(b'\r');
    }
    assert!(g.line_count() <= 64 + 4);
    assert!(g.line_count() >= 64);
    let visible = (0..4).map(|r| g.line_text(r)).collect::<Vec<_>>().join("");
    assert!(
        visible.contains("9999") || visible.contains("9998") || visible.contains("9997"),
        "ring should still show the latest rows, got {visible:?}"
    );
}

#[test]
fn search_finds_history_and_screen() {
    let mut g = Scrollback::new(20, 3, 50);
    g.print_ascii(b"alpha hello-trex");
    g.execute(b'\n');
    g.execute(b'\r');
    g.print_ascii(b"beta");
    let hits = g.search("hello");
    assert!(!hits.is_empty(), "expected a hit for hello");
}

#[test]
fn search_rows_bounds_match_line_count_and_screen() {
    let mut g = Scrollback::new(20, 3, 50);
    for i in 0..5 {
        g.print_ascii(format!("row{i}").as_bytes());
        g.execute(b'\r');
        g.execute(b'\n');
    }
    let hist = g.history.len();
    assert!(hist > 0, "expected rows in history");
    let bounds = g.search_rows(0, 1).expect("search_rows is supported");
    assert_eq!(bounds.first_global, 0);
    assert_eq!(bounds.screen_global, hist as u64);
    assert_eq!(bounds.end_global, u64::from(g.line_count()));
    assert_eq!(
        bounds.end_global - bounds.screen_global,
        u64::from(g.rows),
        "the live screen is `rows` globals wide"
    );
    assert_eq!(
        bounds.end_global - bounds.first_global,
        u64::from(g.line_count())
    );
}

#[test]
fn search_rows_max_finishes_soft_wrapped_line() {
    let mut g = Scrollback::new(4, 3, 50);
    g.print_ascii(b"abcdefghij");
    let chunk = g.search_rows(0, 1).expect("search_rows is supported");
    assert_eq!(chunk.first_global, 0);
    assert!(
        chunk.rows.len() > 1,
        "a soft-wrapped line must extend past max, got {}",
        chunk.rows.len()
    );
    assert!(
        chunk.rows.last().is_some_and(|r| !r.wrapped),
        "the chunk must end on a line boundary"
    );
}

#[test]
fn search_rows_maps_wide_cells_to_start_columns() {
    let mut g = Scrollback::new(12, 3, 50);
    for c in "日本 ab".chars() {
        g.print(c);
    }
    let chunk = g.search_rows(0, 1).expect("search_rows is supported");
    let row = &chunk.rows[0];
    assert_eq!(row.text, "日本 ab");
    assert_eq!(row.cols.len(), row.text.len() + 1);
    let a = row.text.find('a').expect("row contains a");
    assert_eq!(row.cols[a], 5, "'a' starts at column 5");
}

#[test]
fn search_rows_cluster_maps_both_bytes_to_one_column() {
    let mut g = Scrollback::new(8, 2, 50);
    for c in "e\u{301}x".chars() {
        g.print(c);
    }
    let chunk = g.search_rows(0, 1).expect("search_rows is supported");
    let row = &chunk.rows[0];
    assert_eq!(row.text, "e\u{301}x");
    assert_eq!(row.cols.len(), row.text.len() + 1);
    assert_eq!(&row.cols[..3], &[0, 0, 0]);
    assert_eq!(row.cols[3], 1, "'x' is the second cell");
}

#[test]
fn search_rows_global_ids_survive_eviction() {
    let mut g = Scrollback::new(20, 2, 3);
    for i in 0..6 {
        g.print_ascii(format!("line{i}").as_bytes());
        g.execute(b'\r');
        g.execute(b'\n');
    }
    let before = g
        .search_rows(0, usize::MAX)
        .expect("search_rows is supported");
    assert!(before.first_global > 0, "a small limit must evict history");
    let target = before
        .rows
        .iter()
        .rev()
        .find(|r| !r.text.is_empty())
        .expect("a retained content row")
        .clone();
    let abs_before = before.abs_row(target.global).expect("target in bounds");
    for i in 0..2 {
        g.print_ascii(format!("more{i}").as_bytes());
        g.execute(b'\r');
        g.execute(b'\n');
    }
    let after = g
        .search_rows(0, usize::MAX)
        .expect("search_rows is supported");
    let evicted = after.first_global - before.first_global;
    assert!(evicted > 0, "more output must evict older history");
    let row = after
        .rows
        .iter()
        .find(|r| r.global == target.global)
        .expect("the row is still retained");
    assert_eq!(row.text, target.text);
    assert_eq!(
        after.abs_row(target.global),
        Some(abs_before - evicted as u32)
    );
}

#[test]
fn search_rows_zero_max_returns_bounds_only() {
    let mut g = Scrollback::new(20, 3, 50);
    g.print_ascii(b"hello");
    let bounds = g.search_rows(0, 0).expect("search_rows is supported");
    assert!(bounds.rows.is_empty());
    assert_eq!(bounds.first_global, 0);
    assert_eq!(bounds.screen_global, 0);
    assert_eq!(bounds.end_global, u64::from(g.line_count()));
}

/// Bench (ignored): the mux-lock hold of one `search_rows` chunk against a
/// real, full scrollback. Run with:
/// `cargo test -p toshi-vt --release -- --ignored --nocapture bench_search_rows_chunk_cost`
#[test]
#[ignore = "bench: run with --release --ignored --nocapture"]
fn bench_search_rows_chunk_cost() {
    use std::hint::black_box;
    use std::time::Instant;

    const COLS: u16 = 80;
    const LINES: usize = 100_000;
    const CHUNKS: [usize; 5] = [250, 500, 1000, 2000, 4000];
    const RUNS: usize = 20;

    // Deterministic fill (no RNG): ~80-char lines, every 10th carrying a
    // wide pair, every 17th long enough to soft-wrap. The scrollback keeps
    // everything (limit well above LINES), so `from` stays at global 0.
    let mut g = Scrollback::new(COLS, 24, 200_000);
    for i in 0..LINES {
        let mut line = format!("{i:06} ");
        line.push_str("the quick brown fox jumps over the lazy dog");
        if i % 10 == 0 {
            line.push(' ');
            line.push('\u{65e5}');
            line.push('\u{672c}');
        }
        while line.len() < 78 {
            line.push('.');
        }
        if i % 17 == 0 {
            line.push_str(" EXTRA-TAIL-SEGMENT-TO-SOFT-WRAP");
        }
        for c in line.chars() {
            g.print(c);
        }
        g.execute(b'\r');
        g.execute(b'\n');
    }

    let bounds = g.search_rows(0, 0).expect("search_rows is supported");
    let from = bounds.first_global;
    println!(
        "scrollback: {} logical lines, globals {}..{}",
        g.line_count(),
        bounds.first_global,
        bounds.end_global
    );
    println!("N | median_ns (median = mean of the two middle of {RUNS} sorted runs)");
    for &n in &CHUNKS {
        let mut times = Vec::with_capacity(RUNS);
        for _ in 0..RUNS {
            let t = Instant::now();
            let chunk = g.search_rows(from, n).expect("search_rows is supported");
            let ns = t.elapsed().as_nanos();
            black_box(&chunk);
            times.push(ns);
        }
        times.sort_unstable();
        let median = (times[RUNS / 2 - 1] + times[RUNS / 2]) / 2;
        println!("{n} | {median}");
    }
}

#[test]
fn reflow_widths_match_grid_for_variation_selectors_and_kitty_placeholder() {
    let mut g = Scrollback::new(10, 3, 20);
    // a, VS15-narrowed wide base, VS16-widened text base, Kitty placeholder
    // with row/column diacritics, b: 1 + 1 + 2 + 1 + 1 cells on the grid.
    for c in [
        'a',
        '\u{231A}',
        '\u{FE0E}',
        '\u{2764}',
        '\u{FE0F}',
        crate::KITTY_PLACEHOLDER,
        '\u{0305}',
        '\u{0305}',
        'b',
    ] {
        g.print(c);
    }
    assert_eq!(g.cursor.col, 6, "grid widths: 1 + 1 + 2 + 1 + 1");
    // Exactly the first four clusters fit in five columns; `b` wraps.
    g.resize(5, 3);
    let row0 = g.screen_row(0).expect("row 0");
    let attrs = |col: usize| row0.cells[col].attrs;
    assert_eq!(row0.cells[0].glyph(), 'a');
    assert_eq!(row0.cells[1].ch, 0x231A);
    assert!(
        !attrs(1).contains(Attr::WIDE),
        "VS15 after an emoji base stays one cell through reflow"
    );
    assert_eq!(
        row0.clusters.get(&1).map(|s| &**s),
        Some("\u{231A}\u{FE0E}")
    );
    assert_eq!(row0.cells[2].ch, 0x2764);
    assert!(
        attrs(2).contains(Attr::WIDE) && attrs(3).contains(Attr::WIDE_CONT),
        "VS16 after an emoji base is two cells through reflow"
    );
    assert_eq!(row0.cells[4].ch, crate::KITTY_PLACEHOLDER as u32);
    assert!(
        !attrs(4).contains(Attr::WIDE),
        "the Kitty placeholder is a single cell through reflow"
    );
    assert!(row0.wrapped);
    assert_eq!(g.line_text(1).trim_end(), "b");
    assert_eq!((g.cursor.row, g.cursor.col), (1, 1));
    // Widening restores the original single-row layout.
    g.resize(10, 3);
    assert_eq!(g.cursor.col, 6);
    let row0 = g.screen_row(0).expect("row 0");
    assert!(!row0.wrapped);
    assert_eq!(row0.cells[5].glyph(), 'b');
}

#[test]
fn height_only_resize_keeps_packed_history_chunks_and_anchors() {
    let mut g = Scrollback::new(100, 8, 5000);
    let lines: Vec<String> = (0..1600)
        .map(|i| format!("LINE {i:05} payload with \u{754C} and \u{1F680} tail"))
        .collect();
    feed_lines(&mut g, &lines);
    let (packed, _cold, _no_win) = pack_all(&mut g);
    assert!(packed > 0, "packing must execute on this payload");
    let (_, packed0, cold0) = g.history.chunk_kinds();
    assert!(packed0 + cold0 > 0);
    let text = g.history_text();
    let hist0 = g.history.len() as u32;
    let mut anchors = [
        Some(GridPosition { row: 100, col: 3 }),
        None,
        Some(GridPosition {
            row: hist0 + 2,
            col: 4,
        }),
    ];
    // Shrink below the cursor row: top screen rows move into history while
    // the packed/cold chunks are neither drained nor repacked.
    g.resize_with_anchors(100, 4, &mut anchors);
    let (_, packed1, cold1) = g.history.chunk_kinds();
    assert_eq!(
        (packed1, cold1),
        (packed0, cold0),
        "height-only resize must not repack history"
    );
    assert_eq!(g.history.len() as u32, hist0 + 4);
    assert_eq!(g.history_text(), text, "no text moves or changes");
    assert_eq!((g.cursor.row, g.cursor.col), (3, 0));
    assert!(g.line_text(2).starts_with("LINE 01599"));
    assert_eq!(
        anchors,
        [
            Some(GridPosition { row: 100, col: 3 }),
            None,
            Some(GridPosition {
                row: hist0 + 2,
                col: 4,
            }),
        ],
        "absolute anchors are unchanged by a pure row move"
    );
    assert_eq!((g.scroll_top, g.scroll_bottom), (0, 3));
    // Growing back restores the screen (rows come back out of history).
    g.resize(100, 8);
    assert_eq!(g.history.len() as u32, hist0);
    assert_eq!(g.history_text(), text);
    assert_eq!((g.cursor.row, g.cursor.col), (7, 0));
    assert_eq!((g.scroll_top, g.scroll_bottom), (0, 7));
    let (_, packed2, cold2) = g.history.chunk_kinds();
    assert_eq!(
        (packed2, cold2),
        (packed0, cold0),
        "height-only growth from the open tail must not repack history"
    );
    assert!(cold2 > 0, "cold chunks survive shrink + growth");
    // Grow far enough to pull rows out of sealed packed/cold chunks: only the
    // newest chunk(s) reached are decoded; every older chunk stays packed.
    let pull = 600usize;
    let rows_per_chunk = history::OPEN_MAX_ROWS;
    g.resize(100, 8 + pull as u16);
    let (raw3, packed3, cold3) = g.history.chunk_kinds();
    assert_eq!(g.history.len(), hist0 as usize - pull);
    assert!(cold3 > 0, "older cold chunks are preserved: {cold3}");
    assert!(
        packed3 + cold3 >= (packed0 + cold0).saturating_sub(pull.div_ceil(rows_per_chunk)),
        "only tail chunks may be decoded: {:?} -> {:?}",
        (packed0, cold0),
        (raw3, packed3, cold3)
    );
    assert!(
        raw3 <= 1,
        "at most one partially consumed tail chunk turns raw"
    );
    assert!(g.history_text() == text, "growth moves rows, not text");
    assert!(
        g.line_text(0)
            .starts_with(&format!("LINE {:05}", hist0 as usize - pull)),
        "the newest history rows return to the top of the screen"
    );
    assert_eq!((g.cursor.row, g.cursor.col), (7 + pull as u16, 0));
    // Shrinking back pushes the rows into fresh raw chunks; the preserved
    // cold chunks are untouched and the full text round-trips.
    g.resize(100, 8);
    let (_, packed4, cold4) = g.history.chunk_kinds();
    assert_eq!((packed4, cold4), (packed3, cold3));
    assert_eq!(g.history.len() as u32, hist0);
    assert_eq!(g.history_text(), text);
    assert_eq!((g.cursor.row, g.cursor.col), (7, 0));
}

#[test]
fn reflow_tracks_many_unsorted_and_duplicate_anchors() {
    let mut g = Scrollback::new(10, 4, 50);
    g.print_ascii(b"0123456789");
    g.execute(b'\r');
    g.execute(b'\n');
    g.print_ascii(b"abcdefghij");
    let p = |row: u32, col: u16| Some(GridPosition { row, col });
    let mut anchors = [
        p(1, 7),  // 'h'
        p(0, 0),  // '0'
        p(0, 9),  // '9'
        None,     // lost stays lost
        p(1, 7),  // duplicate of 'h'
        p(0, 5),  // '5'
        p(3, 2),  // blank row below the text
        p(0, 10), // past the end of the first line
    ];
    // Lines become "0123|4567|89" and "abcd|efgh|ij"; four rows of history.
    g.resize_with_anchors(4, 4, &mut anchors);
    assert_eq!(
        anchors,
        [
            p(4, 3),
            p(0, 0),
            p(2, 1),
            None,
            p(4, 3),
            p(1, 1),
            p(7, 2),
            p(2, 2),
        ]
    );
    assert_eq!(g.history.len(), 4);
    assert_eq!((g.cursor.row, g.cursor.col), (1, 2));
    // And back: every anchor returns to its original logical position.
    g.resize_with_anchors(10, 4, &mut anchors);
    assert_eq!(
        anchors,
        [
            p(1, 7),
            p(0, 0),
            p(0, 9),
            None,
            p(1, 7),
            p(0, 5),
            p(3, 2),
            p(0, 10),
        ]
    );
    assert_eq!(g.history.len(), 0);
    assert_eq!((g.cursor.row, g.cursor.col), (1, 9));
    assert!(g.wrap_pending);
}
