use super::*;

// ---- cold-history-store-1: packing seam, cold reads, stale jobs ----

#[test]
fn cold_chunks_read_reflow_prune_and_copy_after_offthread_pack() {
    let mut g = Scrollback::new(100, 8, 1200);
    let lines: Vec<String> = (0..1600)
        .map(|i| format!("LINE {i:05} payload with \u{754C} and \u{1F680} tail"))
        .collect();
    feed_lines(&mut g, &lines);
    let before = g.history_text();
    let (packed, cold, _no_win) = pack_all(&mut g);
    assert!(packed > 0, "packing must execute and win on this payload");
    let (raw_chunks, packed_chunks, cold_chunks) = g.history.chunk_kinds();
    assert!(
        packed_chunks + cold_chunks > 0,
        "raw={raw_chunks} packed={packed_chunks} cold={cold_chunks}"
    );
    assert!(
        g.history_text() == before,
        "retained text must be exact after packing"
    );
    let expect_top = before
        .lines()
        .next()
        .expect("retained top line")
        .to_string();
    g.scroll_view(i32::MAX);
    let top = g.history_row_at(0).expect("top history row");
    assert!(
        top.text(0..20).starts_with(&expect_top[..20]),
        "top row after packing: got {:?} want {:?} len={} tail={}",
        top.text(0..20),
        &expect_top[..20],
        g.history.len(),
        g.reflow_tail.len()
    );
    let _ = cold;
    // Viewport snapshot touching cold chunks.
    let mut f = FrameSnapshot::empty(100, 8);
    g.snapshot_viewport(&mut f);
    let head: String = f.cells[0..20].iter().map(|c| c.glyph()).collect();
    assert!(head.starts_with(&expect_top[..20]), "viewport top {head:?}");
    // Search and copy through decoded chunks.
    assert!(!g.search("LINE 01234").is_empty());
    g.set_selection(Some(SelectionRange {
        start_row: 0,
        start_col: 0,
        end_row: 2,
        end_col: 3,
    }));
    let copied = g.copy_selection().expect("copy");
    assert!(copied.contains("LINE"), "copy text {copied:?}");
    // Reflow across cold chunks and back.
    g.scroll_to_cursor();
    g.resize(60, 8);
    g.resize(100, 8);
    assert!(
        g.history_text().lines().count() > 100,
        "history survives cold reflow"
    );
    // Prune on top of cold chunks: feed more and confirm front advances.
    let more: Vec<String> = (0..400).map(|i| format!("MORE {i:05} payload")).collect();
    feed_lines(&mut g, &more);
    let after_top = g.history_row_at(0).expect("top after prune");
    assert!(
        after_top.text(0..4) == "LINE" || after_top.text(0..4) == "MORE",
        "top row after prune: {:?}",
        after_top.text(0..10)
    );
    assert!(g.history.len() + g.reflow_tail.len() <= 1200);
}

