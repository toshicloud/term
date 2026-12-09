use lz4_flex::block::{compress_into_with_table, decompress_into, get_maximum_output_size};

use crate::{Attr, Cell};

use super::*;

pub(super) fn validate_raw_len(cold: &Cold) -> Result<usize, CodecError> {
    let raw = cold.raw_len as u64;
    if raw > MAX_RAW_CHUNK_BYTES {
        return Err(CodecError::RawLenTooLarge);
    }
    if raw > cold.bytes.len() as u64 * LZ4_MAX_RATIO + RAW_LEN_RATIO_SLACK {
        return Err(CodecError::RawLenInconsistent);
    }
    Ok(raw as usize)
}

pub(crate) fn compress(blob: &[u8], sc: &mut Scratch) -> Result<Option<Cold>, CodecError> {
    if blob.is_empty() {
        return Ok(None);
    }
    let cap = get_maximum_output_size(blob.len());
    if sc.cand.capacity() < cap {
        sc.cand = Vec::with_capacity(cap);
    }
    sc.cand.resize(cap, 0);
    let n = match compress_into_with_table(blob, &mut sc.cand[..cap], &mut sc.lz4_table) {
        Ok(n) => n,
        Err(e) => {
            sc.cand.clear();
            return Err(CodecError::Lz4Compress(e));
        }
    };
    if n >= blob.len() {
        sc.cand.clear();
        return Ok(None);
    }
    let bytes = sc.cand[..n].to_vec();
    sc.cand.clear();
    Ok(Some(Cold {
        bytes,
        raw_len: blob.len() as u32,
    }))
}

pub(crate) fn decompress<'a>(cold: &Cold, sc: &'a mut Scratch) -> Result<&'a [u8], CodecError> {
    let raw = validate_raw_len(cold)?;
    if raw == 0 {
        return Ok(&[]);
    }
    if sc.dec.capacity() < raw {
        sc.dec = Vec::with_capacity(raw);
    }
    sc.dec.clear();
    sc.dec.resize(raw, 0);
    let n = decompress_into(&cold.bytes, &mut sc.dec[..raw]).map_err(CodecError::Lz4Decompress)?;
    if n != raw {
        sc.dec.clear();
        return Err(CodecError::OutputSizeMismatch);
    }
    Ok(&sc.dec[..raw])
}

// ---- Optional compressed UTF-8 export projection --------------------------

/// Uncompressed projection scratch ceiling. Checked **before** allocating
/// the UTF-8 `String`. Not an export-size limit: `append_history_text`
/// output may still grow as emitted.
pub(crate) const TEXT_PROJ_UNCOMPRESSED_CAP: usize = 256 << 10;

/// Private sidecar: LZ4(UTF-8 export of the packed live rows) plus a
/// row-boundary index so a later partial-front `skip` can take the surviving
/// suffix. Owned/retired with the matching packed/cold chunk.
pub(crate) struct TextProjection {
    pub cold: Cold,
    /// Start byte of each packed live row in uncompressed UTF-8, plus the
    /// total length as the final entry. Length is `row_count + 1`.
    pub row_off: Vec<u32>,
}

impl TextProjection {
    /// Heap of the sidecar only (compressed payload + index Vec).
    /// Inline `Option<TextProjection>` lives in `Chunk` and is counted once
    /// via `chunks.capacity() * size_of::<Chunk>()`.
    pub(crate) fn heap_bytes(&self) -> u64 {
        self.cold.bytes.capacity() as u64 + self.row_off.capacity() as u64 * 4
    }

    /// Extra bytes charged against the raw-resident lower bound at pack time.
    /// Conservative vs heap: includes the compressed `Cold` Vec header slack
    /// already in `heap_bytes`; does **not** re-charge the inline Option.
    pub(crate) fn admission_charge(&self) -> u64 {
        self.heap_bytes()
    }

    /// Size of the `Option<TextProjection>` slot present on every sealed
    /// chunk, including raw/off bodies that hold `None`.
    #[allow(dead_code, reason = "consumed by the history store's chunk accounting")]
    pub(crate) fn option_slot_bytes() -> u64 {
        size_of::<Option<TextProjection>>() as u64
    }
}

fn text_proj_cap(caps: ChunkCaps) -> usize {
    TEXT_PROJ_UNCOMPRESSED_CAP.min(caps.max_encoded_bytes as usize)
}

/// Exact export-byte count of one row (`append_text(0..used)` + hard newline).
/// Used to refuse the projection String before it is allocated.
fn row_export_text_len(row: &Row) -> usize {
    let mut n = 0usize;
    let cell_len = row.cells.len();
    let end = row.used;
    for col in 0..end.min(cell_len) {
        if row.cells[col].attrs.contains(Attr::WIDE_CONT) {
            continue;
        }
        if let Some(text) = row.clusters.get(&col) {
            n = n.saturating_add(text.len());
        } else {
            n = n.saturating_add(row.cells[col].glyph().len_utf8());
        }
    }
    if end > cell_len {
        let glyph = row.blank_cell().unwrap_or(Cell::EMPTY).glyph();
        n = n.saturating_add(glyph.len_utf8().saturating_mul(end - cell_len));
    }
    if !row.wrapped {
        n = n.saturating_add(1);
    }
    n
}

