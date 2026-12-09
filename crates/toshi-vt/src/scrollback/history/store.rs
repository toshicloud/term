use std::collections::VecDeque;
use std::sync::Arc;

use crate::scrollback::chunk::{self, ChunkCaps, DecodeBudget, FormatError, HEADER_LEN, Scratch};
use crate::scrollback::row::Row;

use super::*;

impl HistoryStore {
    pub(crate) fn new(limit: usize, _cols: u16, caps: ChunkCaps) -> Self {
        Self {
            store_id: NEXT_STORE_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
            chunks: VecDeque::new(),
            open: VecDeque::new(),
            open_upper_bytes: HEADER_LEN as u64,
            open_cells: 0,
            len: 0,
            limit,
            next_serial: 1,
            base_global: 0,
            next_global: 0,
            epoch: 0,
            caps,
            pack_cursor: 0,
            scan_epoch: 0,
            scan_hot: (0, 0),
            pass_complete: false,
            inflight: None,
            #[cfg(test)]
            scan_visits: 0,
            #[cfg(test)]
            range_visits: std::cell::Cell::new(0),
            #[cfg(test)]
            text_chunks: std::cell::Cell::new(0),
            #[cfg(test)]
            text_proj_hits: std::cell::Cell::new(0),
            #[cfg(test)]
            text_proj_fallback: std::cell::Cell::new(0),
            #[cfg(test)]
            range_decodes: std::cell::Cell::new(0),
        }
    }

    /// Retained row count (matches the old `VecDeque<Row>::len`, `usize`).
    pub(crate) fn len(&self) -> usize {
        self.len as usize
    }

    /// Retained row count as the internal logical index type.
    pub(crate) fn len_u32(&self) -> u32 {
        self.len
    }

    /// Global id of the oldest retained row (logical index 0). Advances only
    /// by front eviction; existing rows keep their ids.
    pub(crate) fn base_global(&self) -> u64 {
        self.base_global
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.len == 0
    }

    #[cfg(test)]
    pub(crate) fn chunk_kinds(&self) -> (usize, usize, usize) {
        let mut raw = 0;
        let mut packed = 0;
        let mut cold = 0;
        for c in &self.chunks {
            match c.body {
                ChunkBody::Raw(_) => raw += 1,
                ChunkBody::Packed(_) => packed += 1,
                ChunkBody::Cold { .. } => cold += 1,
            }
        }
        (raw, packed, cold)
    }

    fn seal_open(&mut self) {
        if self.open.is_empty() {
            return;
        }
        let rows: Vec<Row> = self.open.drain(..).collect();
        let planned_upper = self.open_upper_bytes;
        let serial = self.next_serial;
        self.next_serial += 1;
        let first_global = self.next_global - rows.len() as u64;
        self.chunks.push_back(Chunk {
            serial,
            first_global,
            rows: rows.len() as u32,
            skip: 0,
            packable: true,
            packable_hint: planned_upper <= self.caps.max_encoded_bytes,
            body: ChunkBody::Raw(Arc::new(rows)),
            text: None,
        });
        self.open_upper_bytes = HEADER_LEN as u64;
        self.open_cells = 0;
    }

    /// Append a history row (already compacted by the caller). Returns how
    /// many front rows were evicted so the caller can run anchor callbacks.
    pub(crate) fn push(&mut self, row: Row) -> u32 {
        let upper = chunk::row_upper_blob_bytes(&row) + chunk::DIR_ENTRY_BYTES;
        let need_seal = !self.open.is_empty()
            && (self.open.len() >= OPEN_MAX_ROWS
                || self.open_upper_bytes + upper > OPEN_TARGET_BYTES
                || self.open_cells + row.cells.len() > self.caps.max_cells);
        if need_seal {
            self.seal_open();
        }
        self.open_upper_bytes += upper;
        self.open_cells += row.cells.len();
        self.open.push_back(row);
        self.next_global += 1;
        self.len += 1;
        let mut evicted = 0;
        while self.len as usize > self.limit {
            if self.evict_front() {
                evicted += 1;
            } else {
                break;
            }
        }
        evicted
    }