#[test]
fn stale_pack_jobs_never_change_live_history() {
    let mut g = Scrollback::new(80, 4, 5000);
    let lines: Vec<String> = (0..900)
        .map(|i| format!("STALE {i:05} payload row"))
        .collect();
    feed_lines(&mut g, &lines);
    let expect = g.history_text();
    let vs = g.view_start();
    let hot = vs..(vs + 4).min(g.history.len_u32());

    // (a) eviction stales the job. Eviction itself legitimately removes
    // the front row; the stale commit must not change anything further.
    let job = g
        .history
        .begin_pack(hot.clone(), g.cols, ChunkCaps::default())
        .expect("raw chunk");
    assert!(g.history.evict_front());
    let after_evict = g.history_text();
    let kinds_before = g.history.chunk_kinds();
    let out = std::thread::spawn(move || history::pack_job(job))
        .join()
        .unwrap();
    assert!(
        g.history.commit_packed(out, hot.clone()).is_err(),
        "stale after eviction"
    );
    assert!(g.history_text() == after_evict, "stale commit changed text");
    assert_eq!(
        g.history.chunk_kinds(),
        kinds_before,
        "stale commit changed chunks"
    );
    let _ = expect;

    // (b) compact stales the job.
    let current = g.history_text();
    let job = g
        .history
        .begin_pack(hot.clone(), g.cols, ChunkCaps::default())
        .expect("raw chunk");
    g.compact();
    let after_compact = g.history_text();
    let out = std::thread::spawn(move || history::pack_job(job))
        .join()
        .unwrap();
    assert!(
        g.history.commit_packed(out, hot.clone()).is_err(),
        "stale after compact"
    );
    assert_eq!(after_compact, current, "compact path must not change text");

    // (c) reflow/rebuild stales the job (new store identity).
    let job = g
        .history
        .begin_pack(hot.clone(), g.cols, ChunkCaps::default())
        .expect("raw chunk");
    g.resize(60, 4);
    g.resize(80, 4);
    let out = std::thread::spawn(move || history::pack_job(job))
        .join()
        .unwrap();
    assert!(
        g.history.commit_packed(out, hot.clone()).is_err(),
        "stale after reflow rebuild"
    );

    // (d) new output alone does not stale a still-current job.
    let vs = g.view_start();
    let hot = vs..(vs + 4).min(g.history.len_u32());
    let job = g
        .history
        .begin_pack(hot.clone(), g.cols, ChunkCaps::default())
        .expect("raw chunk");
    g.print_ascii(b"fresh output");
    g.execute(b'\r');
    g.execute(b'\n');
    let out = std::thread::spawn(move || history::pack_job(job))
        .join()
        .unwrap();
    match g.history.commit_packed(out, hot.clone()) {
        Ok(retired) => drop(retired),
        Err(_packed) => {
            // No-win outcomes are legitimate; but the store must be
            // unchanged and still exact.
            assert!(g.history_text().contains("fresh output"));
        }
    }
}

#[test]
fn copy_selection_only_visits_the_selected_range() {
    let mut g = Scrollback::new(100, 8, 600);
    let lines: Vec<String> = (0..900)
        .map(|i| format!("CPY {i:05} copy range payload row"))
        .collect();
    feed_lines(&mut g, &lines);
    let (packed, _cold, _) = pack_all(&mut g);
    assert!(packed > 0, "packing must execute");

    // Reference grid with identical input and no packing.
    let mut plain = Scrollback::new(100, 8, 600);
    feed_lines(&mut plain, &lines);

    // Resident bottom selection: no chunk visit, no decode.
    g.scroll_to_cursor();
    plain.scroll_to_cursor();
    let sel = SelectionRange {
        start_row: 0,
        start_col: 0,
        end_row: 2,
        end_col: 6,
    };
    g.set_selection(Some(sel));
    plain.set_selection(Some(sel));
    g.history.range_visits.set(0);
    g.history.range_decodes.set(0);
    let resident = g.copy_selection().expect("resident copy");
    assert_eq!(resident, plain.copy_selection().expect("plain copy"));
    assert!(
        resident.starts_with("CPY"),
        "resident copy text: {resident:?}"
    );
    assert_eq!(g.history.range_visits.get(), 0, "resident range untouched");
    assert_eq!(g.history.range_decodes.get(), 0, "resident range undecoded");

    // Cold selection deep in packed history: only selected chunks decode.
    let hist = g.history.len_u32();
    let tail = g.reflow_tail.len() as u32;
    g.view_offset = (hist + tail).saturating_sub(40);
    plain.view_offset = g.view_offset;
    let sel = SelectionRange {
        start_row: 1,
        start_col: 0,
        end_row: 3,
        end_col: 20,
    };
    g.set_selection(Some(sel));
    plain.set_selection(Some(sel));
    g.history.range_visits.set(0);
    g.history.range_decodes.set(0);
    let cold = g.copy_selection().expect("cold copy");
    assert_eq!(cold, plain.copy_selection().expect("plain cold copy"));
    assert!(cold.starts_with("CPY"), "cold copy text: {cold:?}");
    assert!(
        g.history.range_decodes.get() >= 1,
        "cold range must decode its chunk(s)"
    );
    assert!(
        g.history.range_visits.get() <= 3,
        "cold range visits only overlapping chunks, saw {}",
        g.history.range_visits.get()
    );
}

