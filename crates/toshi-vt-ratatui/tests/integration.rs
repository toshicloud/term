//! Deterministic `toshi-vt` replay parity and resize stress tests.
//!
//! Feeds multi-chunk ANSI/UTF-8 bursts (wide CJK, emoji, combining marks, SGR resets, rapid
//! resizes) through `ToshiVtEngine`, checks chunk-boundary replay parity, and asserts clean
//! viewport snapshots without panics or corrupted wide/continuation cells.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::hash::Hasher;
use std::hint::black_box;
use std::time::Instant;

use toshi_vt_ratatui::{
    CELL_GLYPH_INLINE_CAPACITY, CellGlyph, ToshiVtEngine, VtCell, VtDirtyRows, VtEngine,
    VtViewportSnapshot,
};

fn burst() -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(b"\x1b]2;perf parity\x07\x1b[?2004h\x1b[1;36mHeader\x1b[0m ");
    out.extend_from_slice("日本語 😀 e\u{0301} café\r\n".as_bytes());
    for index in 0..140 {
        out.extend_from_slice(b"\x1b[");
        out.extend_from_slice(match index % 4 {
            0 => b"31".as_slice(),
            1 => b"1;32".as_slice(),
            2 => b"38;5;208".as_slice(),
            _ => b"0".as_slice(),
        });
        out.extend_from_slice(b"m");
        out.extend_from_slice(
            format!("Row {index:04} 漢字テスト emoji 👨‍👩‍👧 combining a\u{0301} e\u{0301}\r\n")
                .as_bytes(),
        );
        if index % 7 == 0 {
            out.extend_from_slice(b"\x1b[0m\x1b[1;34m");
        }
        if index % 13 == 0 {
            out.extend_from_slice(b"\x1b[2K\x1b[1Gclear-line ");
        }
        if index % 17 == 0 {
            out.extend_from_slice("\x1b[31mRED\x1b[0m 重置 ".as_bytes());
        }
        if index % 29 == 0 {
            out.extend_from_slice(b"\x1b[2A\x1b[2B\x1b[K");
        }
    }
    out.extend_from_slice("\x1b[0m\x1b[?2004l尾 日本語 😀 e\u{0301}\r\n".as_bytes());
    out
}

fn feed_chunks(engine: &mut ToshiVtEngine, bytes: &[u8], pattern: &[usize]) {
    let mut at = 0usize;
    let mut step = 0usize;
    while at < bytes.len() {
        let size = pattern[step % pattern.len()].max(1);
        let end = (at + size).min(bytes.len());
        engine.feed(&bytes[at..end]);
        at = end;
        step += 1;
    }
}

fn assert_snapshot_parity(label: &str, got: &VtViewportSnapshot, expected: &VtViewportSnapshot) {
    assert_eq!(
        (got.rows, got.cols),
        (expected.rows, expected.cols),
        "{label}: size"
    );
    assert_eq!(got.cells, expected.cells, "{label}: cells");
    assert_eq!(got.cursor, expected.cursor, "{label}: cursor");
    assert_eq!(
        got.in_alt_screen, expected.in_alt_screen,
        "{label}: alt screen"
    );
    assert_eq!(got.scrollback, expected.scrollback, "{label}: scrollback");
}

fn assert_clean_cells(label: &str, snapshot: &VtViewportSnapshot) {
    assert_eq!(
        snapshot.cells.len(),
        usize::from(snapshot.rows) * usize::from(snapshot.cols),
        "{label}: cell grid size"
    );
    for row in 0..snapshot.rows {
        for col in 0..snapshot.cols {
            let cell: &VtCell = snapshot.cell(row, col).expect("cell in bounds");
            assert!(
                !cell.symbol.contains('\u{1b}') && !cell.symbol.contains('\0'),
                "{label}: control byte leaked into cell ({row},{col}): {:?}",
                cell.symbol
            );
            if cell.attrs.is_wide_continuation() {
                assert!(col > 0, "{label}: orphan continuation at col 0 row {row}");
                let prev = snapshot.cell(row, col - 1).expect("previous cell");
                assert!(
                    prev.attrs.is_wide(),
                    "{label}: continuation without a wide lead at ({row},{col})"
                );
            }
            if cell.attrs.is_wide() {
                assert!(
                    col + 1 < snapshot.cols,
                    "{label}: wide lead in last column at row {row}"
                );
                let next = snapshot.cell(row, col + 1).expect("next cell");
                assert!(
                    next.attrs.is_wide_continuation(),
                    "{label}: wide lead without continuation at ({row},{col})"
                );
            }
            if !cell.symbol.is_empty() && cell.attrs.is_wide() {
                assert!(!cell.symbol.trim().is_empty(), "{label}: blank wide glyph");
            }
        }
    }
}

