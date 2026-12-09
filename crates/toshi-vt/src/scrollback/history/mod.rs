//! Bounded immutable chunk store for scrollback history.
//!
//! - Sealed chunks are immutable; bodies are raw rows, packed bytes, or cold
//!   LZ4 bytes. The open writable tail holds ordinary full-width `Row`s and is
//!   sealed to a raw chunk when it reaches the chunk budget (no encoding).
//! - Global row indexing and partial-front eviction are preserved exactly;
//!   eviction returns control so the caller can run its anchor callbacks.
//! - Packing is two-phase: `begin_pack` freezes one bounded raw chunk into an
//!   owned job under the lock; `pack_job` runs outside the lock; `commit_pack`
//!   commits only if the chunk identity/epoch is still current and eligible.
//! - Reads: raw bodies borrow; packed/cold bodies decode only the requested
//!   row range into bounded, explicitly scoped storage.

use std::collections::VecDeque;
use std::sync::Arc;

use crate::scrollback::chunk::{self, ChunkCaps, Cold, DecodeBudget, PackedChunk, Scratch};
use crate::scrollback::row::Row;
use crate::{Attr, Cell, Rgb};

pub(super) const OPEN_MAX_ROWS: usize = 256;
pub(super) const OPEN_TARGET_BYTES: u64 = 256 << 10;

struct Chunk {
    serial: u64,
    /// Global id of encoded row 0 (monotonic; never reused). Logical index is
    /// `first_global - store.base_global` (O(1), no prefix walk).
    first_global: u64,
    rows: u32,
    skip: u32,
    /// Cleared when packing proved there is no win; avoids retry loops.
    packable: bool,
    /// Cached seal metadata: false when the planned encoded upper bound at
    /// seal time already exceeded the blob cap, so packing is refused without
    /// walking or copying rows.
    packable_hint: bool,
    body: ChunkBody,
    /// Optional compressed UTF-8 export projection for this chunk. Present
    /// only on packed/cold bodies that admitted it; retired with the chunk.
    text: Option<chunk::TextProjection>,
}

/// Result of one bounded eligibility step.
pub(super) enum PackAsk {
    Job(PackJob),
    /// The bounded scan advanced but did not finish; ask again later.
    Pending,
    /// No eligible work and no scan progress remains.
    None,
}

enum ChunkBody {
    Raw(Arc<Vec<Row>>),
    Packed(PackedChunk),
    Cold {
        cold: Cold,
        clusters: Vec<Arc<str>>,
        links: Vec<Arc<str>>,
    },
}

/// Frozen, owned packing job. `serial` + `epoch` identify the exact chunk
/// content that was frozen; the row copy is immutable and lives off-lock.
pub(super) struct PackJob {
    pub store_id: u64,
    pub serial: u64,
    pub epoch: u64,
    pub cols: u16,
    /// Shared immutable raw backing; the job holds one reference and `skip`
    /// marks the logically evicted prefix. Extraction is O(1): no row, cell
    /// or map traversal and no copy under the lock.
    pub raw: Arc<Vec<Row>>,
    pub skip: u32,
    pub caps: ChunkCaps,
}

pub(super) enum PackOutcome {
    Packed(PackedChunk),
    Cold {
        cold: Cold,
        clusters: Vec<Arc<str>>,
        links: Vec<Arc<str>>,
    },
    /// No representation beat the raw rows (or packing failed).
    Raw,
}

/// Identity of a frozen chunk. `store_id` never repeats across rebuilds, so a
/// stale job can never match a different store instance.
#[derive(Debug, Clone, Copy)]
pub(super) struct PackId {
    pub store_id: u64,
    pub serial: u64,
    pub epoch: u64,
    pub rows: u32,
}

pub(super) struct Packed {
    pub id: PackId,
    pub outcome: PackOutcome,
    /// Optional export projection built off-lock from the same raw rows.
    /// Committed or discarded atomically with `outcome`.
    pub text: Option<chunk::TextProjection>,
}

