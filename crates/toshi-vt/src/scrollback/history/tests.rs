use super::*;
use crate::{Attr, Cell, Rgb};

fn small_row(seed: u32, cols: usize) -> Row {
    let mut r = Row::new(cols, Cell::EMPTY);
    for (i, c) in r.cells.iter_mut().enumerate() {
        c.ch = (b'a' as u32) + ((seed + i as u32) % 26);
        c.fg = Rgb(0x02000000);
        c.bg = Rgb(0x03000000);
        c.attrs = Attr(0);
    }
    r.used = cols;
    r.invalidate_padding_color(Cell::EMPTY);
    r
}

fn commit_or_panic(
    store: &mut HistoryStore,
    packed: Packed,
    hot: std::ops::Range<u32>,
) -> Arc<Vec<Row>> {
    match store.commit_packed(packed, hot) {
        Ok(Some(arc)) => arc,
        Ok(None) => panic!("commit returned no retired backing"),
        Err(_) => panic!("commit rejected"),
    }
}

#[test]
fn extraction_shares_backing_and_retires_after_commit() {
    let caps = ChunkCaps::default();
    let mut store = HistoryStore::new(1000, 8, caps);
    for i in 0..300u32 {
        store.push(small_row(i, 8));
    }
    let serial = store.debug_first_raw_serial().expect("raw chunk");
    let arc = store.debug_raw_arc(serial).expect("raw arc");
    let before = Arc::strong_count(&arc);
    let job = store.begin_pack(0..0u32, 8, caps).expect("job");
    // Extraction shares the backing: exactly one new reference, no row or
    // map traversal and no copy.
    assert_eq!(Arc::strong_count(&arc), before + 1, "extraction must share");
    assert!(Arc::ptr_eq(&job.raw, &arc));
    let out = pack_job(job);
    let retired = commit_or_panic(&mut store, out, 0..0u32);
    assert!(Arc::ptr_eq(&retired, &arc));
    drop(retired);
    assert_eq!(Arc::strong_count(&arc), 1);
}

#[test]
fn cold_can_win_when_intermediate_packed_cannot() {
    let caps = ChunkCaps::default();
    let mut rows = Vec::new();
    for i in 0..260u32 {
        let mut r = Row::new(256, Cell::EMPTY);
        for (j, c) in r.cells.iter_mut().enumerate() {
            c.ch = (b'a' as u32) + (j as u32 % 26);
            c.fg = Rgb(0x0001_0000 + i * 256 + j as u32);
            c.bg = Rgb(0x0010_0000 + i * 256 + j as u32);
            c.attrs = Attr(Attr::TRUECOLOR_FG | Attr::TRUECOLOR_BG);
        }
        r.used = 256;
        r.invalidate_padding_color(Cell::EMPTY);
        rows.push(r);
    }
    let mut store = HistoryStore::new(2000, 256, caps);
    for r in rows {
        store.push(r);
    }
    let serial = store.debug_first_raw_serial().expect("raw chunk");
    let arc = store.debug_raw_arc(serial).expect("raw arc");
    let live: &[Row] = &arc;
    let packed = chunk::encode_chunk(live, 256, caps).expect("chunk encodes");
    let raw_known: u64 = live.iter().map(chunk::row_cells_bytes).sum();
    let packed_known = packed.known_storage().known_bytes();
    assert!(
        packed_known >= raw_known,
        "precondition: packed ({packed_known}) must not beat raw ({raw_known})"
    );
    let hot = 0..0u32;
    let job = store.begin_pack(hot.clone(), 256, caps).expect("job");
    let out = pack_job(job);
    assert!(
        matches!(out.outcome, PackOutcome::Cold { .. }),
        "final cold representation must still be admitted"
    );
    assert!(store.commit_packed(out, hot).is_ok());
}