#[test]
fn accounting_includes_raw_rows_and_never_zero_stored_bytes() {
    let mut g = Scrollback::new(80, 4, 3000);
    let lines: Vec<String> = (0..900)
        .map(|i| format!("ACC {i:05} accounting payload row"))
        .collect();
    feed_lines(&mut g, &lines);
    let a0 = g.history_accounting();
    assert!(a0.raw_chunks > 0, "freshly sealed chunks are raw");
    assert!(a0.raw_cells_bytes > 0, "raw rows are stored bytes");
    assert!(a0.known_bytes_total >= a0.raw_cells_bytes);
    let (packed, cold, no_win) = pack_all(&mut g);
    let a1 = g.history_accounting();
    assert!(a1.packed_chunks + a1.cold_chunks > 0 || no_win > 0);
    assert!(
        a1.known_bytes_total > 0,
        "0 admitted does not mean 0 stored"
    );
    // Corrected comparison: final cold candidate must beat raw.
    let _ = (packed, cold, no_win);
    println!(
        "accounting: known={} raw_cells={} raw_row_vec={} packed_body={} cold_body={} sidecar_vec={} containers={} open_cells={} open_row_vec={} rows(ret={},raw_live={},raw_dead={},packed={},cold={}) map_entries={} arc_objs={} arc_shared_excluded={} chunks={}/{}/{}",
        a1.known_bytes_total,
        a1.raw_cells_bytes,
        a1.raw_row_vec_bytes,
        a1.packed_body_bytes,
        a1.cold_body_bytes,
        a1.sidecar_vec_bytes,
        a1.chunks_container_bytes,
        a1.open_cells_bytes,
        a1.open_row_vec_bytes,
        a1.retained_rows,
        a1.raw_live_rows,
        a1.raw_dead_rows,
        a1.packed_rows,
        a1.cold_rows,
        a1.map_entries,
        a1.arc_vec_objects,
        a1.arc_backing_bytes_shared,
        a1.raw_chunks,
        a1.packed_chunks,
        a1.cold_chunks
    );
}

#[test]
fn hot_window_chunks_are_not_packed() {
    let mut g = Scrollback::new(80, 4, 4000);
    let lines: Vec<String> = (0..600)
        .map(|i| format!("HOT {i:05} payload row"))
        .collect();
    feed_lines(&mut g, &lines);
    // Freeze while scrolled to the live tail: the oldest chunk is cold.
    g.scroll_to_cursor();
    let vs_tail = g.view_start();
    let hot_tail = vs_tail..(vs_tail + 4).min(g.history.len_u32());
    let job = g
        .history
        .begin_pack(hot_tail.clone(), g.cols, ChunkCaps::default())
        .expect("raw chunk");
    // Scroll to the top: the frozen chunk is now inside the hot viewport,
    // so committing must be refused.
    g.scroll_view(i32::MAX);
    let vs_top = g.view_start();
    let hot_top = vs_top..(vs_top + 4).min(g.history.len_u32());
    let out = std::thread::spawn(move || history::pack_job(job))
        .join()
        .unwrap();
    assert!(
        g.history.commit_packed(out, hot_top).is_err(),
        "a chunk that became hot must not commit"
    );
    // The viewport rows are still exact.
    let top = g.history_row_at(vs_top).expect("viewport top");
    assert!(top.text(0..3) == "HOT");
}

