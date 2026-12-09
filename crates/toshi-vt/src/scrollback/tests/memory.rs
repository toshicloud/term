use super::*;

// ---- memory-loop-3: redundant history padding ----

/// Quantify cell storage and provably redundant tail cells on the exact
/// ML2 payload, and verify the full retained content in order.
#[test]
fn ml3_probe_and_full_content_50k() {
    let cols = 100usize;
    let mut g = Scrollback::new(100, 32, 200_000);
    ml3_feed(&mut g, 50_000, 40);

    let mut total_cells = 0usize;
    let mut redundant_cells = 0usize;
    let mut account = |r: &Row| {
        total_cells += r.cells.len();
        let pad = r.padding_cell();
        if r.cells.len() < cols {
            redundant_cells += cols - r.cells.len();
        } else {
            for c in &r.cells[r.used.min(r.cells.len())..] {
                if *c == pad {
                    redundant_cells += 1;
                }
            }
        }
    };
    g.for_each_history_row(&mut account);
    for r in &g.screen {
        account(r);
    }
    let row_count = g.history.len() + g.screen.len();
    let cell_bytes = size_of::<Cell>();
    println!(
        "ml3 probe: rows={} total_cells={} redundant_cells={} redundant_bytes={} redundant_kib={}",
        row_count,
        total_cells,
        redundant_cells,
        redundant_cells * cell_bytes,
        redundant_cells * cell_bytes / 1024
    );

    let text = g.history_text();
    let payload: Vec<&str> = text.lines().filter(|l| l.starts_with("ML2 L")).collect();
    assert_eq!(payload.len(), 50_000, "payload line count");
    for (i, line) in payload.iter().enumerate() {
        assert_eq!(*line, ml2_line(i), "payload line {i}");
    }
    let tails: Vec<&str> = text.lines().filter(|l| l.starts_with("ML2 TAIL")).collect();
    let expected_tails: Vec<String> = (0..40)
        .map(|i| format!("ML2 TAIL {:02} payload_end_marker", i))
        .collect();
    assert_eq!(
        tails,
        expected_tails
            .iter()
            .map(String::as_str)
            .collect::<Vec<_>>(),
        "tail content and order"
    );
}

/// Every history row trims to `used` for this plain payload, `line_text`
/// keeps the full logical width, and snapshot padding uses the row's
/// padding cell rather than a foreign blank.
#[test]
fn ml3_redundant_tail_trimmed_and_padding_preserved() {
    let mut g = Scrollback::new(100, 32, 200_000);
    ml3_feed(&mut g, 2_000, 40);
    assert!(!g.history.is_empty());
    g.for_each_history_row(&mut |r| {
        assert_eq!(r.cells.len(), r.used, "history row not trimmed to used");
    });
    g.scroll_view(i32::MAX);
    let (used, pad) = {
        let r = g.history_row_at(0).expect("top history row");
        (r.used, r.padding_cell())
    };
    let lt = g.line_text(0);
    assert_eq!(lt.chars().count(), 100, "line_text width");
    assert!(lt.starts_with("ML2 L00000"), "top text: {lt:?}");
    let mut f = FrameSnapshot::empty(100, 32);
    g.snapshot_viewport(&mut f);
    for c in &f.cells[used..100] {
        assert_eq!(*c, pad, "snapshot padding cell");
    }
    // Ranges past the stored prefix must honor start/end semantics.
    let top = g.history_row_at(0).expect("trimmed top row");
    assert_eq!(top.text(used + 1..used + 2), " ");
    assert_eq!(top.text(used + 3..used + 8), "     ");
    assert_eq!(top.text(used + 10..used + 10), "");
    assert_eq!(top.text(used + 12..used + 4), "");
    assert_eq!(top.text(2..5), &ml2_line(0)[2..5]);
}