#[test]
fn multi_chunk_ansi_utf8_feed_replay_parity() {
    let bytes = burst();
    let mut reference = ToshiVtEngine::new(80, 24, 200);
    reference.feed(&bytes);
    let expected = reference.snapshot_viewport();
    let expected_contents = reference.contents();
    let expected_tail = reference.tail_lines(50);
    assert_clean_cells("reference", &expected);
    assert!(
        expected_contents.contains("日本語"),
        "wide CJK missing: {expected_contents}"
    );
    assert!(
        expected_contents.contains("😀"),
        "emoji missing: {expected_contents}"
    );
    assert!(
        expected_contents.contains("e\u{0301}") || expected_contents.contains('é'),
        "combining mark missing: {expected_contents}"
    );

    for pattern in [
        &[1usize][..],
        &[2, 3, 5, 7, 11][..],
        &[3, 1, 64, 7][..],
        &[1024][..],
    ] {
        let mut engine = ToshiVtEngine::new(80, 24, 200);
        feed_chunks(&mut engine, &bytes, pattern);
        let got = engine.snapshot_viewport();
        assert_snapshot_parity(&format!("pattern {pattern:?}"), &got, &expected);
        assert_eq!(
            engine.contents(),
            expected_contents,
            "pattern {pattern:?}: contents"
        );
        assert_eq!(
            engine.tail_lines(50),
            expected_tail,
            "pattern {pattern:?}: tail lines"
        );
        assert_clean_cells(&format!("pattern {pattern:?}"), &got);
    }
}

#[test]
fn rapid_resize_with_multichunk_feed_keeps_replay_parity() {
    let bytes = burst();
    let resizes = [(80, 24), (40, 12), (120, 30), (20, 5), (90, 24), (80, 24)];
    let segment = (bytes.len() / resizes.len()).max(1);

    let mut reference = ToshiVtEngine::new(resizes[0].0, resizes[0].1, 200);
    for (index, chunk) in bytes.chunks(segment).enumerate() {
        if let Some(&(cols, rows)) = resizes.get(index) {
            reference.resize(cols, rows);
        }
        reference.feed(chunk);
    }
    if let Some(&(cols, rows)) = resizes.last() {
        reference.resize(cols, rows);
    }
    let expected = reference.snapshot_viewport();
    let expected_contents = reference.contents();

    for pattern in [&[1usize][..], &[2, 3, 5, 7, 11][..], &[17, 64, 3][..]] {
        let mut engine = ToshiVtEngine::new(resizes[0].0, resizes[0].1, 200);
        for (index, chunk) in bytes.chunks(segment).enumerate() {
            if let Some(&(cols, rows)) = resizes.get(index) {
                engine.resize(cols, rows);
            }
            feed_chunks(&mut engine, chunk, pattern);
        }
        if let Some(&(cols, rows)) = resizes.last() {
            engine.resize(cols, rows);
        }
        let got = engine.snapshot_viewport();
        assert_snapshot_parity(&format!("resize pattern {pattern:?}"), &got, &expected);
        assert_eq!(
            engine.contents(),
            expected_contents,
            "resize pattern {pattern:?}: contents"
        );
        assert_clean_cells(&format!("resize pattern {pattern:?}"), &got);
    }

    // Rapid resize churn with interleaved feed must never panic and must leave a clean grid.
    let mut churn = ToshiVtEngine::new(80, 24, 100);
    for step in 0..100u16 {
        let cols = match step % 4 {
            0 => 80,
            1 => 40,
            2 => 120,
            _ => 24,
        };
        let rows = match step % 3 {
            0 => 24,
            1 => 12,
            _ => 8,
        };
        churn.resize(cols, rows);
        churn.feed("\x1b[31m漢字 emoji 😀 e\u{0301}\x1b[0m\r\n".as_bytes());
    }
    churn.resize(80, 24);
    churn.feed("final 日本語 😀\r\n".as_bytes());
    let snap = churn.snapshot_viewport();
    assert_eq!((snap.rows, snap.cols), (24, 80));
    assert_clean_cells("resize churn", &snap);
    assert!(
        churn.contents().contains("日本語"),
        "churn contents lost wide glyphs"
    );
}

