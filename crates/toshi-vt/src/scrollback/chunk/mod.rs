//! Chunk representation for cold history: exact row encoding, LZ4 cold bytes,
//! and known-storage accounting.
//!
//! Accounting rules (cold-history-store-1 corrections):
//! - `Vec` capacities and struct sizes are **known** bytes and are charged.
//! - `BTreeMap`/hash-map heap bytes are **unmeasured**; only entry *counts*
//!   are tracked and capped. No invented per-entry byte constant.
//! - `Arc<str>` backing is reported separately and never counted as freed or
//!   newly owned (it may pre-exist and may be shared across chunks).

use std::sync::Arc;

use lz4_flex::block::CompressTable;

use crate::scrollback::row::Row;

pub(super) const MAGIC: [u8; 4] = *b"TCH1";
pub(super) const VERSION: u8 = 3;
pub(super) const VERSION_V1: u8 = 1;
pub(super) const VERSION_V2: u8 = 2;
pub(super) const HEADER_LEN: usize = 64;
pub(super) const MAX_CELLS_PER_ROW: usize = u16::MAX as usize;
const STYLE_WIRE_V1: usize = 10;
const STYLE_WIRE_V2: usize = 12;
const BLANK_WIRE_V1: usize = 14;
const BLANK_WIRE_V2: usize = 16;

/// Fixed input/decode ceilings.
pub(super) const MAX_RAW_CHUNK_BYTES: u64 = 4 << 20;
pub(super) const MAX_ENCODED_BLOB_BYTES: u64 = 1 << 20;
const LZ4_MAX_RATIO: u64 = 255;
const RAW_LEN_RATIO_SLACK: u64 = 1024;

pub(super) const STYLE_TUPLE_BYTES: u64 = 12;
pub(super) const CELL_BYTES: u64 = 16;
pub(super) const RUN_ENTRY_BYTES: u64 = 8;
pub(super) const ROW_HEAD_BYTES: u64 = 28;
pub(super) const DIR_ENTRY_BYTES: u64 = 4;
pub(super) const TABLE_ENTRY_BYTES: u64 = 16;

#[derive(Clone, Copy, Debug)]
pub(super) struct ChunkCaps {
    pub max_encoded_bytes: u64,
    pub max_temp_bytes: u64,
    pub max_rows: usize,
    pub max_cells: usize,
    pub max_map_entries: usize,
}