/// Full-content selection copy and a 100 -> 60 -> 100 resize/reflow
/// round-trip preserve the deterministic history after trimming.
#[test]
fn ml3_copy_and_reflow_preserve_trimmed_history() {
    let mut g = Scrollback::new(100, 32, 200_000);
    ml3_feed(&mut g, 2_000, 0);

    g.scroll_view(i32::MAX);
    g.set_selection(Some(SelectionRange {
        start_col: 0,
        start_row: 0,
        end_col: 6,
        end_row: 1,
    }));
    let copy = g.copy_selection().expect("selection copy");
    assert_eq!(copy, format!("{}\n{}", ml2_line(0), &ml2_line(1)[..7]));

    g.resize(60, 20);
    g.resize(100, 32);
    let text = g.history_text();
    let payload: Vec<&str> = text.lines().filter(|l| l.starts_with("ML2 L")).collect();
    assert_eq!(payload.len(), 2_000, "payload count after reflow");
    for (i, line) in payload.iter().enumerate() {
        assert_eq!(*line, ml2_line(i), "reflowed line {i}");
    }

    // An anchor inside the omitted padding must survive a resize; with
    // the physical length used as the logical extent it collapses to
    // None. 90 cols keeps the row unwrapped so the mapped column is
    // directly checkable.
    let mut anchors = [Some(GridPosition { row: 0, col: 80 })];
    g.resize_with_anchors(90, 32, &mut anchors);
    g.resize_with_anchors(100, 32, &mut anchors);
    let a = anchors[0].expect("padding anchor lost across resize");
    assert_eq!(a.row, 0);
    assert_eq!(a.col, 80);
}

/// Pooled full buffers with a colored (or otherwise mismatched) tail are
/// fully re-initialized; matching-blank buffers may reuse the tail.
#[test]
fn ml4r_pool_reinitializes_mismatched_full_tails() {
    let mut g = Scrollback::new(20, 2, 3);
    let red = Cell::blank(Cell::EMPTY.fg, Rgb::BLACK);

    let mut buf = vec![Cell::EMPTY; 20];
    for c in buf.iter_mut().skip(5) {
        *c = red;
    }
    g.give_full_buf(buf, 5, Some(red));
    let taken = g.take_full_buf(20, Cell::EMPTY);
    assert!(
        taken.iter().all(|c| *c == Cell::EMPTY),
        "colored tail must be fully re-initialized"
    );

    // Dirty prefix below, matching blank tail above: only the prefix is
    // re-initialized, the tail is reused.
    let mut buf2 = vec![Cell::EMPTY; 20];
    for c in buf2.iter_mut().take(5) {
        *c = red;
    }
    g.give_full_buf(buf2, 5, Some(Cell::EMPTY));
    let taken2 = g.take_full_buf(20, Cell::EMPTY);
    assert!(
        taken2.iter().all(|c| *c == Cell::EMPTY),
        "matching-blank buffer still fully initialized"
    );
}

/// Alternating/increasing widths must not let compact buffers grow
/// beyond the retained width plus a small slack (the old reserve() call
/// was relative to len, not capacity, and let Vec double).
#[test]
fn ml4r_compact_capacity_bounded_across_widths() {
    // rows=2, cap=3 with a period-3 width cycle offsets the LIFO pool so
    // a smaller buffer is handed to a wider row every scroll.
    let mut g = Scrollback::new(100, 2, 3);
    let widths = [70usize, 80, 90];
    for i in 0..15 {
        let line = ml4r_width_line(i, widths[i % 3]);
        g.print_ascii(line.as_bytes());
        g.execute(b'\r');
        g.execute(b'\n');
    }
    assert!(!g.history.is_empty());
    let cols_now = g.cols as usize;
    g.for_each_history_row(&mut |row| {
        if row.cells.len() < cols_now {
            assert!(
                row.cells.capacity() <= row.cells.len() + 32,
                "compact capacity {} > len {} + 32",
                row.cells.capacity(),
                row.cells.len()
            );
        }
        assert!(row.cells.capacity() <= cols_now + 32);
    });
    let compact_bytes: usize = g
        .compact_bufs
        .iter()
        .map(|b| b.capacity() * size_of::<Cell>())
        .sum();
    assert!(
        compact_bytes <= 256 * 1024,
        "compact pool bytes {compact_bytes}"
    );
}