    /// Drop every retained row and any in-flight pack state. Global ids stay
    /// monotonic: `base_global` advances past every cleared row so a later
    /// row can never reuse a pre-clear id. `epoch` is bumped so a pack result
    /// computed before the clear is rejected as stale.
    pub(crate) fn clear(&mut self) {
        self.chunks.clear();
        self.open.clear();
        self.open_upper_bytes = HEADER_LEN as u64;
        self.open_cells = 0;
        self.len = 0;
        self.base_global = self.next_global;
        self.epoch += 1;
        self.pack_cursor = 0;
        self.scan_epoch = 0;
        self.scan_hot = (0, 0);
        self.pass_complete = false;
        self.inflight = None;
    }

    /// Evict one front row. Returns false when the store is empty. Existing
    /// chunk content is versioned (`epoch`) so packing commits cancel.
    pub(crate) fn evict_front(&mut self) -> bool {
        if let Some(chunk) = self.chunks.front_mut()
            && chunk.skip < chunk.rows
        {
            chunk.skip += 1;
            self.base_global += 1;
            self.len -= 1;
            self.epoch += 1;
            if chunk.skip == chunk.rows {
                self.chunks.pop_front();
            }
            return true;
        }
        if let Some(row) = self.open.pop_front() {
            self.open_upper_bytes = self
                .open_upper_bytes
                .saturating_sub(chunk::row_upper_blob_bytes(&row) + chunk::DIR_ENTRY_BYTES);
            self.open_cells = self.open_cells.saturating_sub(row.cells.len());
            self.base_global += 1;
            self.len -= 1;
            self.epoch += 1;
            return true;
        }
        false
    }

    /// Pop up to `count` newest rows, returned oldest-first. Rows come from
    /// the open tail first, then from the back of the chunk list; only the
    /// newest chunk(s) actually reached are decoded, and a partially consumed
    /// chunk keeps its serial with a raw remainder (repackable later). Older
    /// packed/cold chunks are never drained or unpacked. Global ids of the
    /// popped rows are released (`next_global` steps back) so chunk ranges
    /// stay contiguous; `epoch` is bumped so in-flight pack results go stale.
    pub(crate) fn pop_tail_rows(&mut self, count: usize) -> Vec<Row> {
        let count = count.min(self.len as usize);
        if count == 0 {
            return Vec::new();
        }
        // Collected newest-first, reversed once at the end.
        let mut out: Vec<Row> = Vec::with_capacity(count);
        while out.len() < count {
            let Some(row) = self.open.pop_back() else {
                break;
            };
            self.open_upper_bytes = self
                .open_upper_bytes
                .saturating_sub(chunk::row_upper_blob_bytes(&row) + chunk::DIR_ENTRY_BYTES);
            self.open_cells = self.open_cells.saturating_sub(row.cells.len());
            out.push(row);
        }
        let mut scratch: Option<Scratch> = None;
        while out.len() < count {
            let Some(chunk) = self.chunks.pop_back() else {
                break;
            };
            if self.inflight == Some(chunk.serial) {
                self.inflight = None;
            }
            let serial = chunk.serial;
            let first_global = chunk.first_global + chunk.skip as u64;
            let packable = chunk.packable;
            let packable_hint = chunk.packable_hint;
            let mut rows =
                take_chunk_rows(chunk, scratch.get_or_insert_with(Scratch::new), self.caps);
            let take = (count - out.len()).min(rows.len());
            let keep = rows.len() - take;
            out.extend(rows.drain(keep..).rev());
            if keep > 0 {
                self.chunks.push_back(Chunk {
                    serial,
                    first_global,
                    rows: keep as u32,
                    skip: 0,
                    packable,
                    packable_hint,
                    body: ChunkBody::Raw(Arc::new(rows)),
                    text: None,
                });
            }
        }
        let popped = out.len();
        self.len -= popped as u32;
        self.next_global -= popped as u64;
        self.epoch += 1;
        out.reverse();
        out
    }