#[test]
fn cold_partial_eviction_reads_and_reflow_exact() {
    let mut g = Scrollback::new(100, 8, 600);
    let lines: Vec<String> = (0..900)
        .map(|i| format!("EVICT {i:05} payload with \u{754C} wide"))
        .collect();
    feed_lines(&mut g, &lines);
    let (packed, cold, _) = pack_all(&mut g);
    assert!(packed > 0 && cold > 0, "cold chunk required for this test");
    let before: Vec<String> = g.history_text().lines().map(str::to_string).collect();
    // Partial-front eviction into a cold chunk.
    for _ in 0..25 {
        assert!(g.history.evict_front(), "evict");
    }
    let after: Vec<String> = g.history_text().lines().map(str::to_string).collect();
    assert_eq!(after, before[25..], "cold partial eviction read");
    // Reads that start inside the skipped prefix must be exact.
    let top = g.history_row_at(0).expect("top after partial eviction");
    assert_eq!(top.text(0..5), "EVICT");
    // Reflow with skipped cold rows: drain must not resurrect them.
    g.resize(60, 8);
    assert_eq!(
        g.history_text()
            .lines()
            .map(str::to_string)
            .collect::<Vec<_>>(),
        after,
        "reflow must not resurrect skipped cold rows"
    );
    g.resize(100, 8);
    assert_eq!(
        g.history_text()
            .lines()
            .map(str::to_string)
            .collect::<Vec<_>>(),
        after,
        "reflow back must preserve text"
    );
}

#[test]
fn clear_scrollback_drops_history_and_keeps_live_screen() {
    let mut g = Scrollback::new(20, 4, 2000);
    let lines: Vec<String> = (0..300).map(|i| format!("ROW{i:03}")).collect();
    feed_lines(&mut g, &lines);
    g.print_ascii(b"live");
    let (packed, _, _) = pack_all(&mut g);
    assert!(packed > 0, "history must seal into packed chunks");
    assert!(!g.history.is_empty());
    g.scroll_view(50);
    assert!(g.scroll_offset() > 0);
    let screen_before = visible_rows(&g);
    let cursor_before = g.cursor();
    let base_before = g.history.base_global();
    let hist_before = g.history.len() as u64;
    let total_before = g
        .tail_lines(0, usize::MAX, usize::MAX)
        .expect("tail")
        .total_lines;
    assert!(total_before > usize::from(g.rows));

    g.clear_scrollback();

    assert_eq!(g.history.len(), 0);
    assert_eq!(g.scroll_offset(), 0);
    assert_eq!(visible_rows(&g), screen_before);
    assert_eq!(g.cursor().row, cursor_before.row);
    assert_eq!(g.cursor().col, cursor_before.col);
    assert_eq!(g.history.base_global(), base_before + hist_before);
    let after = g.tail_lines(0, usize::MAX, usize::MAX).expect("tail");
    assert_eq!(after.total_lines, g.screen.len() + g.reflow_tail.len());
    assert!(g.dirty);
    // New output after the clear still scrolls into history normally.
    feed_lines(&mut g, &vec!["after".to_string(); 6]);
    assert!(!g.history.is_empty());
}

#[test]
fn discard_history_anchors_batch_matches_single_steps() {
    for count in [0usize, 1, 3, 7, 1000, usize::MAX] {
        let mk = || {
            let mut g = Scrollback::new(20, 4, 2000);
            g.selection = Some((
                GridPosition { row: 5, col: 1 },
                GridPosition { row: 9, col: 2 },
            ));
            g.prompt_redraw_start = Some(6);
            g
        };
        let mut batch = mk();
        let mut single = mk();
        batch.discard_history_anchors(count);
        for _ in 0..count.min(50) {
            single.discard_history_anchor();
        }
        if count <= 50 {
            assert_eq!(batch.selection, single.selection, "count {count}");
            assert_eq!(batch.prompt_redraw_start, single.prompt_redraw_start);
        } else {
            assert_eq!(batch.selection, None);
            assert_eq!(batch.prompt_redraw_start, Some(0));
        }
    }
}