/// Pool byte budgets hold after a wide -> narrow resize, and compacted
/// history rows keep capacities near their retained width.
#[test]
fn ml4r_pool_bytes_bounded_after_wide_resize() {
    let mut g = Scrollback::new(160, 6, 64);
    for i in 0..48 {
        let mut line = ml2_line(i % 100);
        while line.len() < 140 {
            line.push('x');
        }
        g.print_ascii(line.as_bytes());
        g.execute(b'\r');
        g.execute(b'\n');
    }
    g.resize(80, 6);
    let compact_bytes: usize = g
        .compact_bufs
        .iter()
        .map(|b| b.capacity() * size_of::<Cell>())
        .sum();
    let full_bytes: usize = g
        .full_bufs
        .iter()
        .map(|(b, _, _)| b.capacity() * size_of::<Cell>())
        .sum();
    assert!(
        compact_bytes <= 256 * 1024,
        "compact pool bytes {compact_bytes}"
    );
    assert!(full_bytes <= 256 * 1024, "full pool bytes {full_bytes}");
    assert!(
        g.compact_bufs
            .iter()
            .all(|b| b.capacity() <= g.cols as usize),
        "compact pool retained a buffer wider than the new grid"
    );
    let cols_now = g.cols as usize;
    g.for_each_history_row(&mut |row| {
        if row.cells.len() < cols_now {
            assert!(
                row.cells.capacity() <= row.cells.len() + 32,
                "capacity {} > len {} + 32",
                row.cells.capacity(),
                row.cells.len()
            );
        }
    });
    for row in g.screen.iter() {
        if row.cells.len() < cols_now {
            assert!(
                row.cells.capacity() <= row.cells.len() + 32,
                "capacity {} > len {} + 32",
                row.cells.capacity(),
                row.cells.len()
            );
        }
    }
    let text = g.history_text();
    assert!(
        text.contains("ML2 L00047"),
        "last line lost after wide->narrow resize"
    );
}

/// After a resize, writable active rows are full-width and fully
/// initialized; history rows stay compact with implicit blank tails.
#[test]
fn ml5_resize_materializes_writable_rows_and_compacts_history() {
    let mut g = Scrollback::new(100, 6, 64);
    for i in 0..200 {
        let line = ml2_line(i);
        g.print_ascii(line.as_bytes());
        g.execute(b'\r');
        g.execute(b'\n');
    }
    g.resize(60, 6);
    assert!(!g.history.is_empty());
    let cols_now = g.cols as usize;
    g.for_each_history_row(&mut |row| {
        if row.cells.len() < cols_now {
            assert!(
                row.cells.capacity() <= row.cells.len() + 32,
                "history capacity {} > len {} + 32",
                row.cells.capacity(),
                row.cells.len()
            );
        }
    });
    for row in g.screen.iter().chain(g.reflow_tail.iter()) {
        assert_eq!(
            row.cells.len(),
            g.cols as usize,
            "writable row is not full width"
        );
        let pad = row.padding_cell();
        for c in &row.cells[row.used..] {
            assert_eq!(*c, pad, "writable row tail not initialized to padding");
        }
    }
    g.resize(120, 8);
    for row in g.screen.iter().chain(g.reflow_tail.iter()) {
        assert_eq!(row.cells.len(), g.cols as usize);
    }
    let text = g.history_text();
    assert!(
        text.contains(&ml2_line(199)),
        "last line retained after resizes"
    );
}