    /// Iterate `[start, end)` rows in order. Raw bodies borrow; packed/cold
    /// bodies decode only the requested range into scoped local storage.
    pub(crate) fn with_range(&self, start: u32, end: u32, f: &mut dyn FnMut(u32, &Row)) {
        if end <= start || start >= self.len {
            return;
        }
        let end = end.min(self.len);
        let mut scratch: Option<Scratch> = None;
        // Seek the first chunk whose live range ends after `start`; logical
        // starts are monotonic, so this is a binary search. Iteration stops as
        // soon as a chunk begins at or after `end`.
        let start_idx = self.chunks.partition_point(|c| {
            let live = (c.rows - c.skip) as u64;
            let cs = c.first_global + c.skip as u64 - self.base_global;
            cs + live <= start as u64
        });
        for chunk in self.chunks.iter().skip(start_idx) {
            let live = chunk.rows - chunk.skip;
            if live == 0 {
                continue;
            }
            let chunk_start = (chunk.first_global + chunk.skip as u64 - self.base_global) as u32;
            if chunk_start >= end {
                break;
            }
            #[cfg(test)]
            {
                self.range_visits.set(self.range_visits.get() + 1);
            }
            let chunk_end = chunk_start + live;
            let ov_start = start.max(chunk_start) - chunk_start;
            let ov_end = end.min(chunk_end) - chunk_start;
            let enc_start = chunk.skip + ov_start;
            let enc_end = chunk.skip + ov_end;
            match &chunk.body {
                ChunkBody::Raw(rows) => {
                    let s = chunk.skip as usize + ov_start as usize;
                    let e = chunk.skip as usize + ov_end as usize;
                    if e > rows.len() {
                        panic!("internal corruption: raw chunk row range out of bounds");
                    }
                    for (i, row) in rows[s..e].iter().enumerate() {
                        f(chunk_start + ov_start + i as u32, row);
                    }
                }
                ChunkBody::Packed(p) => {
                    #[cfg(test)]
                    {
                        self.range_decodes.set(self.range_decodes.get() + 1);
                    }
                    let rows = self.decode_range(
                        p.blob.as_slice(),
                        &p.clusters,
                        &p.links,
                        enc_start,
                        enc_end,
                    );
                    for (i, row) in rows.iter().enumerate() {
                        f(chunk_start + ov_start + i as u32, row);
                    }
                }
                ChunkBody::Cold {
                    cold,
                    clusters,
                    links,
                } => {
                    #[cfg(test)]
                    {
                        self.range_decodes.set(self.range_decodes.get() + 1);
                    }
                    let sc = scratch.get_or_insert_with(Scratch::new);
                    let raw = chunk::decompress(cold, sc).unwrap_or_else(|e| {
                        panic!("internal corruption: cold chunk decompress failed: {e:?}")
                    });
                    let rows = self.decode_range(raw, clusters, links, enc_start, enc_end);
                    for (i, row) in rows.iter().enumerate() {
                        f(chunk_start + ov_start + i as u32, row);
                    }
                }
            }
        }
        // Open tail (O(1) logical start from global ids; no chunk walk).
        let open_start = (self.next_global - self.open.len() as u64 - self.base_global) as u32;
        if end > open_start {
            for (i, row) in self.open.iter().enumerate() {
                let idx = open_start + i as u32;
                if idx >= end {
                    break;
                }
                if idx >= start {
                    f(idx, row);
                }
            }
        }
    }

    fn decode_range(
        &self,
        blob: &[u8],
        clusters: &[Arc<str>],
        links: &[Arc<str>],
        start: u32,
        end: u32,
    ) -> Vec<Row> {
        // Fixed known-allocation bound derived from the format itself;
        // corruption is surfaced, never papered over with an unbounded budget.
        let budget_bytes = chunk::decoded_estimate(blob)
            .unwrap_or_else(|e| panic!("internal corruption: chunk estimate failed: {e:?}"));
        let mut budget = DecodeBudget::new(budget_bytes, self.caps.max_map_entries);
        chunk::decode_rows_range(blob, clusters, links, start, end, self.caps, &mut budget)
            .unwrap_or_else(|e: FormatError| {
                panic!("internal corruption: chunk decode failed: {e:?}")
            })
    }