#[test]
fn stale_no_win_result_has_no_effect() {
    let caps = ChunkCaps::default();
    let mut store = HistoryStore::new(1000, 8, caps);
    for i in 0..300u32 {
        store.push(small_row(i, 8));
    }
    let job = store.begin_pack(0..0u32, 8, caps).expect("job");
    let serial = job.serial;
    let arc_before = store.debug_raw_arc(serial).expect("raw arc");
    let stale = Packed {
        id: PackId {
            store_id: job.store_id,
            serial: job.serial,
            epoch: job.epoch.wrapping_add(1),
            rows: 1,
        },
        outcome: PackOutcome::Raw,
        text: None,
    };
    assert!(store.commit_packed(stale, 0..0u32).is_err());
    assert!(Arc::ptr_eq(
        &store.debug_raw_arc(serial).unwrap(),
        &arc_before
    ));
    // The in-flight marker is cleared by the resolution, so the chunk can
    // be offered again.
    assert!(store.begin_pack(0..0u32, 8, caps).is_some());
}

#[test]
fn oversize_chunk_is_refused_from_cached_seal_metadata() {
    let caps = ChunkCaps::default();
    let mut store = HistoryStore::new(1000, 8, caps);
    let mut big = Row::new(15_000, Cell::EMPTY);
    for (i, c) in big.cells.iter_mut().enumerate() {
        c.ch = (b'A' as u32) + (i as u32 % 26);
    }
    big.used = 15_000;
    big.invalidate_padding_color(Cell::EMPTY);
    store.push(big);
    store.push(small_row(0, 8)); // seals the big row as its own chunk
    let serial = store.debug_first_raw_serial().expect("raw chunk");
    let arc_before = store.debug_raw_arc(serial).expect("raw arc");
    assert!(
        store.begin_pack(0..0u32, 8, caps).is_none(),
        "oversize chunk must be refused from cached metadata"
    );
    assert!(Arc::ptr_eq(
        &store.debug_raw_arc(serial).unwrap(),
        &arc_before
    ));
}

#[test]
fn current_no_win_marks_unpackable_without_touching_content() {
    // Blob planning passes (hint true) but the encoder's temp charge cap
    // is too small: packing proves no-win at run time and marks the chunk.
    let caps = ChunkCaps {
        max_rows: 4,
        max_temp_bytes: 64,
        ..ChunkCaps::default()
    };
    let mut store = HistoryStore::new(1000, 8, caps);
    for i in 0..8u32 {
        store.push(small_row(i, 8));
    }
    store.compact(); // seals the open tail into a chunk
    let serial = store.debug_first_raw_serial().expect("raw chunk");
    let arc_before = store.debug_raw_arc(serial).expect("raw arc");
    let job = store.begin_pack(0..0u32, 8, caps).expect("job");
    assert_eq!(job.serial, serial);
    let out = pack_job(job);
    assert!(matches!(out.outcome, PackOutcome::Raw), "temp cap refuses");
    assert!(store.commit_packed(out, 0..0u32).is_err());
    assert!(Arc::ptr_eq(
        &store.debug_raw_arc(serial).unwrap(),
        &arc_before
    ));
    assert!(store.begin_pack(0..0u32, 8, caps).is_none());
}

#[test]
fn bounded_scan_is_finite_and_restarts_on_new_history() {
    let caps = ChunkCaps::default();
    let mut store = HistoryStore::new(5000, 8, caps);
    for i in 0..2000u32 {
        store.push(small_row(i, 8));
    }
    // The first chunk is inside the hot range, so a one-chunk budget
    // pauses before an eligible candidate.
    let hot = 0..300u32;
    let mut pending = 0usize;
    let mut jobs = 0usize;
    let mut none_at = None;
    for call in 0..100 {
        match store.begin_pack_bounded(hot.clone(), 8, caps, 1) {
            PackAsk::Job(_job) => {
                jobs += 1;
                store.inflight = None; // release to keep probing
            }
            PackAsk::Pending => pending += 1,
            PackAsk::None => {
                none_at = Some(call);
                break;
            }
        }
    }
    assert!(pending > 0, "budget must pause the scan");
    assert!(jobs > 0, "eligible chunks must be found");
    assert!(none_at.is_some(), "a complete pass must end with None");
    // Visited-entry work is bounded by the budget even with a large
    // consumed prefix: reset progress, scan again, count visits.
    store.inflight = None;
    store.scan_visits = 0;
    store.pack_cursor = 0;
    store.pass_complete = false;
    let _ = store.begin_pack_bounded(hot.clone(), 8, caps, 8);
    assert!(
        store.scan_visits >= 1 && store.scan_visits <= 8,
        "visits per call bounded by max_inspect, saw {}",
        store.scan_visits
    );
    store.inflight = None;
    store.scan_visits = 0;
    store.pack_cursor = 0;
    store.pass_complete = false;
    let ask = store.begin_pack_bounded(hot.clone(), 8, caps, usize::MAX);
    assert!(
        store.scan_visits >= 1,
        "unbounded pass visits at least the first entry ({ask:?})",
        ask = match &ask {
            PackAsk::Job(_) => "job",
            PackAsk::Pending => "pending",
            PackAsk::None => "none",
        }
    );
    // New history reopens the pass from the cursor without a full restart.
    store.inflight = None;
    for i in 0..400u32 {
        store.push(small_row(50_000 + i, 8));
    }
    assert!(matches!(
        store.begin_pack_bounded(hot, 8, caps, 8),
        PackAsk::Job(_)
    ));
}