/// Run an owned job outside any lock. Encodes, optionally compresses, and
/// compares the final candidate **and** the intermediate packed candidate
/// against the raw rows; keeps raw when neither wins.
pub(super) fn pack_job(job: PackJob) -> Packed {
    let caps = job.caps;
    let live: &[Row] = &job.raw[job.skip.min(job.raw.len() as u32) as usize..];
    let id = PackId {
        store_id: job.store_id,
        serial: job.serial,
        epoch: job.epoch,
        rows: live.len() as u32,
    };
    let packed = match chunk::encode_chunk(live, job.cols, caps) {
        Ok(p) => p,
        Err(_) => {
            return Packed {
                id,
                outcome: PackOutcome::Raw,
                text: None,
            };
        }
    };
    let raw_known: u64 = live.iter().map(chunk::row_cells_bytes).sum();
    let packed_known = packed.known_storage().known_bytes();
    // Always try the bounded LZ4 candidate: the intermediate packed form need
    // not win for the final cold form to win.
    let mut sc = Scratch::new();
    let cold = match chunk::compress(&packed.blob, &mut sc) {
        Ok(Some(c)) => c,
        _ => {
            let (outcome, cell_known) = if packed_known < raw_known {
                (PackOutcome::Packed(packed), packed_known)
            } else {
                return Packed {
                    id,
                    outcome: PackOutcome::Raw,
                    text: None,
                };
            };
            let text = chunk::try_build_text_projection(live, caps, &mut sc)
                .filter(|t| cell_known.saturating_add(t.admission_charge()) < raw_known);
            return Packed { id, outcome, text };
        }
    };
    let cold_known = cold.known_storage().known_bytes()
        + (packed.clusters.capacity() + packed.links.capacity()) as u64 * chunk::TABLE_ENTRY_BYTES;
    // Admit only the final cell representation that beats the same raw lower
    // bound. The export projection is optional and counted on top of that:
    // if it would erase the win vs raw, it is dropped and export stays on
    // the existing checked streaming path.
    let (outcome, cell_known) = if cold_known < raw_known && cold_known < packed_known {
        (
            PackOutcome::Cold {
                cold,
                clusters: packed.clusters,
                links: packed.links,
            },
            cold_known,
        )
    } else if packed_known < raw_known {
        (PackOutcome::Packed(packed), packed_known)
    } else {
        return Packed {
            id,
            outcome: PackOutcome::Raw,
            text: None,
        };
    };
    let text = chunk::try_build_text_projection(live, caps, &mut sc)
        .filter(|t| cell_known.saturating_add(t.admission_charge()) < raw_known);
    Packed { id, outcome, text }
}

pub(super) fn clone_row(r: &Row) -> Row {
    let mut out = match r.blank_cell() {
        Some(b) => Row::new(0, b),
        None => {
            let mut x = Row::new(0, Cell::EMPTY);
            x.invalidate_padding_color(Cell {
                ch: 1,
                fg: Rgb::DEFAULT_FG,
                bg: Rgb::DEFAULT_BG,
                attrs: Attr(0),
            });
            x
        }
    };
    out.cells = r.cells.clone();
    out.used = r.used;
    out.wrapped = r.wrapped;
    out.clusters = r.clusters.clone();
    out.links = r.links.clone();
    out.underline = r.underline.clone();
    out
}

static NEXT_STORE_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

pub(super) struct HistoryStore {
    store_id: u64,
    chunks: VecDeque<Chunk>,
    open: VecDeque<Row>,
    open_upper_bytes: u64,
    open_cells: usize,
    len: u32,
    limit: usize,
    next_serial: u64,
    /// Global id of logical row 0 and the next id to assign. Chunk logical
    /// starts are derived from these; eviction advances only `base_global`.
    base_global: u64,
    next_global: u64,
    /// Bumped whenever existing chunks are mutated (eviction, compact, rebuild).
    epoch: u64,
    caps: ChunkCaps,
    /// Bounded eligibility cursor: highest serial visited so far, plus the
    /// epoch and hot range it was derived from. A call visits at most
    /// `max_inspect` chunks and advances this cursor; a complete pass ends
    /// with `None` and only restarts on a relevant change.
    pack_cursor: u64,
    scan_epoch: u64,
    scan_hot: (u32, u32),
    pass_complete: bool,
    /// Serial of the one raw chunk shared with an in-flight job, if any.
    inflight: Option<u64>,
    /// Test-only visited-entry counter proving the bounded suffix scan.
    #[cfg(test)]
    pub scan_visits: u64,
    /// Test-only chunk visits / packed-cold decodes performed by range reads
    /// (`Cell` because reads take `&self`).
    #[cfg(test)]
    pub range_visits: std::cell::Cell<u64>,
    /// Test-only count of packed/cold chunks streamed for text export.
    #[cfg(test)]
    pub text_chunks: std::cell::Cell<u64>,
    /// Test-only: export used the compressed UTF-8 projection.
    #[cfg(test)]
    pub text_proj_hits: std::cell::Cell<u64>,
    /// Test-only: projection was present but failed validation (streaming used).
    #[cfg(test)]
    pub text_proj_fallback: std::cell::Cell<u64>,
    #[cfg(test)]
    pub range_decodes: std::cell::Cell<u64>,
}

pub(super) struct DrainRows {
    chunks: std::collections::vec_deque::IntoIter<Chunk>,
    current: std::vec::IntoIter<Row>,
    scratch: Scratch,
    caps: ChunkCaps,
}