    /// Consume every retained row in order, chunk-at-a-time. Each consumed
    /// body is released after its rows are yielded; decode/format failures are
    /// surfaced as panics (never blanked or truncated).
    pub(crate) fn drain_rows(&mut self) -> DrainRows {
        self.seal_open();
        let chunks: VecDeque<Chunk> = std::mem::take(&mut self.chunks);
        self.len = 0;
        DrainRows {
            chunks: chunks.into_iter(),
            current: Vec::new().into_iter(),
            scratch: Scratch::new(),
            caps: self.caps,
        }
    }

    /// Seal and trim: no encoding here. Existing raw rows get the same
    /// redundant-tail compaction as the baseline `compact()`.
    pub(crate) fn compact(&mut self) {
        self.seal_open();
        for chunk in &mut self.chunks {
            if let ChunkBody::Raw(rows) = &mut chunk.body {
                // Uniquely owned raw chunks are trimmed in place; a chunk
                // shared with an in-flight pack job is left untouched (the
                // job will replace it or be discarded). Trimming never changes
                // logical text.
                if let Some(rows) = Arc::get_mut(rows) {
                    for r in rows.iter_mut() {
                        r.compact_redundant_tail();
                        r.cells.shrink_to_fit();
                    }
                }
            }
        }
        self.epoch += 1;
    }

    /// Two-phase packing, phase 1 (under the lock): freeze one bounded raw
    /// chunk that is fully outside `hot` into an owned immutable job.
    #[cfg(test)]
    pub(crate) fn begin_pack(
        &mut self,
        hot: std::ops::Range<u32>,
        cols: u16,
        caps: ChunkCaps,
    ) -> Option<PackJob> {
        match self.begin_pack_bounded(hot, cols, caps, usize::MAX) {
            PackAsk::Job(job) => Some(job),
            _ => None,
        }
    }

    /// Bounded eligibility step: visit at most `max_inspect` chunks in
    /// ascending serial order per call, remembering the cursor across calls.
    /// A complete pass with no candidate ends with `None`; the pass restarts
    /// only when history changes (epoch), the hot range moves, or new chunks
    /// were appended after the cursor. Per visited chunk the work is an `Arc`
    /// clone plus metadata checks (no row access); locating a chunk by serial
    /// during commit is a binary search.
    pub(crate) fn begin_pack_bounded(
        &mut self,
        hot: std::ops::Range<u32>,
        cols: u16,
        caps: ChunkCaps,
        max_inspect: usize,
    ) -> PackAsk {
        if let Some(serial) = self.inflight {
            // A marker whose chunk vanished must not block the store forever.
            let still_raw = self
                .find_serial(serial)
                .map(|i| matches!(self.chunks[i].body, ChunkBody::Raw(_)))
                .unwrap_or(false);
            if still_raw {
                return PackAsk::None;
            }
            self.inflight = None;
        }
        let hot_key = (hot.start, hot.end);
        if self.scan_epoch != self.epoch || self.scan_hot != hot_key {
            self.pack_cursor = 0;
            self.pass_complete = false;
            self.scan_epoch = self.epoch;
            self.scan_hot = hot_key;
        }
        if self.pass_complete {
            // Only a newly appended chunk can reopen a completed pass; the
            // cursor lets the scan resume instead of restarting.
            let appended = self
                .chunks
                .back()
                .map(|c| c.serial > self.pack_cursor)
                .unwrap_or(false);
            if !appended {
                return PackAsk::None;
            }
            self.pass_complete = false;
        }
        // Start directly at the first unvisited chunk; the scan is
        // O(log chunks + at most `max_inspect` visited entries), not a walk
        // over the consumed prefix.
        let start = self
            .chunks
            .partition_point(|c| c.serial <= self.pack_cursor);
        for (inspected, chunk) in self.chunks.iter().skip(start).enumerate() {
            if inspected >= max_inspect {
                return PackAsk::Pending;
            }
            #[cfg(test)]
            {
                self.scan_visits += 1;
            }
            self.pack_cursor = chunk.serial;
            let live = chunk.rows - chunk.skip;
            if live == 0 || !chunk.packable || !chunk.packable_hint {
                continue;
            }
            let chunk_start = (chunk.first_global + chunk.skip as u64 - self.base_global) as u32;
            let chunk_end = chunk_start + live;
            if (chunk_end <= hot.start || chunk_start >= hot.end)
                && let ChunkBody::Raw(rows) = &chunk.body
            {
                self.inflight = Some(chunk.serial);
                return PackAsk::Job(PackJob {
                    store_id: self.store_id,
                    serial: chunk.serial,
                    epoch: self.epoch,
                    cols,
                    raw: Arc::clone(rows),
                    skip: chunk.skip,
                    caps,
                });
            }
        }
        // Reached the end of the list: the pass is complete.
        self.pass_complete = true;
        PackAsk::None
    }