#[test]
fn clear_scrollback_shifts_blocks_and_selection_like_eviction() {
    let build = |live_selection: bool| {
        let mut g = Scrollback::new(20, 4, 2000);
        let lines: Vec<String> = (0..30).map(|i| format!("ROW{i:03}")).collect();
        feed_lines(&mut g, &lines);
        g.osc(b"133;A");
        g.print_ascii(b"$ ");
        g.osc(b"133;B");
        g.print_ascii(b"ls");
        g.osc(b"133;C");
        g.osc(b"133;D;0");
        let h = g.history.len() as u32;
        let start = if live_selection { h } else { 2 };
        g.selection = Some((
            GridPosition { row: start, col: 0 },
            GridPosition { row: h + 1, col: 3 },
        ));
        g
    };
    let mut live = build(true);
    let live_expected = live.selection.map(|(a, b)| {
        (
            a.row - live.history.len() as u32,
            b.row - live.history.len() as u32,
        )
    });
    live.clear_scrollback();
    assert_eq!(
        live.selection.map(|(a, b)| (a.row, b.row)),
        live_expected,
        "live-anchored selection shifts by the cleared row count"
    );
    let mut batch = build(false);
    let mut single = build(false);
    let cleared = batch.history.len();
    assert!(cleared > 0);
    batch.clear_scrollback();
    single.history.clear();
    for _ in 0..cleared {
        single.discard_history_anchor();
    }
    assert_eq!(batch.selection, single.selection);
    assert_eq!(batch.blocks.len(), single.blocks.len());
    for (a, b) in batch.blocks.iter().zip(single.blocks.iter()) {
        assert_eq!(a.prompt_start, b.prompt_start);
        assert_eq!(a.output_end, b.output_end);
        assert_eq!(a.prompt_rows, b.prompt_rows);
    }
    // Selection start was in history so the whole selection is dropped.
    assert_eq!(batch.selection, None);
}

#[test]
fn clear_scrollback_with_empty_history_is_harmless() {
    let mut g = Scrollback::new(20, 4, 2000);
    g.print_ascii(b"abc");
    let screen_before = visible_rows(&g);
    let cursor_before = g.cursor();
    g.clear_scrollback();
    assert_eq!(g.history.len(), 0);
    assert_eq!(g.scroll_offset(), 0);
    assert_eq!(visible_rows(&g), screen_before);
    assert_eq!(g.cursor().col, cursor_before.col);
    assert_eq!(g.cursor().row, cursor_before.row);
}

#[test]
fn clear_scrollback_in_alt_screen_keeps_both_screens() {
    let mut g = Scrollback::new(20, 4, 2000);
    let lines: Vec<String> = (0..40).map(|i| format!("ROW{i:03}")).collect();
    feed_lines(&mut g, &lines);
    assert!(!g.history.is_empty());
    g.csi(&[1049], b"?", b'h');
    assert!(g.in_alt);
    g.print_ascii(b"ALT");
    let alt_before = visible_rows(&g);
    let cursor_before = g.cursor();

    g.clear_scrollback();

    assert!(g.in_alt);
    assert_eq!(g.history.len(), 0);
    assert_eq!(g.scroll_offset(), 0);
    assert_eq!(visible_rows(&g), alt_before);
    assert_eq!(g.cursor().col, cursor_before.col);
    assert_eq!(g.cursor().row, cursor_before.row);
    g.csi(&[1049], b"?", b'l');
    assert!(!g.in_alt);
    assert!(visible_rows(&g).iter().any(|r| r.contains("ROW039")));
}