impl Default for ChunkCaps {
    fn default() -> Self {
        Self {
            max_encoded_bytes: 256 << 10,
            // Enforced charge ceiling for known encode temporaries (row
            // payload, style tuples, sidecar table entry slots). Entries are
            // charged as logical items: Vec growth capacity may exceed the
            // charge, the final blob coexists with row_data, and the LZ4
            // candidate / decode scratch are bounded separately. Interning
            // hash-map heap is explicitly unmeasured. This is not a total
            // heap/RSS bound.
            max_temp_bytes: 4 << 20,
            max_rows: 256,
            max_cells: 65_536,
            max_map_entries: 131_072,
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum EncodeError {
    StyleOverflow,
    TooLarge,
    BadRow,
}

#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub(super) enum FormatError {
    Truncated,
    BadMagic,
    BadVersion,
    BadOffset,
    BadCount,
    BadRun,
    BadLength,
    BudgetExceeded,
    MapEntriesExceeded,
}

#[derive(Debug)]
pub(super) enum CodecError {
    Lz4Compress(lz4_flex::block::CompressError),
    // The inner lz4 error is carried for `Debug` output only; nothing reads it.
    #[allow(dead_code, reason = "lz4 error carried for Debug diagnostics")]
    Lz4Decompress(lz4_flex::block::DecompressError),
    OutputSizeMismatch,
    RawLenTooLarge,
    RawLenInconsistent,
}

/// Decode budget: known bytes plus a map-entry count cap. Map heap bytes are
/// deliberately not claimed.
pub(super) struct DecodeBudget {
    pub remaining_bytes: i64,
    pub map_entries: usize,
    pub max_map_entries: usize,
}

impl DecodeBudget {
    pub(crate) fn new(bytes: u64, max_map_entries: usize) -> Self {
        Self {
            remaining_bytes: bytes as i64,
            map_entries: 0,
            max_map_entries,
        }
    }

    fn charge_bytes(&mut self, bytes: u64) -> Result<(), FormatError> {
        self.remaining_bytes -= bytes as i64;
        if self.remaining_bytes < 0 {
            self.remaining_bytes = 0;
            Err(FormatError::BudgetExceeded)
        } else {
            Ok(())
        }
    }

    fn charge_map_entries(&mut self, n: usize) -> Result<(), FormatError> {
        self.map_entries += n;
        if self.map_entries > self.max_map_entries {
            Err(FormatError::MapEntriesExceeded)
        } else {
            Ok(())
        }
    }
}

/// Encoded chunk: index blob + `Arc<str>` sidecar tables.
pub(super) struct PackedChunk {
    pub blob: Vec<u8>,
    pub clusters: Vec<Arc<str>>,
    pub links: Vec<Arc<str>>,
}

/// Owned compressed bytes of a packed chunk.
pub(super) struct Cold {
    pub bytes: Vec<u8>,
    pub raw_len: u32,
}

/// Known (measured) storage of one chunk body plus separate unmeasured map
/// entry counts and separately reported shared Arc backing.
#[derive(Debug, Default, Clone, Copy)]
pub(super) struct KnownStorage {
    pub body_bytes: u64,
    pub struct_bytes: u64,
    pub sidecar_vec_bytes: u64,
    pub raw_cells_bytes: u64,
    pub raw_row_struct_bytes: u64,
}

impl KnownStorage {
    /// Known bytes. Map heap bytes are excluded (unmeasured).
    pub(crate) fn known_bytes(&self) -> u64 {
        self.body_bytes
            + self.struct_bytes
            + self.sidecar_vec_bytes
            + self.raw_cells_bytes
            + self.raw_row_struct_bytes
    }
}

impl PackedChunk {
    pub(crate) fn known_storage(&self) -> KnownStorage {
        KnownStorage {
            body_bytes: self.blob.capacity() as u64,
            struct_bytes: size_of::<PackedChunk>() as u64,
            sidecar_vec_bytes: (self.clusters.capacity() + self.links.capacity()) as u64
                * TABLE_ENTRY_BYTES,
            ..Default::default()
        }
    }
}

impl Cold {
    pub(crate) fn known_storage(&self) -> KnownStorage {
        KnownStorage {
            body_bytes: self.bytes.capacity() as u64,
            struct_bytes: size_of::<Cold>() as u64,
            ..Default::default()
        }
    }
}

/// Worst-case encoded blob bytes for one row: head + per-cell run entry +
/// per-cell style slot (no style sharing assumed) + refs.
pub(super) fn row_upper_blob_bytes(row: &Row) -> u64 {
    let cells = row.cells.len() as u64;
    let refs = (row.clusters.len() + row.links.len() + row.underline.len()) as u64;
    ROW_HEAD_BYTES + cells * (RUN_ENTRY_BYTES + STYLE_WIRE_V2 as u64) + refs * RUN_ENTRY_BYTES
}

pub(super) fn row_cells_bytes(row: &Row) -> u64 {
    row.cells.capacity() as u64 * CELL_BYTES + size_of::<Row>() as u64
}

// ---- LZ4 ------------------------------------------------------------------

/// Reused codec scratch. One owner per pack job / cold read.
pub(super) struct Scratch {
    lz4_table: CompressTable,
    cand: Vec<u8>,
    dec: Vec<u8>,
}

impl Default for Scratch {
    fn default() -> Self {
        Self::new()
    }
}

impl Scratch {
    pub(crate) fn new() -> Self {
        Self {
            lz4_table: CompressTable::default(),
            cand: Vec::new(),
            dec: Vec::new(),
        }
    }

    #[allow(dead_code, reason = "used by the history store's tests")]
    pub(super) fn decode_scratch_capacity(&self) -> usize {
        self.dec.capacity()
    }
}

mod codec;
mod compress;
mod decode;
#[cfg(test)]
mod tests;

pub(super) use codec::{decoded_estimate, encode_chunk};
#[cfg(test)]
pub(super) use compress::TEXT_PROJ_UNCOMPRESSED_CAP;
pub(super) use compress::{
    TextProjection, append_text_projection, compress, decompress, try_build_text_projection,
};
pub(super) use decode::{TextScratch, append_chunk_text, decode_rows_range};