#[test]
fn with_range_seeks_and_stops_without_walking_history() {
    let caps = ChunkCaps::default();
    let mut store = HistoryStore::new(5000, 8, caps);
    for i in 0..2000u32 {
        store.push(small_row(i, 8));
    }
    // Pack two front chunks so later ranges hit packed bodies.
    for _ in 0..2 {
        store.inflight = None;
        let job = store.begin_pack(0..0u32, 8, caps).expect("job");
        let packed = pack_job(job);
        let _ = commit_or_panic(&mut store, packed, 0..0u32);
    }
    let total = store.len() as u32;
    // Open-tail-only range: no chunk is visited.
    store.range_visits.set(0);
    store.range_decodes.set(0);
    let mut open_rows = 0usize;
    store.with_range(total - 1, total, &mut |_, _| open_rows += 1);
    assert_eq!(open_rows, 1);
    assert_eq!(store.range_visits.get(), 0, "open range touches no chunk");
    assert_eq!(store.range_decodes.get(), 0);
    // Packed range: exactly one chunk visited and decoded.
    store.range_visits.set(0);
    store.range_decodes.set(0);
    let mut packed_rows = 0usize;
    store.with_range(0, 1, &mut |_, _| packed_rows += 1);
    assert_eq!(packed_rows, 1);
    assert_eq!(store.range_visits.get(), 1, "seek visits one chunk");
    assert_eq!(store.range_decodes.get(), 1, "packed body decoded once");
    // Range past the end: nothing visited, no callbacks.
    store.range_visits.set(0);
    store.with_range(total, total + 10, &mut |_, _| panic!("no rows"));
    assert_eq!(store.range_visits.get(), 0);
    // A short range in the middle visits only the overlapping chunk(s).
    store.range_visits.set(0);
    store.range_decodes.set(0);
    let mid = total / 2;
    let mut n = 0usize;
    store.with_range(mid, mid + 1, &mut |_, _| n += 1);
    assert_eq!(n, 1);
    assert!(
        store.range_visits.get() <= 1,
        "short middle range visits at most one chunk, saw {}",
        store.range_visits.get()
    );
}