/// A wide-wrap flush must not publish stale scratch padding into history.
/// Checked through the historical viewport snapshot because used-based
/// text omits that cell.
#[test]
fn ml5r_wide_wrap_flush_initializes_history_padding() {
    let mut g = Scrollback::new(100, 4, 1000);
    for line in ["abcde", "vwxyz", "1234界"] {
        for c in line.chars() {
            g.print(c);
        }
        g.execute(b'\r');
        g.execute(b'\n');
    }
    for i in 0..12 {
        let line = format!("tail {i:02}");
        g.print_ascii(line.as_bytes());
        g.execute(b'\r');
        g.execute(b'\n');
    }
    g.resize(5, 4);
    let idx = g
        .history_position(&mut |r| r.text(0..4) == "1234")
        .expect("1234 row in history");
    let total = g.history.len() + g.reflow_tail.len();
    g.view_offset = (total - idx) as u32;
    let mut f = FrameSnapshot::empty(5, 4);
    g.snapshot_viewport(&mut f);
    let pad = g
        .history_row_at(idx as u32)
        .expect("1234 row")
        .padding_cell();
    let head: String = f.cells[0..4].iter().map(|c| c.glyph()).collect();
    assert_eq!(head, "1234", "first cells of the wrapped row");
    assert_eq!(
        f.cells[4],
        Cell::EMPTY,
        "soft-wrap gap must be the default blank"
    );
    assert_eq!(f.cells[4].glyph(), ' ', "padding glyph must be blank");
    let _ = pad;

    // Colored-erased source tail: the soft-wrap gap stays the default
    // blank (original semantics) while a hard row end keeps the color.
    let mut c = Scrollback::new(100, 4, 1000);
    for line in ["abcde", "vwxyz"] {
        for ch in line.chars() {
            c.print(ch);
        }
        c.execute(b'\r');
        c.execute(b'\n');
    }
    for ch in "1234界".chars() {
        c.print(ch);
    }
    c.csi(&[41], &[], b'm');
    c.csi(&[0], &[], b'K');
    c.execute(b'\r');
    c.execute(b'\n');
    for i in 0..12 {
        let line = format!("tail {i:02}");
        c.print_ascii(line.as_bytes());
        c.execute(b'\r');
        c.execute(b'\n');
    }
    c.resize(5, 4);
    let idx = c
        .history_position(&mut |r| r.text(0..4) == "1234")
        .expect("1234 row in history");
    let total = c.history.len() + c.reflow_tail.len();
    c.view_offset = (total - idx) as u32;
    let mut cf = FrameSnapshot::empty(5, 4);
    c.snapshot_viewport(&mut cf);
    assert_eq!(
        cf.cells[4],
        Cell::EMPTY,
        "soft-wrap gap must not take the colored source padding"
    );
    let j = c
        .history_position(&mut |r| r.text(0..2) == "界")
        .expect("wide row in history");
    let total = c.history.len() + c.reflow_tail.len();
    c.view_offset = (total - j) as u32;
    let mut cf2 = FrameSnapshot::empty(5, 4);
    c.snapshot_viewport(&mut cf2);
    assert_ne!(
        cf2.cells[4],
        Cell::EMPTY,
        "hard-end colored padding must survive"
    );
    assert_eq!(
        cf2.cells[4],
        c.history_row_at(j as u32).expect("wide row").padding_cell()
    );

    // Trailing-open flush publishes the default blank, not the source pad.
    let mut t = Scrollback::new(100, 1, 1000);
    for ch in "abcde".chars() {
        t.print(ch);
    }
    t.csi(&[41], &[], b'm');
    t.csi(&[0], &[], b'K');
    t.screen.last_mut().unwrap().wrapped = true;
    t.resize(5, 1);
    let mut row = None;
    t.for_each_history_row(&mut |r| {
        if row.is_none() && r.text(0..5) == "abcde" {
            row = Some(history::clone_row(r));
        }
    });
    if row.is_none() {
        row = t
            .screen
            .iter()
            .find(|r| r.text(0..5) == "abcde")
            .map(history::clone_row);
    }
    let row = row.expect("abcde row");
    assert_eq!(
        row.padding_cell(),
        Cell::EMPTY,
        "trailing-open flush must publish the default blank"
    );
}

/// Reflow-local caches are byte-budgeted (256 KiB each); high-water is
/// reported and history rows stay compact across a mixed-width resize.
#[test]
fn ml5r_reflow_local_caches_byte_bounded() {
    use std::sync::atomic::Ordering;
    let mut g = Scrollback::new(200, 8, 400);
    for i in 0..400 {
        let w = [180usize, 120, 60, 20][i % 4];
        let mut line = format!("{i:04}");
        while line.len() < w {
            line.push('x');
        }
        g.print_ascii(line.as_bytes());
        g.execute(b'\r');
        g.execute(b'\n');
    }
    reflow::SPARE_CACHE_HW.store(0, Ordering::Relaxed);
    reflow::COMPACT_CACHE_HW.store(0, Ordering::Relaxed);
    reflow::SPARE_COUNT_HW.store(0, Ordering::Relaxed);
    reflow::COMPACT_COUNT_HW.store(0, Ordering::Relaxed);
    g.resize(37, 6);
    let spare_hw = reflow::SPARE_CACHE_HW.load(Ordering::Relaxed);
    let compact_hw = reflow::COMPACT_CACHE_HW.load(Ordering::Relaxed);
    let spare_count_hw = reflow::SPARE_COUNT_HW.load(Ordering::Relaxed);
    let compact_count_hw = reflow::COMPACT_COUNT_HW.load(Ordering::Relaxed);
    assert!(
        spare_hw <= 256 * 1024,
        "scratch cache high-water {spare_hw} exceeds budget"
    );
    assert!(
        compact_hw <= 256 * 1024,
        "compact cache high-water {compact_hw} exceeds budget"
    );
    assert!(
        spare_count_hw <= 256,
        "scratch count high-water {spare_count_hw}"
    );
    assert!(
        compact_count_hw <= 1024,
        "compact count high-water {compact_count_hw}"
    );
    println!(
        "ml5r reflow cache high-water (bytes/counts): spare={spare_hw}/{spare_count_hw} compact={compact_hw}/{compact_count_hw}"
    );
    let cols_now = g.cols as usize;
    g.for_each_history_row(&mut |row| {
        if row.cells.len() < cols_now {
            assert!(
                row.cells.capacity() <= row.cells.len() + 32,
                "history capacity {} > len {} + 32",
                row.cells.capacity(),
                row.cells.len()
            );
        }
    });
    assert!(g.history_text().contains("0399"));
}