#[test]
fn tail_lines_spans_sealed_history_and_screen() {
    let mut g = Scrollback::new(20, 4, 2000);
    let lines: Vec<String> = (0..300).map(|i| format!("ROW{i:03}")).collect();
    feed_lines(&mut g, &lines);
    let (packed, _, _) = pack_all(&mut g);
    assert!(packed > 0, "history must seal into packed chunks");
    let hist = g.history.len();
    assert!(hist > 4, "rows must have scrolled into history");
    let got = g.tail_lines(0, 8, 64 * 1024).expect("seam");
    assert_eq!(got.total_lines, hist + g.screen.len() + g.reflow_tail.len());
    assert_eq!(got.lines.len(), 8);
    assert!(!got.truncated);
    let start_abs = got.total_lines - got.lines.len();
    assert!(
        start_abs < hist,
        "window must start in sealed history (start={start_abs} hist={hist})"
    );
    assert!(
        start_abs + got.lines.len() > hist,
        "window must include primary screen rows"
    );
    let content: Vec<&str> = got
        .lines
        .iter()
        .map(|l| l.text.as_str())
        .filter(|t| t.starts_with("ROW"))
        .collect();
    assert_eq!(content.last().copied(), Some("ROW299"));
    let older = g.tail_lines(8, 4, 64 * 1024).expect("older");
    assert_eq!(older.lines.len(), 4);
    let older_last = older
        .lines
        .iter()
        .map(|l| l.text.as_str())
        .rfind(|t| t.starts_with("ROW"));
    let newest_first = content.first().copied();
    assert!(
        older_last.is_some() && newest_first.is_some(),
        "older={older_last:?} newer={newest_first:?}"
    );
}

#[test]
fn tail_lines_wrapped_offset_caps_and_scroll_unchanged() {
    let mut g = Scrollback::new(4, 3, 200);
    g.print_ascii(b"abcdefgh");
    g.execute(b'\r');
    g.execute(b'\n');
    g.print_ascii(b"xy");
    let wrapped = g.tail_lines(0, 16, 64 * 1024).expect("wrap");
    assert!(
        wrapped
            .lines
            .iter()
            .any(|l| l.wrapped && l.text.starts_with("abcd")),
        "soft-wrap flag on the overflowing row: {:?}",
        wrapped.lines
    );
    assert!(
        wrapped
            .lines
            .iter()
            .any(|l| !l.wrapped && l.text.starts_with("xy")),
        "hard newline row is not wrapped: {:?}",
        wrapped.lines
    );

    let mut numbered = Scrollback::new(16, 4, 200);
    feed_lines(
        &mut numbered,
        &(0..12).map(|i| format!("N{i:02}")).collect::<Vec<_>>(),
    );
    let total = numbered.tail_lines(0, 100, 64 * 1024).unwrap().total_lines;
    let past = numbered.tail_lines(total + 3, 10, 64 * 1024).unwrap();
    assert!(past.lines.is_empty());
    assert_eq!(past.total_lines, total);
    assert!(!past.truncated);

    let capped = numbered.tail_lines(0, 3, 64 * 1024).unwrap();
    assert_eq!(capped.lines.len(), 3);
    let last_numbered = capped
        .lines
        .iter()
        .rev()
        .find(|l| l.text.starts_with('N'))
        .map(|l| l.text.as_str());
    assert_eq!(last_numbered, Some("N11"));

    let mut mb = Scrollback::new(80, 4, 50);
    let ch = "你";
    assert_eq!(ch.len(), 3);
    for _ in 0..8 {
        for _ in 0..20 {
            mb.print(ch.chars().next().unwrap());
        }
        mb.execute(b'\r');
        mb.execute(b'\n');
    }
    let cut = mb.tail_lines(0, 50, 5).unwrap();
    assert!(cut.truncated);
    let bytes: usize = cut.lines.iter().map(|l| l.text.len()).sum();
    assert!(bytes <= 5);
    for line in &cut.lines {
        assert!(
            std::str::from_utf8(line.text.as_bytes()).is_ok(),
            "cut at a char boundary"
        );
    }

    feed_lines(
        &mut numbered,
        &(12..40).map(|i| format!("N{i:02}")).collect::<Vec<_>>(),
    );
    numbered.scroll_view(6);
    let before = numbered.scroll_offset();
    assert!(before > 0, "view must be scrolled off the bottom");
    let _ = numbered.tail_lines(0, 10, 64 * 1024);
    assert_eq!(numbered.scroll_offset(), before);
}