#[test]
fn accounting_reports_maps_and_shared_arcs_separately() {
    let mut store = HistoryStore::new(1000, 8, ChunkCaps::default());
    let shared: Arc<str> = Arc::from("https://shared.example/link");
    for i in 0..300u32 {
        let mut r = Row::new(8, Cell::EMPTY);
        for (j, c) in r.cells.iter_mut().enumerate() {
            c.ch = (b'a' as u32) + ((i + j as u32) % 26);
            c.fg = Rgb(0x02000000);
            c.bg = Rgb(0x03000000);
            c.attrs = Attr(0);
        }
        r.links.insert(0, shared.clone());
        r.used = 8;
        r.invalidate_padding_color(Cell::EMPTY);
        store.push(r);
    }
    let raw = store.accounting();
    assert!(raw.raw_chunks > 0, "fresh store is raw");
    assert!(raw.raw_cells_bytes > 0, "raw rows are stored bytes");
    assert!(raw.raw_row_vec_bytes > 0, "raw Row Vec allocation counted");
    assert!(raw.chunks_container_bytes > 0, "chunk container counted");
    assert!(raw.map_entries >= 300, "link refs counted as map entries");
    assert_eq!(
        raw.arc_backing_bytes_shared,
        shared.len() as u64,
        "store-wide dedup: one unique Arc counted once across chunk + open"
    );
    assert_eq!(raw.retained_rows, raw.raw_live_rows + raw.raw_dead_rows);
    assert_eq!(
        raw.known_bytes_total,
        raw.raw_cells_bytes
            + raw.raw_row_vec_bytes
            + raw.packed_body_bytes
            + raw.cold_body_bytes
            + raw.sidecar_vec_bytes
            + raw.chunks_container_bytes
            + raw.open_cells_bytes
            + raw.open_row_vec_bytes,
        "known total is exactly the measured components"
    );
    let hot = 0..0u32;
    let mut scratch = Scratch::new();
    let _ = &mut scratch;
    let job = store
        .begin_pack(hot.clone(), 8, ChunkCaps::default())
        .expect("job");
    let packed = pack_job(job);
    let _ = commit_or_panic(&mut store, packed, hot);
    let after = store.accounting();
    assert!(after.packed_chunks + after.cold_chunks > 0);
    assert_eq!(
        after.retained_rows,
        after.raw_live_rows + after.packed_rows + after.cold_rows
    );
    assert!(
        after.arc_backing_bytes_shared >= shared.len() as u64,
        "shared backing still reported after packing"
    );
    println!(
        "accounting raw: known={} raw_cells={} raw_row_vec={} containers={} rows(ret={},raw_live={},raw_dead={},packed={},cold={}) maps={} arc_objs={} arc_shared_excluded={} chunks={}/{}/{}",
        raw.known_bytes_total,
        raw.raw_cells_bytes,
        raw.raw_row_vec_bytes,
        raw.chunks_container_bytes,
        raw.retained_rows,
        raw.raw_live_rows,
        raw.raw_dead_rows,
        raw.packed_rows,
        raw.cold_rows,
        raw.map_entries,
        raw.arc_vec_objects,
        raw.arc_backing_bytes_shared,
        raw.raw_chunks,
        raw.packed_chunks,
        raw.cold_chunks
    );
    println!(
        "accounting packed: known={} raw_cells={} raw_row_vec={} packed_body={} cold_body={} sidecar_vec={} containers={} open_cells={} open_row_vec={} rows(ret={},raw_live={},raw_dead={},packed={},cold={}) maps={} arc_objs={} arc_shared_excluded={} chunks={}/{}/{}",
        after.known_bytes_total,
        after.raw_cells_bytes,
        after.raw_row_vec_bytes,
        after.packed_body_bytes,
        after.cold_body_bytes,
        after.sidecar_vec_bytes,
        after.chunks_container_bytes,
        after.open_cells_bytes,
        after.open_row_vec_bytes,
        after.retained_rows,
        after.raw_live_rows,
        after.raw_dead_rows,
        after.packed_rows,
        after.cold_rows,
        after.map_entries,
        after.arc_vec_objects,
        after.arc_backing_bytes_shared,
        after.raw_chunks,
        after.packed_chunks,
        after.cold_chunks
    );
}

#[test]
fn accounting_counts_dead_raw_rows_once() {
    let caps = ChunkCaps::default();
    let mut store = HistoryStore::new(1000, 8, caps);
    for i in 0..300u32 {
        store.push(small_row(i, 8));
    }
    let before = store.accounting();
    assert_eq!(before.raw_dead_rows, 0);
    let physical_before = before.raw_live_rows + before.raw_dead_rows;
    for _ in 0..25 {
        assert!(store.evict_front());
    }
    let after = store.accounting();
    assert_eq!(after.raw_dead_rows, 25, "dead prefix counted separately");
    assert_eq!(after.raw_live_rows + after.raw_dead_rows, physical_before);
    assert_eq!(
        after.raw_cells_bytes, before.raw_cells_bytes,
        "dead rows remain physically allocated"
    );
    assert_eq!(
        after.raw_row_vec_bytes, before.raw_row_vec_bytes,
        "row Vec allocation unchanged"
    );
    assert_eq!(
        after.chunks_container_bytes, before.chunks_container_bytes,
        "container capacity counted once, no per-chunk charge"
    );
    assert_eq!(after.retained_rows, before.retained_rows - 25);
    println!(
        "accounting partial-eviction: known={} raw_cells={} raw_row_vec={} containers={} rows(ret={},raw_live={},raw_dead={})",
        after.known_bytes_total,
        after.raw_cells_bytes,
        after.raw_row_vec_bytes,
        after.chunks_container_bytes,
        after.retained_rows,
        after.raw_live_rows,
        after.raw_dead_rows
    );
}