/// Build an optional compressed export projection from the same immutable
/// raw rows the pack job is encoding. Returns `None` on oversize, LZ4
/// non-win, index/storage bound, or count mismatch (lossless fallback).
pub(crate) fn try_build_text_projection(
    rows: &[Row],
    caps: ChunkCaps,
    sc: &mut Scratch,
) -> Option<TextProjection> {
    if rows.is_empty() {
        return None;
    }
    let cap = TEXT_PROJ_UNCOMPRESSED_CAP.min(caps.max_encoded_bytes as usize);
    let mut text_len = 0usize;
    for r in rows {
        text_len = text_len.saturating_add(row_export_text_len(r));
        if text_len > cap {
            return None;
        }
    }
    if text_len == 0 {
        return None;
    }
    let index_slots = rows.len().checked_add(1)?;
    let index_bytes = (index_slots as u64).saturating_mul(4);
    if index_bytes > caps.max_encoded_bytes {
        return None;
    }
    // Exact length from owned row text metadata — not a geometry product.
    // Fallible: OOM/cap refusal drops the sidecar instead of aborting pack.
    let mut text = String::new();
    text.try_reserve_exact(text_len).ok()?;
    let mut row_off = Vec::new();
    row_off.try_reserve_exact(index_slots).ok()?;
    for r in rows {
        row_off.push(text.len() as u32);
        r.append_text(&mut text, 0..r.used);
        if !r.wrapped {
            text.push('\n');
        }
    }
    row_off.push(text.len() as u32);
    if text.len() != text_len || row_off.len() != index_slots {
        return None;
    }
    let compressed = compress(text.as_bytes(), sc).ok().flatten()?;
    drop(text);
    let stored = compressed.bytes.capacity() as u64 + row_off.capacity() as u64 * 4;
    if stored > caps.max_encoded_bytes || stored >= text_len as u64 {
        return None;
    }
    if compressed.raw_len as usize > cap {
        return None;
    }
    Some(TextProjection {
        cold: compressed,
        row_off,
    })
}

/// Structural checks before any decoder allocation. `out` is not touched.
fn validate_text_projection(
    proj: &TextProjection,
    skip: u32,
    expected_rows: u32,
    caps: ChunkCaps,
) -> Result<(usize, usize), FormatError> {
    let cap = text_proj_cap(caps);
    if expected_rows as usize > caps.max_rows {
        return Err(FormatError::BadCount);
    }
    let offs = &proj.row_off;
    if offs.len() != expected_rows as usize + 1 {
        return Err(FormatError::BadCount);
    }
    if skip as usize > expected_rows as usize {
        return Err(FormatError::BadOffset);
    }
    if offs[0] != 0 {
        return Err(FormatError::BadOffset);
    }
    for w in offs.windows(2) {
        if w[1] < w[0] {
            return Err(FormatError::BadOffset);
        }
    }
    let Some(&last_off) = offs.last() else {
        return Err(FormatError::BadOffset);
    };
    let raw_len = last_off as usize;
    if raw_len != proj.cold.raw_len as usize {
        return Err(FormatError::BadLength);
    }
    if raw_len > cap {
        return Err(FormatError::BadLength);
    }
    let stored = proj.heap_bytes();
    if stored > caps.max_encoded_bytes {
        return Err(FormatError::BadLength);
    }
    if raw_len as u64 > proj.cold.bytes.len() as u64 * LZ4_MAX_RATIO + RAW_LEN_RATIO_SLACK {
        return Err(FormatError::BadLength);
    }
    let start = offs[skip as usize] as usize;
    if start > raw_len {
        return Err(FormatError::BadOffset);
    }
    Ok((start, raw_len))
}

/// Decode the projection into `sc.dec` only after the 256 KiB cap is known.
fn decompress_text_projection<'a>(
    cold: &Cold,
    raw_len: usize,
    sc: &'a mut Scratch,
) -> Result<&'a [u8], FormatError> {
    if raw_len == 0 {
        return Ok(&[]);
    }
    if sc.dec.capacity() < raw_len {
        sc.dec = Vec::with_capacity(raw_len);
    }
    sc.dec.clear();
    sc.dec.resize(raw_len, 0);
    let n =
        decompress_into(&cold.bytes, &mut sc.dec[..raw_len]).map_err(|_| FormatError::BadLength)?;
    if n != raw_len {
        sc.dec.clear();
        return Err(FormatError::BadLength);
    }
    Ok(&sc.dec[..raw_len])
}

/// Decode/append the surviving UTF-8 suffix. `expected_rows` must match the
/// packed chunk's encoded row count. Caps and index are checked **before**
/// decoder allocation. On `Err`, `out` is not appended to.
pub(crate) fn append_text_projection(
    proj: &TextProjection,
    skip: u32,
    expected_rows: u32,
    caps: ChunkCaps,
    sc: &mut Scratch,
    out: &mut String,
) -> Result<(), FormatError> {
    let (start, raw_len) = validate_text_projection(proj, skip, expected_rows, caps)?;
    let bytes = decompress_text_projection(&proj.cold, raw_len, sc)?;
    let s = std::str::from_utf8(bytes).map_err(|_| FormatError::BadLength)?;
    for off in &proj.row_off {
        if !s.is_char_boundary(*off as usize) {
            return Err(FormatError::BadOffset);
        }
    }
    // Exact remaining suffix from the owned index, not geometry speculation.
    let additional = s.len() - start;
    let _ = out.try_reserve(additional);
    out.push_str(&s[start..]);
    Ok(())
}