    /// Locate a chunk by serial. Serials increase monotonically along the
    /// deque, so this is a binary search (no history rescan).
    fn find_serial(&self, serial: u64) -> Option<usize> {
        let i = self.chunks.partition_point(|c| c.serial < serial);
        (i < self.chunks.len() && self.chunks[i].serial == serial).then_some(i)
    }

    /// Clear the in-flight marker for `serial`.
    pub(crate) fn clear_inflight(&mut self, serial: u64) {
        if self.inflight == Some(serial) {
            self.inflight = None;
            // Let a later pass revisit this chunk (it may be eligible again
            // after a rejected/stale result) without rescanning history.
            self.pack_cursor = serial.saturating_sub(1);
        }
    }

    /// Phase 3 (under the lock): commit only if the same chunk is still
    /// current, still raw, still outside the hot range, and the outcome wins.
    ///
    /// Every identity/eligibility check runs first for **all** outcomes, so a
    /// stale result (including a no-win result) can never affect a newer
    /// chunk. On rejection the whole `Packed` (candidate ownership) is handed
    /// back to the caller so it can be destroyed off-lock; on success the
    /// previous raw backing is returned for the same reason.
    #[allow(clippy::result_large_err, reason = "Err returns rejected Packed")]
    pub(crate) fn commit_packed(
        &mut self,
        mut packed: Packed,
        hot: std::ops::Range<u32>,
    ) -> Result<Option<Arc<Vec<Row>>>, Packed> {
        let id = packed.id;
        if id.store_id != self.store_id {
            return Err(packed);
        }
        // The result is being resolved now, whatever the outcome: the chunk is
        // no longer in flight.
        self.clear_inflight(id.serial);
        let Some(idx) = self.find_serial(id.serial) else {
            return Err(packed);
        };
        let (chunk_start, chunk_end) = {
            let chunk = &self.chunks[idx];
            let live = chunk.rows - chunk.skip;
            let cs = (chunk.first_global + chunk.skip as u64 - self.base_global) as u32;
            (cs, cs + live)
        };
        let in_hot = chunk_end > chunk_start && chunk_end > hot.start && chunk_start < hot.end;
        // Identity/eligibility for every outcome.
        if self.epoch != id.epoch || in_hot || !matches!(self.chunks[idx].body, ChunkBody::Raw(_)) {
            return Err(packed);
        }
        if matches!(packed.outcome, PackOutcome::Raw) {
            // Proven no-win: leave raw and do not retry this chunk.
            self.chunks[idx].packable = false;
            return Err(packed);
        }
        // Take the outcome out; `Raw` is the cheap placeholder and is never
        // re-read on the success path.
        let outcome = std::mem::replace(&mut packed.outcome, PackOutcome::Raw);
        let new_body = match outcome {
            PackOutcome::Packed(p) => ChunkBody::Packed(p),
            PackOutcome::Cold {
                cold,
                clusters,
                links,
            } => ChunkBody::Cold {
                cold,
                clusters,
                links,
            },
            PackOutcome::Raw => return Err(packed),
        };
        let chunk = &mut self.chunks[idx];
        let old_skip = chunk.skip as u64;
        chunk.text = packed.text.take();
        let old = std::mem::replace(&mut chunk.body, new_body);
        // The packed body holds only the live rows, which started at
        // `first_global + skip`.
        chunk.first_global += old_skip;
        chunk.skip = 0;
        chunk.rows = id.rows;
        match old {
            ChunkBody::Raw(arc) => Ok(Some(arc)),
            _ => Ok(None),
        }
    }