fn rich_row(seed: usize) -> Row {
    let mut r = Row::new(12, Cell::EMPTY);
    for (i, c) in r.cells.iter_mut().enumerate() {
        c.ch = (b'a' as u32) + ((seed + i) % 26) as u32;
        c.fg = Rgb(0x02000000);
        c.bg = Rgb(0x03000000);
    }
    r.cells[2] = Cell {
        ch: '界' as u32,
        fg: Rgb(0x02000000),
        bg: Rgb(0x03000000),
        attrs: Attr(Attr::WIDE),
    };
    r.cells[3] = Cell {
        ch: 0,
        fg: Rgb(0x02000000),
        bg: Rgb(0x03000000),
        attrs: Attr(Attr::WIDE_CONT),
    };
    r.clusters.insert(2, Arc::from("界"));
    r.clusters.insert(5, Arc::from("e\u{301}"));
    let link: Arc<str> = Arc::from("https://example.com/rich");
    r.links.insert(2, link.clone());
    r.links.insert(3, link);
    r.used = 8 + seed % 3;
    r.wrapped = seed.is_multiple_of(2);
    r.invalidate_padding_color(Cell::EMPTY);
    r
}

#[test]
fn streaming_history_text_matches_decoded_without_materializing_rows() {
    let caps = ChunkCaps::default();
    let mut store = HistoryStore::new(5000, 12, caps);
    for i in 0..600usize {
        store.push(rich_row(i));
    }
    for _ in 0..3 {
        store.inflight = None;
        if let PackAsk::Job(job) = store.begin_pack_bounded(0..0u32, 12, caps, 8) {
            let packed = pack_job(job);
            let _ = commit_or_panic(&mut store, packed, 0..0u32);
        }
    }
    for _ in 0..30 {
        assert!(store.evict_front());
    }
    let total = store.len() as u32;
    let mut decoded = String::new();
    store.with_range(0, total, &mut |_, r| {
        r.append_text(&mut decoded, 0..r.used);
        if !r.wrapped {
            decoded.push('\n');
        }
    });
    store.text_chunks.set(0);
    store.range_decodes.set(0);
    store.text_proj_hits.set(0);
    let mut streamed = String::new();
    store.append_history_text(&mut streamed);
    assert_eq!(streamed, decoded, "streamed text must match row text");
    assert!(
        store.text_chunks.get() >= 1 || store.text_proj_hits.get() >= 1,
        "export must visit packed/cold via projection or cell streaming"
    );
    assert_eq!(
        store.range_decodes.get(),
        0,
        "streaming must not materialize rows"
    );
    // Actual compression-path proof: at least one chunk body is Cold.
    let cold = store
        .chunks
        .iter()
        .any(|c| matches!(c.body, ChunkBody::Cold { .. }));
    assert!(cold, "streaming test must exercise a cold chunk body");
}