/// A styled blank tail (colored erase beyond `used`) is not provably
/// redundant and must stay stored.
#[test]
fn ml3_styled_blank_tail_not_trimmed() {
    let mut g = Scrollback::new(20, 3, 100);
    g.print_ascii(b"abc");
    g.csi(&[41], &[], b'm');
    g.csi(&[0], &[], b'K');
    g.execute(b'\n');
    g.execute(b'\n');
    g.execute(b'\n');
    g.execute(b'\n');
    let row = g
        .history_position(&mut |r| r.text(0..3) == "abc")
        .and_then(|i| g.history_row_at(i as u32))
        .expect("styled history row");
    assert_eq!(row.cells.len(), 20, "styled blank tail must not trim");
    assert_eq!(row.text(0..5), "abc  ", "trailing blanks preserved");
}

/// 50,000+ rows compress to cold LZ4 chunks and round-trip losslessly
/// through the export/viewport readers. Raw captures taken before packing
/// are compared against the same windows after packing.
#[test]
fn lz4_cold_history_50k_round_trips_losslessly() {
    let mut g = Scrollback::new(100, 32, 200_000);
    ml3_feed(&mut g, 50_000, 40);

    let raw_bytes_before = g.history_accounting().raw_cells_bytes;
    assert!(raw_bytes_before > 0, "freshly sealed chunks are raw");

    let tail_before: Vec<String> = g
        .tail_lines(48_000, 16, 1 << 20)
        .expect("tail before pack")
        .lines
        .iter()
        .map(|l| l.text.clone())
        .collect();
    assert_eq!(tail_before.len(), 16, "deep tail window before pack");
    let search_before: Vec<(u64, String, bool)> = g
        .search_rows(0, 1024)
        .expect("search_rows before pack")
        .rows
        .iter()
        .map(|r| (r.global, r.text.clone(), r.wrapped))
        .collect();
    assert!(!search_before.is_empty(), "search window before pack");

    let (packed, cold, _no_win) = pack_all(&mut g);
    assert!(packed > 0, "history must pack");
    assert!(cold > 0, "pack_all must produce cold chunks");

    let acct = g.history_accounting();
    let stats = acct.to_pack_stats(packed);
    assert_eq!(stats.chunks_packed, packed);
    assert!(stats.cold_chunks > 0, "cold_chunks must be > 0: {stats:?}");
    assert_eq!(stats.cold_chunks, acct.cold_chunks);
    assert_eq!(stats.packed_chunks, acct.packed_chunks);
    assert_eq!(stats.raw_chunks, acct.raw_chunks);
    assert!(stats.cold_rows > 0, "cold_rows must be > 0");
    assert_eq!(stats.cold_rows, acct.cold_rows as usize);
    assert_eq!(
        stats.raw_rows,
        (acct.raw_live_rows + acct.raw_dead_rows) as usize
    );
    assert_eq!(stats.cold_body_bytes, acct.cold_body_bytes as usize);
    assert_eq!(stats.raw_cells_bytes, acct.raw_cells_bytes as usize);
    assert!(stats.cold_body_bytes > 0);
    assert!(
        (stats.cold_body_bytes as u64) * 2 < raw_bytes_before,
        "cold body {} must be < half of raw cells {}",
        stats.cold_body_bytes,
        raw_bytes_before
    );

    let tail_after: Vec<String> = g
        .tail_lines(48_000, 16, 1 << 20)
        .expect("tail after pack")
        .lines
        .iter()
        .map(|l| l.text.clone())
        .collect();
    assert_eq!(tail_after, tail_before, "tail_lines must round-trip cold");

    let search_after: Vec<(u64, String, bool)> = g
        .search_rows(0, 1024)
        .expect("search_rows after pack")
        .rows
        .iter()
        .map(|r| (r.global, r.text.clone(), r.wrapped))
        .collect();
    assert_eq!(
        search_after, search_before,
        "search_rows must round-trip cold"
    );

    g.scroll_view(i32::MAX);
    let mut snap = FrameSnapshot::empty(100, 32);
    g.snapshot_viewport(&mut snap);
    for r in 0..32u16 {
        let text: String = (0..100u16).map(|c| snap.cell(c, r).glyph()).collect();
        assert_eq!(
            text.trim_end(),
            ml2_line(r as usize),
            "snapshot row {r} must round-trip cold"
        );
    }
}