    /// Honest retained-storage accounting.
    ///
    /// Every allocation is counted exactly once:
    /// - `chunks_container_bytes` covers all `Chunk` structs (occupied and
    ///   spare) in the deque; there is no separate per-chunk struct charge.
    /// - `open_row_vec_bytes` covers all open `Row` structs (capacity-based);
    ///   there is no separate per-row struct charge.
    /// - raw bodies are `Arc<Vec<Row>>`: the Vec allocation is
    ///   `capacity * size_of::<Row>()` plus the cell buffers; `arc_vec_objects`
    ///   counts control blocks whose bytes are **unmeasured**.
    /// - `Arc<str>` backing is deduplicated store-wide and reported only;
    ///   map heap bytes are unmeasured (entry counts only).
    /// - per-read decode scratch is transient and not retained storage.
    ///
    /// Logical rows are split into raw live/dead, packed and cold.
    pub(crate) fn accounting(&self) -> StoreAccounting {
        let mut a = StoreAccounting {
            retained_rows: self.len_u32(),
            chunks_container_bytes: self.chunks.capacity() as u64 * size_of::<Chunk>() as u64,
            text_proj_option_overhead_bytes: self.chunks.capacity() as u64
                * chunk::TextProjection::option_slot_bytes(),
            open_row_vec_bytes: self.open.capacity() as u64 * size_of::<Row>() as u64,
            ..Default::default()
        };
        let mut seen_arcs: std::collections::HashSet<*const u8> = std::collections::HashSet::new();
        let mut add_arc = |a: &mut StoreAccounting, s: &Arc<str>| {
            if seen_arcs.insert(Arc::as_ptr(s) as *const u8) {
                a.arc_backing_bytes_shared += s.len() as u64;
            }
        };
        for chunk in &self.chunks {
            let skip = chunk.skip as usize;
            let live = chunk.rows - chunk.skip;
            match &chunk.body {
                ChunkBody::Raw(rows) => {
                    a.raw_chunks += 1;
                    a.arc_vec_objects += 1;
                    a.raw_row_vec_bytes += rows.capacity() as u64 * size_of::<Row>() as u64;
                    for (i, r) in rows.iter().enumerate() {
                        a.raw_cells_bytes += r.cells.capacity() as u64 * chunk::CELL_BYTES;
                        a.map_entries += r.clusters.len() + r.links.len() + r.underline.len();
                        if i < skip {
                            a.raw_dead_rows += 1;
                        } else {
                            a.raw_live_rows += 1;
                        }
                        for s in r.clusters.values().chain(r.links.values()) {
                            add_arc(&mut a, s);
                        }
                    }
                    let _ = live;
                }
                ChunkBody::Packed(p) => {
                    a.packed_chunks += 1;
                    a.packed_rows += live;
                    let ks = p.known_storage();
                    a.packed_body_bytes += ks.body_bytes;
                    a.sidecar_vec_bytes += ks.sidecar_vec_bytes;
                    for s in p.clusters.iter().chain(p.links.iter()) {
                        add_arc(&mut a, s);
                    }
                }
                ChunkBody::Cold {
                    cold,
                    clusters,
                    links,
                } => {
                    a.cold_chunks += 1;
                    a.cold_rows += live;
                    let ks = cold.known_storage();
                    a.cold_body_bytes += ks.body_bytes;
                    a.sidecar_vec_bytes +=
                        (clusters.capacity() + links.capacity()) as u64 * chunk::TABLE_ENTRY_BYTES;
                    for s in clusters.iter().chain(links.iter()) {
                        add_arc(&mut a, s);
                    }
                }
            }
            if let Some(t) = &chunk.text {
                a.text_proj_chunks += 1;
                a.text_proj_bytes += t.heap_bytes();
            }
        }
        for r in &self.open {
            a.open_cells_bytes += r.cells.capacity() as u64 * chunk::CELL_BYTES;
            a.map_entries += r.clusters.len() + r.links.len() + r.underline.len();
            a.raw_live_rows += 1;
            for s in r.clusters.values().chain(r.links.values()) {
                add_arc(&mut a, s);
            }
        }
        a.known_bytes_total = a.raw_cells_bytes
            + a.raw_row_vec_bytes
            + a.packed_body_bytes
            + a.cold_body_bytes
            + a.sidecar_vec_bytes
            + a.text_proj_bytes
            + a.chunks_container_bytes
            + a.open_cells_bytes
            + a.open_row_vec_bytes;
        a
    }