#[test]
fn text_projection_equals_decoded_skips_prefix_and_falls_back() {
    let caps = ChunkCaps::default();
    let mut store = HistoryStore::new(5000, 12, caps);
    for i in 0..600usize {
        store.push(rich_row(i));
    }
    let raw_acct = store.accounting();
    assert_eq!(raw_acct.text_proj_chunks, 0);
    assert_eq!(raw_acct.text_proj_bytes, 0);
    assert!(
        raw_acct.text_proj_option_overhead_bytes > 0,
        "Option slot is on raw/off chunks too"
    );
    assert!(
        raw_acct.chunks_container_bytes >= raw_acct.text_proj_option_overhead_bytes,
        "inline Option is counted once, inside the deque container"
    );
    for _ in 0..32 {
        store.inflight = None;
        match store.begin_pack_bounded(0..0u32, 12, caps, 8) {
            PackAsk::Job(job) => {
                let packed = pack_job(job);
                let _ = store.commit_packed(packed, 0..0u32);
            }
            PackAsk::Pending => continue,
            PackAsk::None => break,
        }
    }
    assert!(
        store.debug_text_proj_chunks() >= 1,
        "pack must admit at least one export projection"
    );
    for _ in 0..80 {
        assert!(store.evict_front());
    }
    assert!(
        store
            .chunks
            .iter()
            .any(|c| c.skip > 0 && c.text.is_some() && !matches!(c.body, ChunkBody::Raw(_))),
        "partial eviction must land on a projected packed/cold chunk"
    );
    let total = store.len() as u32;
    let mut decoded = String::new();
    store.with_range(0, total, &mut |_, r| {
        r.append_text(&mut decoded, 0..r.used);
        if !r.wrapped {
            decoded.push('\n');
        }
    });
    store.text_proj_hits.set(0);
    store.text_chunks.set(0);
    store.text_proj_fallback.set(0);
    store.range_decodes.set(0);
    let mut out = String::new();
    store.append_history_text(&mut out);
    assert_eq!(out, decoded, "projected export must match decoded rows");
    assert!(
        store.text_proj_hits.get() >= 1,
        "projection path must be exercised, not inferred from size"
    );
    assert_eq!(store.range_decodes.get(), 0);
    assert_eq!(store.text_proj_fallback.get(), 0);

    // Uncompressed projection would exceed 256 KiB: refuse before
    // allocating the String; export stays on checked cell streaming.
    let mut fat = HistoryStore::new(2000, 12, caps);
    for _ in 0..300 {
        let mut r = Row::new(12, Cell::EMPTY);
        r.cells[0] = Cell {
            ch: b'x' as u32,
            fg: Rgb(0x02000000),
            bg: Rgb(0x03000000),
            attrs: Attr(0),
        };
        r.clusters.insert(0, Arc::from("Z".repeat(2000)));
        r.used = 1;
        fat.push(r);
    }
    fat.inflight = None;
    let job = fat.begin_pack(0..0u32, 12, caps).expect("raw chunk");
    let packed = pack_job(job);
    assert!(
        packed.text.is_none(),
        "oversize projection must be refused before allocate"
    );
    let _ = commit_or_panic(&mut fat, packed, 0..0u32);
    assert_eq!(fat.debug_text_proj_chunks(), 0);
    let mut decoded = String::new();
    let n = fat.len() as u32;
    fat.with_range(0, n, &mut |_, r| {
        r.append_text(&mut decoded, 0..r.used);
        if !r.wrapped {
            decoded.push('\n');
        }
    });
    fat.text_chunks.set(0);
    fat.text_proj_hits.set(0);
    let mut streamed = String::new();
    fat.append_history_text(&mut streamed);
    assert_eq!(streamed, decoded, "fallback export must stay lossless");
    assert_eq!(fat.text_proj_hits.get(), 0);
    assert!(
        fat.text_chunks.get() >= 1,
        "fallback must use checked cell streaming"
    );

    // Malformed row index / oversized claimed raw_len: reject before the
    // 4 MiB generic decoder, leave `out` untouched, fall back losslessly.
    let mut sc = Scratch::new();
    let marker = "UNTOUCHED";
    let mut keep = String::from(marker);
    let huge = chunk::MAX_RAW_CHUNK_BYTES as u32;
    let oversized = chunk::TextProjection {
        cold: Cold {
            bytes: vec![1, 2, 3, 4],
            raw_len: huge,
        },
        row_off: vec![0, huge],
    };
    let cap_before = sc.decode_scratch_capacity();
    assert!(chunk::append_text_projection(&oversized, 0, 1, caps, &mut sc, &mut keep,).is_err());
    assert_eq!(keep, marker, "failure must leave out untouched");
    assert_eq!(
        sc.decode_scratch_capacity(),
        cap_before,
        "must not allocate a decoder for an over-cap raw_len"
    );
    assert!(sc.decode_scratch_capacity() <= chunk::TEXT_PROJ_UNCOMPRESSED_CAP);

    let expected = {
        let mut d = String::new();
        let n = store.len() as u32;
        store.with_range(0, n, &mut |_, r| {
            r.append_text(&mut d, 0..r.used);
            if !r.wrapped {
                d.push('\n');
            }
        });
        d
    };
    store.debug_corrupt_first_proj_index();
    store.text_proj_hits.set(0);
    store.text_proj_fallback.set(0);
    store.text_chunks.set(0);
    let mut fb = String::new();
    store.append_history_text(&mut fb);
    assert_eq!(fb, expected, "malformed index must fall back losslessly");
    assert!(
        store.text_proj_fallback.get() >= 1,
        "malformed projection must take the cell-streaming fallback"
    );
}