#[test]
fn wide_and_combining_glyph_cells_stay_consistent_after_clear_and_reset() {
    let mut engine = ToshiVtEngine::new(24, 4, 20);
    engine.feed("\x1b[1;31m漢字\x1b[0m e\u{0301} 😀\r\n\x1b[2Kplain\x1b[1Gx\r\n".as_bytes());
    let snap = engine.snapshot_viewport();
    assert_clean_cells("mixed glyphs", &snap);
    let row0: String = (0..snap.cols)
        .filter_map(|col| snap.cell(0, col).map(|cell| cell.symbol.as_str()))
        .collect();
    assert!(row0.contains("漢字"), "row 0: {row0:?}");
    assert!(row0.contains("😀"), "row 0: {row0:?}");
    assert!(snap.cell(0, 0).expect("cell").attrs.is_wide());
    assert!(snap.cell(0, 1).expect("cell").attrs.is_wide_continuation());
}

#[test]
fn cell_glyph_inline_storage_covers_utf8_widths_and_heap_fallback() {
    let blank = CellGlyph::default();
    assert_eq!(blank.as_str(), "");
    assert!(blank.is_inline());

    let ascii = CellGlyph::from('A');
    let two = CellGlyph::from('é');
    let three = CellGlyph::from('漢');
    let four = CellGlyph::from('😀');
    for (glyph, expected, bytes) in [
        (ascii, "A", 1usize),
        (two, "é", 2),
        (three, "漢", 3),
        (four, "😀", 4),
    ] {
        assert!(glyph.is_inline(), "{expected:?} must stay inline");
        assert!(!glyph.is_heap());
        assert_eq!(glyph.as_str(), expected);
        assert_eq!(glyph.as_str().len(), bytes);
        assert_eq!(&*glyph, expected);
        assert_eq!(glyph.to_string(), expected);
        assert_eq!(CellGlyph::from(expected), glyph);
        assert_eq!(format!("{glyph:?}"), format!("{expected:?}"));
    }

    let cluster24 = format!("é{}", "\u{0301}".repeat(11));
    assert_eq!(cluster24.len(), CELL_GLYPH_INLINE_CAPACITY);
    let inline = CellGlyph::from(cluster24.as_str());
    assert!(inline.is_inline(), "24-byte grapheme must stay inline");
    assert_eq!(inline.as_str(), cluster24);

    let cluster25 = format!("a{}", "\u{0301}".repeat(12));
    assert_eq!(cluster25.len(), CELL_GLYPH_INLINE_CAPACITY + 1);
    let heap = CellGlyph::from(cluster25.as_str());
    assert!(
        heap.is_heap(),
        "25-byte grapheme must use the heap fallback"
    );
    assert!(!heap.is_inline());
    assert_eq!(heap.as_str(), cluster25);
    assert_eq!(CellGlyph::from(cluster25.clone()), heap);
    assert_eq!(CellGlyph::from(cluster25.clone()).as_str(), cluster25);

    for glyph in [&inline, &heap] {
        let mut glyph_hash = std::collections::hash_map::DefaultHasher::new();
        std::hash::Hash::hash(glyph, &mut glyph_hash);
        let mut str_hash = std::collections::hash_map::DefaultHasher::new();
        std::hash::Hash::hash(glyph.as_str(), &mut str_hash);
        assert_eq!(
            glyph_hash.finish(),
            str_hash.finish(),
            "hash must follow as_str()"
        );
    }
}