    /// Append the exact retained history text without materializing rows:
    /// raw/open rows borrow, packed/cold chunks stream through the checked
    /// format text visitor with bounded reusable scratch.
    pub(crate) fn append_history_text(&self, out: &mut String) {
        let mut ts = chunk::TextScratch::default();
        let mut codec = Scratch::new();
        for chunk in &self.chunks {
            let live = chunk.rows - chunk.skip;
            if live == 0 {
                continue;
            }
            if let Some(proj) = &chunk.text {
                if chunk::append_text_projection(
                    proj, chunk.skip, chunk.rows, self.caps, &mut codec, out,
                )
                .is_ok()
                {
                    #[cfg(test)]
                    {
                        self.text_proj_hits.set(self.text_proj_hits.get() + 1);
                    }
                    continue;
                }
                #[cfg(test)]
                {
                    self.text_proj_fallback
                        .set(self.text_proj_fallback.get() + 1);
                }
            }
            match &chunk.body {
                ChunkBody::Raw(rows) => {
                    for r in rows.iter().skip(chunk.skip as usize) {
                        r.append_text(out, 0..r.used);
                        if !r.wrapped {
                            out.push('\n');
                        }
                    }
                }
                ChunkBody::Packed(p) => {
                    #[cfg(test)]
                    {
                        self.text_chunks.set(self.text_chunks.get() + 1);
                    }
                    chunk::append_chunk_text(
                        &p.blob,
                        &p.clusters,
                        &p.links,
                        chunk.skip,
                        self.caps,
                        &mut ts,
                        out,
                    )
                    .unwrap_or_else(|e| panic!("internal corruption: chunk text failed: {e:?}"));
                }
                ChunkBody::Cold {
                    cold,
                    clusters,
                    links,
                } => {
                    #[cfg(test)]
                    {
                        self.text_chunks.set(self.text_chunks.get() + 1);
                    }
                    let raw = chunk::decompress(cold, &mut codec).unwrap_or_else(|e| {
                        panic!("internal corruption: cold chunk decompress failed: {e:?}")
                    });
                    chunk::append_chunk_text(
                        raw, clusters, links, chunk.skip, self.caps, &mut ts, out,
                    )
                    .unwrap_or_else(|e| panic!("internal corruption: chunk text failed: {e:?}"));
                }
            }
        }
        for r in &self.open {
            r.append_text(out, 0..r.used);
            if !r.wrapped {
                out.push('\n');
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn debug_raw_arc(&self, serial: u64) -> Option<Arc<Vec<Row>>> {
        self.chunks
            .iter()
            .find(|c| c.serial == serial)
            .and_then(|c| match &c.body {
                ChunkBody::Raw(rows) => Some(Arc::clone(rows)),
                _ => None,
            })
    }

    /// Serial of the first eligible raw chunk (test convenience).
    #[cfg(test)]
    pub(crate) fn debug_first_raw_serial(&self) -> Option<u64> {
        self.chunks
            .iter()
            .find(|c| matches!(c.body, ChunkBody::Raw(_)))
            .map(|c| c.serial)
    }

    #[cfg(test)]
    pub(super) fn debug_text_proj_chunks(&self) -> usize {
        self.chunks.iter().filter(|c| c.text.is_some()).count()
    }

    #[cfg(test)]
    pub(super) fn debug_corrupt_first_proj_index(&mut self) {
        let chunk = self
            .chunks
            .iter_mut()
            .find(|c| c.text.is_some())
            .expect("projected chunk");
        if let Some(t) = chunk.text.as_mut() {
            t.row_off.push(0);
        }
    }
}