impl Iterator for DrainRows {
    type Item = Row;
    fn next(&mut self) -> Option<Row> {
        loop {
            if let Some(row) = self.current.next() {
                return Some(row);
            }
            let chunk = self.chunks.next()?;
            let rows: Vec<Row> = match chunk.body {
                ChunkBody::Raw(arc) => {
                    // Uniquely owned raw chunks move out without copying; a
                    // chunk shared with one in-flight pack job is the only
                    // case that copies (bounded to that single chunk).
                    match Arc::try_unwrap(arc) {
                        Ok(mut rows) => {
                            if chunk.skip > 0 {
                                rows.drain(..chunk.skip as usize);
                            }
                            rows
                        }
                        Err(shared) => {
                            let skip = chunk.skip as usize;
                            let mut out = Vec::with_capacity(shared.len().saturating_sub(skip));
                            for row in shared.iter().skip(skip) {
                                out.push(clone_row(row));
                            }
                            out
                        }
                    }
                }
                ChunkBody::Packed(p) => {
                    let estimate = chunk::decoded_estimate(&p.blob).unwrap_or_else(|e| {
                        panic!("internal corruption: packed chunk estimate failed: {e:?}")
                    });
                    let mut budget = DecodeBudget::new(estimate, self.caps.max_map_entries);
                    // Skipped rows are logically evicted and must not re-enter
                    // the stream.
                    chunk::decode_rows_range(
                        &p.blob,
                        &p.clusters,
                        &p.links,
                        chunk.skip,
                        chunk.rows,
                        self.caps,
                        &mut budget,
                    )
                    .unwrap_or_else(|e| {
                        panic!("internal corruption: packed chunk decode failed: {e:?}")
                    })
                }
                ChunkBody::Cold {
                    cold,
                    clusters,
                    links,
                } => {
                    let raw = chunk::decompress(&cold, &mut self.scratch).unwrap_or_else(|e| {
                        panic!("internal corruption: cold chunk decompress failed: {e:?}")
                    });
                    let estimate = chunk::decoded_estimate(raw).unwrap_or_else(|e| {
                        panic!("internal corruption: cold chunk estimate failed: {e:?}")
                    });
                    let mut budget = DecodeBudget::new(estimate, self.caps.max_map_entries);
                    chunk::decode_rows_range(
                        raw,
                        &clusters,
                        &links,
                        chunk.skip,
                        chunk.rows,
                        self.caps,
                        &mut budget,
                    )
                    .unwrap_or_else(|e| {
                        panic!("internal corruption: cold chunk decode failed: {e:?}")
                    })
                }
            };
            self.current = rows.into_iter();
        }
    }
}

/// Accounting: known (measured) bytes plus separate counts for unmeasured
/// map heap, `Arc` control blocks and shared `Arc` backing. `retained_rows`
/// equals raw live + packed + cold rows; `raw_dead_rows` is the physically
/// retained evicted prefix of partially pruned chunks.
#[derive(Debug, Default, Clone, Copy)]
pub(super) struct StoreAccounting {
    pub retained_rows: u32,
    pub raw_live_rows: u32,
    pub raw_dead_rows: u32,
    pub packed_rows: u32,
    pub cold_rows: u32,
    pub raw_chunks: usize,
    pub packed_chunks: usize,
    pub cold_chunks: usize,
    pub raw_cells_bytes: u64,
    pub raw_row_vec_bytes: u64,
    pub packed_body_bytes: u64,
    pub cold_body_bytes: u64,
    pub sidecar_vec_bytes: u64,
    pub text_proj_bytes: u64,
    pub text_proj_chunks: usize,
    /// `Option<TextProjection>` slot × deque capacity. Present on raw/off
    /// chunks too; already included in `chunks_container_bytes`, not added
    /// again to `known_bytes_total`.
    pub text_proj_option_overhead_bytes: u64,
    pub chunks_container_bytes: u64,
    pub open_cells_bytes: u64,
    pub open_row_vec_bytes: u64,
    /// Map entry count (heap bytes explicitly unmeasured).
    pub map_entries: usize,
    /// `Arc<Vec<Row>>` control-block count (control bytes unmeasured).
    pub arc_vec_objects: usize,
    pub arc_backing_bytes_shared: u64,
    pub known_bytes_total: u64,
}

impl StoreAccounting {
    pub(crate) fn to_pack_stats(&self, chunks_packed: usize) -> crate::PackStats {
        crate::PackStats {
            chunks_packed,
            cold_chunks: self.cold_chunks,
            packed_chunks: self.packed_chunks,
            raw_chunks: self.raw_chunks,
            cold_rows: self.cold_rows as usize,
            raw_rows: (self.raw_live_rows + self.raw_dead_rows) as usize,
            cold_body_bytes: self.cold_body_bytes as usize,
            raw_cells_bytes: self.raw_cells_bytes as usize,
        }
    }
}

mod store;
#[cfg(test)]
mod tests;