#[test]
fn inline_and_heap_glyph_cells_keep_exact_vt_replay_parity() {
    let cluster24 = format!("é{}", "\u{0301}".repeat(11));
    let family = "👨‍👩‍👧‍👦";
    assert_eq!(cluster24.len(), CELL_GLYPH_INLINE_CAPACITY);
    assert_eq!(family.len(), CELL_GLYPH_INLINE_CAPACITY + 1);
    let line = format!("Aé漢😀 {cluster24} {family}\r\n");

    let mut reference = ToshiVtEngine::new(80, 4, 20);
    reference.feed(line.as_bytes());
    let expected = reference.snapshot_viewport();
    let expected_contents = reference.contents();
    let symbols: Vec<&str> = expected.cells.iter().map(|c| c.symbol.as_str()).collect();
    for token in ["A", "é", "漢", "😀", cluster24.as_str(), family] {
        assert!(
            symbols.contains(&token),
            "snapshot missing {token:?}: {symbols:?}"
        );
    }
    let inline_cell = expected
        .cells
        .iter()
        .find(|c| c.symbol.as_str() == cluster24)
        .expect("24-byte cluster cell");
    assert!(inline_cell.symbol.is_inline());
    let heap_cell = expected
        .cells
        .iter()
        .find(|c| c.symbol.as_str() == family)
        .expect("25-byte cluster cell");
    assert!(heap_cell.symbol.is_heap());
    assert!(heap_cell.attrs.is_wide());
    assert_clean_cells("inline/heap reference", &expected);

    for pattern in [&[1usize][..], &[2, 3, 5, 7, 11][..], &[17, 64, 3][..]] {
        let mut engine = ToshiVtEngine::new(80, 4, 20);
        feed_chunks(&mut engine, line.as_bytes(), pattern);
        let got = engine.snapshot_viewport();
        assert_snapshot_parity(&format!("glyph pattern {pattern:?}"), &got, &expected);
        assert_eq!(
            engine.contents(),
            expected_contents,
            "glyph pattern {pattern:?}: contents"
        );
        assert_clean_cells(&format!("glyph pattern {pattern:?}"), &got);
    }
}

#[test]
#[ignore = "timing probe; run with --ignored --nocapture for CellGlyph snapshot timings"]
fn snapshot_viewport_timing_probe() {
    let mut engine = ToshiVtEngine::new(120, 40, 200);
    let line = "Row 0000 漢字テスト emoji 👨‍👩‍👧 combining a\u{0301} e\u{0301}\r\n".repeat(40);
    engine.feed(line.as_bytes());
    let (cols, rows) = engine.size();
    let snap = engine.snapshot_viewport();
    assert_eq!(snap.cells.len(), usize::from(cols) * usize::from(rows));
    let iterations = 300usize;
    let started = Instant::now();
    for _ in 0..iterations {
        let snapshot = black_box(engine.snapshot_viewport());
        black_box(snapshot.cells.len());
    }
    let elapsed = started.elapsed();
    let total_ms = elapsed.as_secs_f64() * 1000.0;
    eprintln!(
        "perf_parity toshi_vt_ratatui snapshot_viewport: {cols}x{rows} x{iterations} in {total_ms:.3} ms ({:.3} ms/call)",
        total_ms / iterations as f64
    );
}

#[test]
fn snapshot_viewport_dirty_rows_and_full_parity() {
    fn fresh_snapshot(bytes: &[u8], cols: u16, rows: u16) -> VtViewportSnapshot {
        let mut ref_engine = ToshiVtEngine::new(cols, rows, 200);
        ref_engine.feed(bytes);
        ref_engine.snapshot_viewport()
    }

    let (cols, rows) = (40u16, 6u16);
    let mut engine = ToshiVtEngine::new(cols, rows, 200);
    let mut stream = Vec::new();
    let initial = concat!(
        "row0 ascii hello\r\n",
        "row1 emoji \u{1F468}\u{200D}\u{1F469}\u{200D}\u{1F467} e\u{0301}\r\n",
        "row2 CJK 漢字テスト\r\n",
        "row3 plain text\r\n",
        "row4 more text\r\n",
        "row5 bottom"
    );
    stream.extend_from_slice(initial.as_bytes());
    engine.feed(initial.as_bytes());

    // First snapshot is always `All`.
    let s1 = engine.snapshot_viewport();
    assert_eq!(s1.dirty, VtDirtyRows::All);
    assert_snapshot_parity("initial", &s1, &fresh_snapshot(&stream, cols, rows));

    // Unchanged snapshot reports `None`.
    let s2 = engine.snapshot_viewport();
    assert_eq!(s2.dirty, VtDirtyRows::None);
    assert_snapshot_parity("unchanged", &s2, &s1);

    // Single-row ASCII update reports only that row.
    let upd_row3 = b"\x1b[4;1Hrow3 updated!";
    stream.extend_from_slice(upd_row3);
    engine.feed(upd_row3);
    let s3 = engine.snapshot_viewport();
    assert_eq!(s3.dirty, VtDirtyRows::Rows(vec![3]));
    assert_snapshot_parity(
        "single-row ascii",
        &s3,
        &fresh_snapshot(&stream, cols, rows),
    );

    // Repeating with no changes returns `None`.
    assert_eq!(engine.snapshot_viewport().dirty, VtDirtyRows::None);

    // Single-row update touching a multi-codepoint grapheme cluster reports only that row.
    let upd_grapheme = "\x1b[2;12Ha\u{0301}b\u{0302}".as_bytes();
    stream.extend_from_slice(upd_grapheme);
    engine.feed(upd_grapheme);
    let s4 = engine.snapshot_viewport();
    assert_eq!(s4.dirty, VtDirtyRows::Rows(vec![1]));
    assert_snapshot_parity(
        "single-row grapheme",
        &s4,
        &fresh_snapshot(&stream, cols, rows),
    );

    // Replacing a grapheme with plain ASCII clears the grapheme and reports only that row.
    let clear_grapheme = b"\x1b[2;12HXY";
    stream.extend_from_slice(clear_grapheme);
    engine.feed(clear_grapheme);
    let s5 = engine.snapshot_viewport();
    assert_eq!(s5.dirty, VtDirtyRows::Rows(vec![1]));
    assert_snapshot_parity("clear grapheme", &s5, &fresh_snapshot(&stream, cols, rows));

    // Updating every row collapses to `All`.
    let upd_all = b"\x1b[1;1H0\x1b[2;1H1\x1b[3;1H2\x1b[4;1H3\x1b[5;1H4\x1b[6;1H5";
    stream.extend_from_slice(upd_all);
    engine.feed(upd_all);
    let s_all = engine.snapshot_viewport();
    assert_eq!(s_all.dirty, VtDirtyRows::All);
    assert_snapshot_parity(
        "all rows dirty",
        &s_all,
        &fresh_snapshot(&stream, cols, rows),
    );

    // Alt-screen enter -> `All`, unchanged -> `None`, exit -> `All`.
    let enter_alt = b"\x1b[?1049hALT";
    stream.extend_from_slice(enter_alt);
    engine.feed(enter_alt);
    let s_alt = engine.snapshot_viewport();
    assert!(s_alt.in_alt_screen);
    assert_eq!(s_alt.dirty, VtDirtyRows::All);
    assert_snapshot_parity("alt enter", &s_alt, &fresh_snapshot(&stream, cols, rows));
    assert_eq!(engine.snapshot_viewport().dirty, VtDirtyRows::None);

    let leave_alt = b"\x1b[?1049l";
    stream.extend_from_slice(leave_alt);
    engine.feed(leave_alt);
    let s_main = engine.snapshot_viewport();
    assert!(!s_main.in_alt_screen);
    assert_eq!(s_main.dirty, VtDirtyRows::All);
    assert_snapshot_parity("alt leave", &s_main, &fresh_snapshot(&stream, cols, rows));

    // Scrollback offset change -> `All`.
    engine.feed(b"\r\n\r\n\r\n\r\n");
    let _ = engine.snapshot_viewport();
    engine.set_scrollback(2);
    let s_scroll = engine.snapshot_viewport();
    assert_eq!(s_scroll.scrollback, 2);
    assert_eq!(s_scroll.dirty, VtDirtyRows::All);
    engine.set_scrollback(0);
    let s_bottom = engine.snapshot_viewport();
    assert_eq!(s_bottom.scrollback, 0);
    assert_eq!(s_bottom.dirty, VtDirtyRows::All);

    // Resize -> `All`, subsequent unchanged -> `None`.
    engine.resize(50, 8);
    let s_resize = engine.snapshot_viewport();
    assert_eq!((s_resize.cols, s_resize.rows), (50, 8));
    assert_eq!(s_resize.dirty, VtDirtyRows::All);
    assert_eq!(engine.snapshot_viewport().dirty, VtDirtyRows::None);
}

#[test]
fn widget_module_is_publicly_accessible() {
    let engine = ToshiVtEngine::new(4, 2, 10);
    let snap = engine.snapshot_viewport();
    let widget = toshi_vt_ratatui::widget::SnapshotWidget::new(&snap);
    assert_eq!((widget.snapshot().cols, widget.snapshot().rows), (4, 2));
}
