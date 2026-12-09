use crate::{Attr, Cell, Rgb};

use super::*;

/// Guarantees established by the shared checked structural walk.
struct ValidatedChunk {
    header: Header,
    #[allow(dead_code)]
    full_cells: usize,
}

/// One checked structural/row/ref validation walk shared by BOTH the
/// materializing (`decode_rows_range`) and streaming (`append_chunk_text`)
/// readers. Validates: blob ceiling, header layout and offsets, caps (rows,
/// styles, cells, map entries), directory monotonicity, per-row `cells_len`
/// and `used` bounds, the aggregate cell count, sidecar table lengths,
/// cluster/link reference bounds, and strict row-major unique cluster-ref
/// ordering (so map insertion and streaming cursors agree). No allocation.
fn validate_chunk(
    blob: &[u8],
    clusters: &[Arc<str>],
    links: &[Arc<str>],
    caps: ChunkCaps,
) -> Result<ValidatedChunk, FormatError> {
    if blob.len() as u64 > MAX_ENCODED_BLOB_BYTES {
        return Err(FormatError::BadLength);
    }
    let h = Header::parse(blob)?;
    if h.cluster_table_len as usize != clusters.len() || h.link_table_len as usize != links.len() {
        return Err(FormatError::BadCount);
    }
    if h.row_count as usize > caps.max_rows {
        return Err(FormatError::BadCount);
    }
    let style_wire = (h.style_count as usize)
        .checked_mul(h.style_tuple_bytes())
        .ok_or(FormatError::BadCount)?;
    if h.style_count as usize > caps.max_cells {
        return Err(FormatError::BadCount);
    }
    let _ = check_slice(blob, h.style_off, style_wire)?;
    let uref_count = if h.version >= VERSION {
        h.uref_count
    } else {
        0
    };
    let total_refs = (h.cluster_refs as usize)
        .checked_add(h.link_refs as usize)
        .and_then(|n| n.checked_add(uref_count as usize))
        .ok_or(FormatError::BadCount)?;
    if total_refs > caps.max_map_entries {
        return Err(FormatError::MapEntriesExceeded);
    }
    // Directory, row heads, aggregate cells.
    let rows_end = h.cref_off as usize;
    let mut prev_off = h.rows_off as usize;
    let mut full_cells: usize = 0;
    for r in 0..h.row_count {
        let off = h.row_offset(blob, r)?;
        if off != prev_off || off < h.rows_off as usize || off >= rows_end {
            return Err(FormatError::BadOffset);
        }
        let next = if r + 1 < h.row_count {
            h.row_offset(blob, r + 1)?
        } else {
            rows_end
        };
        if next <= off || next > rows_end {
            return Err(FormatError::BadOffset);
        }
        prev_off = next;
        let (cells_len, used, _has_blank, _cur) = parse_row_head(blob, off)?;
        if cells_len as usize > MAX_CELLS_PER_ROW || used as usize > MAX_CELLS_PER_ROW {
            return Err(FormatError::BadLength);
        }
        full_cells = full_cells
            .checked_add(cells_len as usize)
            .ok_or(FormatError::BadLength)?;
    }
    if full_cells > caps.max_cells {
        return Err(FormatError::BadCount);
    }
    // References: bounds, and strict cluster ordering (row-major, unique
    // (row, col) ascending). Links are validated even though text ignores
    // them.
    let cr = check_slice(
        blob,
        h.cref_off,
        (h.cluster_refs as usize)
            .checked_mul(8)
            .ok_or(FormatError::BadCount)?,
    )?;
    let mut prev_key: Option<(u16, u16)> = None;
    for i in 0..h.cluster_refs as usize {
        let o = cr.start + i * 8;
        let row = read_u16(blob, o)?;
        let col = read_u16(blob, o + 2)?;
        let idx = read_u32(blob, o + 4)? as usize;
        if row as u32 >= h.row_count || idx >= clusters.len() {
            return Err(FormatError::BadCount);
        }
        if let Some(prev) = prev_key
            && (row, col) <= prev
        {
            return Err(FormatError::BadCount);
        }
        prev_key = Some((row, col));
    }
    let lr = check_slice(
        blob,
        h.lref_off,
        (h.link_refs as usize)
            .checked_mul(8)
            .ok_or(FormatError::BadCount)?,
    )?;
    for i in 0..h.link_refs as usize {
        let o = lr.start + i * 8;
        let row = read_u16(blob, o)?;
        let idx = read_u32(blob, o + 4)? as usize;
        if row as u32 >= h.row_count || idx >= links.len() {
            return Err(FormatError::BadCount);
        }
    }
    if h.version >= VERSION && uref_count > 0 {
        let ur = check_slice(
            blob,
            h.uref_off,
            (uref_count as usize)
                .checked_mul(8)
                .ok_or(FormatError::BadCount)?,
        )?;
        for i in 0..uref_count as usize {
            let o = ur.start + i * 8;
            let row = read_u16(blob, o)?;
            if row as u32 >= h.row_count {
                return Err(FormatError::BadCount);
            }
        }
    }
    Ok(ValidatedChunk {
        header: h,
        full_cells,
    })
}

/// Decode only `[row_start, row_end)` rows of a chunk; used by viewport reads
/// so a scan touches each chunk once and a viewport touches only intersecting
/// chunks.
pub(crate) fn decode_rows_range(
    blob: &[u8],
    clusters: &[Arc<str>],
    links: &[Arc<str>],
    row_start: u32,
    row_end: u32,
    caps: ChunkCaps,
    budget: &mut DecodeBudget,
) -> Result<Vec<Row>, FormatError> {
    let v = validate_chunk(blob, clusters, links, caps)?;
    let h = v.header;
    let start = row_start.min(h.row_count);
    let end = row_end.min(h.row_count);
    if end <= start {
        return Ok(Vec::new());
    }

    // Selected-cell budget preflight (structure already validated).
    let style_w = h.style_tuple_bytes();
    let style_wire = (h.style_count as usize)
        .checked_mul(style_w)
        .ok_or(FormatError::BadCount)?;
    let rows_end = h.cref_off as usize;
    let mut selected_cells: usize = 0;
    for r in start..end {
        let off = h.row_offset(blob, r)?;
        let (cells_len, _used, _has_blank, _cur) = parse_row_head(blob, off)?;
        selected_cells = selected_cells
            .checked_add(cells_len as usize)
            .ok_or(FormatError::BadLength)?;
    }

    // Known allocations charged before use (selected subset only).
    budget.charge_bytes((end - start) as u64 * size_of::<Row>() as u64)?;
    budget.charge_bytes(selected_cells as u64 * CELL_BYTES)?;
    budget.charge_bytes(h.style_count as u64 * STYLE_TUPLE_BYTES)?;
    let mut rows: Vec<Row> = Vec::new();
    rows.try_reserve_exact((end - start) as usize)
        .map_err(|_| FormatError::BadLength)?;
    let sr = check_slice(blob, h.style_off, style_wire)?;
    let mut styles: Vec<(u32, u32, u32)> = Vec::new();
    styles
        .try_reserve_exact(h.style_count as usize)
        .map_err(|_| FormatError::BadLength)?;
    for i in 0..h.style_count as usize {
        let o = sr.start + i * style_w;
        styles.push(read_style_tuple(blob, o, h.version)?);
    }

    // Construction (structure validated by the shared walk).
    for r in start..end {
        let off = h.row_offset(blob, r)?;
        let next = if r + 1 < h.row_count {
            h.row_offset(blob, r + 1)?
        } else {
            rows_end
        };
        let payload = &blob[off..next];
        let row = decode_row(payload, &styles, h.version)?;
        rows.push(row);
    }

    // Refs: validated against the full chunk row count and charged before any
    // map insertion; only rows inside the range are inserted. Map heap bytes
    // are explicitly unmeasured (entry count capped only).
    apply_refs(
        blob,
        h.cref_off,
        h.cluster_refs,
        clusters,
        &mut rows,
        start,
        end,
        true,
        budget,
    )?;
    apply_refs(
        blob,
        h.lref_off,
        h.link_refs,
        links,
        &mut rows,
        start,
        end,
        false,
        budget,
    )?;
    if h.version >= VERSION {
        apply_underline_refs(
            blob,
            h.uref_off,
            h.uref_count,
            &mut rows,
            start,
            end,
            budget,
        )?;
    }
    Ok(rows)
}

#[allow(clippy::too_many_arguments)]
fn apply_refs(
    blob: &[u8],
    off: u32,
    count: u32,
    table: &[Arc<str>],
    rows: &mut [Row],
    row_start: u32,
    row_end: u32,
    cluster: bool,
    budget: &mut DecodeBudget,
) -> Result<(), FormatError> {
    let bytes = (count as usize)
        .checked_mul(8)
        .ok_or(FormatError::BadCount)?;
    let r = check_slice(blob, off, bytes)?;
    // Bounds/order were validated by the shared walk; charge selected entries
    // before insertion.
    let mut selected = 0usize;
    for i in 0..count as usize {
        let o = r.start + i * 8;
        let row = read_u16(blob, o)? as u32;
        if row >= row_start && row < row_end {
            selected += 1;
        }
    }
    budget.charge_map_entries(selected)?;
    for i in 0..count as usize {
        let o = r.start + i * 8;
        let row = read_u16(blob, o)? as u32;
        let col = read_u16(blob, o + 2)? as usize;
        let idx = read_u32(blob, o + 4)? as usize;
        if row < row_start || row >= row_end {
            continue;
        }
        let map = if cluster {
            &mut rows[(row - row_start) as usize].clusters
        } else {
            &mut rows[(row - row_start) as usize].links
        };
        map.insert(col, table[idx].clone());
    }
    Ok(())
}

fn apply_underline_refs(
    blob: &[u8],
    off: u32,
    count: u32,
    rows: &mut [Row],
    row_start: u32,
    row_end: u32,
    budget: &mut DecodeBudget,
) -> Result<(), FormatError> {
    if count == 0 {
        return Ok(());
    }
    let bytes = (count as usize)
        .checked_mul(8)
        .ok_or(FormatError::BadCount)?;
    let r = check_slice(blob, off, bytes)?;
    let mut selected = 0usize;
    for i in 0..count as usize {
        let row = read_u16(blob, r.start + i * 8)? as u32;
        if row >= row_start && row < row_end {
            selected += 1;
        }
    }
    budget.charge_map_entries(selected)?;
    for i in 0..count as usize {
        let o = r.start + i * 8;
        let row = read_u16(blob, o)? as u32;
        let col = read_u16(blob, o + 2)? as usize;
        let color = Rgb(read_u32(blob, o + 4)?);
        if row < row_start || row >= row_end {
            continue;
        }
        rows[(row - row_start) as usize]
            .underline
            .insert(col, color);
    }
    Ok(())
}

fn decode_row(payload: &[u8], styles: &[(u32, u32, u32)], version: u8) -> Result<Row, FormatError> {
    let (cells_len, used, has_blank, mut cur) = parse_row_head(payload, 0)?;
    let cells_len = cells_len as usize;
    if cells_len > MAX_CELLS_PER_ROW {
        return Err(FormatError::BadLength);
    }
    let mut blank = None;
    if has_blank {
        let (cell, end) = read_blank_cell(payload, cur, version)?;
        blank = Some(cell);
        cur = end;
    }
    // Cells are preflight-charged by `decode_rows_range` before construction;
    // only the exact reservation happens here.
    let mut cells: Vec<Cell> = Vec::new();
    cells
        .try_reserve_exact(cells_len)
        .map_err(|_| FormatError::BadLength)?;
    let mut covered = 0usize;
    while covered < cells_len {
        let r = check_slice(payload, cur as u32, 8)?;
        let style_id = read_u16(payload, r.start)? as usize;
        let run_len = read_u16(payload, r.start + 2)? as usize;
        let ch = read_u32(payload, r.start + 4)?;
        if run_len == 0 || style_id >= styles.len() || covered + run_len > cells_len {
            return Err(FormatError::BadRun);
        }
        let (fg, bg, attrs) = styles[style_id];
        let cell = Cell {
            ch,
            fg: Rgb(fg),
            bg: Rgb(bg),
            attrs: Attr(attrs),
        };
        for _ in 0..run_len {
            cells.push(cell);
        }
        covered += run_len;
        cur = r.end;
    }
    if cur != payload.len() {
        return Err(FormatError::BadLength);
    }
    let wrapped = parse_flags_wrapped(payload, 0)?;
    let mut row = match blank {
        Some(b) => Row::new(0, b),
        None => {
            let mut r = Row::new(0, Cell::EMPTY);
            r.invalidate_padding_color(Cell {
                ch: 1,
                fg: Rgb::DEFAULT_FG,
                bg: Rgb::DEFAULT_BG,
                attrs: Attr(0),
            });
            r
        }
    };
    row.cells = cells;
    row.used = used as usize;
    row.wrapped = wrapped;
    Ok(row)
}

/// Reusable scratch for the streaming text visitor. Bounded by one chunk:
/// parsed style table, cluster/link references and a cold decompression
/// buffer. No `Row`, cell Vec or map is materialized.
#[derive(Default)]
pub(crate) struct TextScratch {
    styles: Vec<(u32, u32, u32)>,
    cluster_refs: Vec<(u16, u16, u32)>,
}

/// Append the exact historical text of one encoded chunk to `out` without
/// materializing rows. Validation is the same checked format walk as
/// `decode_rows_range`: header/offset bounds, style ids, exact run sums,
/// sidecar table lengths and every cluster/link reference (links are
/// validated even though they contribute no text). Skipped logical rows are
/// parsed but not emitted. Malformed input returns `Err`, never truncates
/// silently.
#[allow(clippy::too_many_arguments)]
pub(crate) fn append_chunk_text(
    blob: &[u8],
    clusters: &[Arc<str>],
    links: &[Arc<str>],
    skip: u32,
    caps: ChunkCaps,
    sc: &mut TextScratch,
    out: &mut String,
) -> Result<(), FormatError> {
    // Same checked structural/row/ref walk as the materializing reader.
    let v = validate_chunk(blob, clusters, links, caps)?;
    let h = v.header;
    let style_w = h.style_tuple_bytes();
    let style_wire = (h.style_count as usize)
        .checked_mul(style_w)
        .ok_or(FormatError::BadCount)?;
    let sr = check_slice(blob, h.style_off, style_wire)?;
    sc.styles.clear();
    sc.styles
        .try_reserve_exact(h.style_count as usize)
        .map_err(|_| FormatError::BadLength)?;
    for i in 0..h.style_count as usize {
        let o = sr.start + i * style_w;
        sc.styles.push(read_style_tuple(blob, o, h.version)?);
    }
    // Cluster refs are row-major and unique (enforced by the shared walk), so
    // a forward cursor is exact.
    sc.cluster_refs.clear();
    sc.cluster_refs
        .try_reserve_exact(h.cluster_refs as usize)
        .map_err(|_| FormatError::BadLength)?;
    let cr = check_slice(
        blob,
        h.cref_off,
        (h.cluster_refs as usize)
            .checked_mul(8)
            .ok_or(FormatError::BadCount)?,
    )?;
    for i in 0..h.cluster_refs as usize {
        let o = cr.start + i * 8;
        sc.cluster_refs.push((
            read_u16(blob, o)?,
            read_u16(blob, o + 2)?,
            read_u32(blob, o + 4)?,
        ));
    }

    let rows_end = h.cref_off as usize;
    let mut prev_off = h.rows_off as usize;
    let mut ref_cursor = 0usize;
    for r in 0..h.row_count {
        let off = h.row_offset(blob, r)?;
        if off != prev_off || off < h.rows_off as usize || off >= rows_end {
            return Err(FormatError::BadOffset);
        }
        let next = if r + 1 < h.row_count {
            h.row_offset(blob, r + 1)?
        } else {
            rows_end
        };
        if next <= off || next > rows_end {
            return Err(FormatError::BadOffset);
        }
        prev_off = next;
        let payload = &blob[off..next];
        let (cells_len, used, has_blank, mut cur) = parse_row_head(payload, 0)?;
        let cells_len = cells_len as usize;
        let used = used as usize;
        if cells_len > MAX_CELLS_PER_ROW || used > MAX_CELLS_PER_ROW {
            return Err(FormatError::BadLength);
        }
        let mut blank = None;
        if has_blank {
            let (cell, end) = read_blank_cell(payload, cur, h.version)?;
            blank = Some(cell);
            cur = end;
        }
        // Cluster refs are row-major; advance past earlier rows and keep a
        // cursor for this row.
        while ref_cursor < sc.cluster_refs.len() && (sc.cluster_refs[ref_cursor].0 as u32) < r {
            ref_cursor += 1;
        }
        let emit = r >= skip;
        let mut covered = 0usize;
        let mut col = 0usize;
        while covered < cells_len {
            let sl = check_slice(payload, cur as u32, 8)?;
            let style_id = read_u16(payload, sl.start)? as usize;
            let run_len = read_u16(payload, sl.start + 2)? as usize;
            let ch = read_u32(payload, sl.start + 4)?;
            if run_len == 0 || style_id >= sc.styles.len() || covered + run_len > cells_len {
                return Err(FormatError::BadRun);
            }
            let attrs = sc.styles[style_id].2;
            if emit {
                for k in 0..run_len {
                    let c = col + k;
                    if c >= used {
                        break;
                    }
                    if Attr(attrs).contains(Attr::WIDE_CONT) {
                        continue;
                    }
                    while ref_cursor < sc.cluster_refs.len()
                        && sc.cluster_refs[ref_cursor].0 as u32 == r
                        && (sc.cluster_refs[ref_cursor].1 as usize) < c
                    {
                        ref_cursor += 1;
                    }
                    if ref_cursor < sc.cluster_refs.len()
                        && sc.cluster_refs[ref_cursor].0 as u32 == r
                        && sc.cluster_refs[ref_cursor].1 as usize == c
                    {
                        out.push_str(&clusters[sc.cluster_refs[ref_cursor].2 as usize]);
                        ref_cursor += 1;
                    } else {
                        out.push(char::from_u32(ch).unwrap_or(' '));
                    }
                }
            }
            col += run_len;
            covered += run_len;
            cur = sl.end;
        }
        if cur != payload.len() {
            return Err(FormatError::BadLength);
        }
        // Skip any cluster refs beyond `used` for this row.
        while ref_cursor < sc.cluster_refs.len() && sc.cluster_refs[ref_cursor].0 as u32 == r {
            ref_cursor += 1;
        }
        if emit {
            // `Row::append_text` synthesizes the implicit tail through `used`
            // (the recorded blank cell) when `used > cells_len`; reproduce it
            // exactly instead of silently truncating.
            if used > cells_len {
                let glyph = blank.map(|b| b.glyph()).unwrap_or(' ');
                for _ in cells_len..used {
                    out.push(glyph);
                }
            }
            if !parse_flags_wrapped(payload, 0)? {
                out.push('\n');
            }
        }
    }
    Ok(())
}

pub(super) fn parse_row_head(
    payload: &[u8],
    at: usize,
) -> Result<(u32, u32, bool, usize), FormatError> {
    let cells_len = read_u32(payload, at)?;
    let used = read_u32(payload, at + 4)?;
    let flags = read_u8(payload, at + 8)?;
    Ok((cells_len, used, flags & 0b10 != 0, at + 9))
}

fn parse_flags_wrapped(payload: &[u8], at: usize) -> Result<bool, FormatError> {
    Ok(read_u8(payload, at + 8)? & 0b01 != 0)
}

pub(super) struct Header {
    pub(super) version: u8,
    pub(super) row_count: u32,
    pub(super) style_count: u32,
    pub(super) cluster_table_len: u32,
    pub(super) link_table_len: u32,
    pub(super) cluster_refs: u32,
    pub(super) link_refs: u32,
    pub(super) style_off: u32,
    pub(super) dir_off: u32,
    pub(super) rows_off: u32,
    pub(super) cref_off: u32,
    pub(super) lref_off: u32,
    pub(super) total_len: u32,
    pub(super) uref_off: u32,
    pub(super) uref_count: u32,
}

impl Header {
    pub(super) fn parse(blob: &[u8]) -> Result<Self, FormatError> {
        if blob.len() < HEADER_LEN {
            return Err(FormatError::Truncated);
        }
        if blob[0..4] != MAGIC {
            return Err(FormatError::BadMagic);
        }
        let version = blob[4];
        if !matches!(version, VERSION | VERSION_V1 | VERSION_V2) {
            return Err(FormatError::BadVersion);
        }
        let h = Header {
            version,
            row_count: read_u32(blob, 8)?,
            style_count: read_u32(blob, 12)?,
            cluster_table_len: read_u32(blob, 16)?,
            link_table_len: read_u32(blob, 20)?,
            cluster_refs: read_u32(blob, 24)?,
            link_refs: read_u32(blob, 28)?,
            style_off: read_u32(blob, 32)?,
            dir_off: read_u32(blob, 36)?,
            rows_off: read_u32(blob, 40)?,
            cref_off: read_u32(blob, 44)?,
            lref_off: read_u32(blob, 48)?,
            total_len: read_u32(blob, 52)?,
            uref_off: read_u32(blob, 56)?,
            uref_count: read_u32(blob, 60)?,
        };
        if h.total_len as usize != blob.len() {
            return Err(FormatError::BadLength);
        }
        if h.style_off != HEADER_LEN as u32
            || h.dir_off < h.style_off
            || h.rows_off < h.dir_off
            || h.cref_off < h.rows_off
            || h.lref_off < h.cref_off
            || h.lref_off as usize > blob.len()
        {
            return Err(FormatError::BadOffset);
        }
        if version >= VERSION && (h.uref_off < h.lref_off || h.uref_off as usize > blob.len()) {
            return Err(FormatError::BadOffset);
        }
        Ok(h)
    }

    fn style_tuple_bytes(&self) -> usize {
        if self.version >= 2 {
            STYLE_WIRE_V2
        } else {
            STYLE_WIRE_V1
        }
    }

    pub(super) fn row_offset(&self, blob: &[u8], i: u32) -> Result<usize, FormatError> {
        if i >= self.row_count {
            return Err(FormatError::BadCount);
        }
        let dir = check_slice(blob, self.dir_off, (self.row_count as usize) * 4)?;
        let off = read_u32(blob, dir.start + i as usize * 4)? as usize;
        if off < self.rows_off as usize || off > self.cref_off as usize {
            return Err(FormatError::BadOffset);
        }
        Ok(off)
    }
}

pub(super) fn check_slice(
    blob: &[u8],
    off: u32,
    len: usize,
) -> Result<std::ops::Range<usize>, FormatError> {
    let start = off as usize;
    let end = start.checked_add(len).ok_or(FormatError::BadOffset)?;
    if end > blob.len() {
        return Err(FormatError::Truncated);
    }
    Ok(start..end)
}

fn read_u8(b: &[u8], at: usize) -> Result<u8, FormatError> {
    b.get(at).copied().ok_or(FormatError::Truncated)
}

fn read_u16(b: &[u8], at: usize) -> Result<u16, FormatError> {
    let s = b.get(at..at + 2).ok_or(FormatError::Truncated)?;
    Ok(u16::from_le_bytes([s[0], s[1]]))
}

pub(super) fn read_u32(b: &[u8], at: usize) -> Result<u32, FormatError> {
    let s = b.get(at..at + 4).ok_or(FormatError::Truncated)?;
    Ok(u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}

fn read_style_tuple(blob: &[u8], o: usize, version: u8) -> Result<(u32, u32, u32), FormatError> {
    let fg = read_u32(blob, o)?;
    let bg = read_u32(blob, o + 4)?;
    let attrs = if version >= 2 {
        read_u32(blob, o + 8)?
    } else {
        read_u16(blob, o + 8)? as u32
    };
    Ok((fg, bg, attrs))
}

fn read_blank_cell(payload: &[u8], cur: usize, version: u8) -> Result<(Cell, usize), FormatError> {
    let width = if version >= 2 {
        BLANK_WIRE_V2
    } else {
        BLANK_WIRE_V1
    };
    let r = check_slice(payload, cur as u32, width)?;
    let ch = read_u32(payload, r.start)?;
    let fg = read_u32(payload, r.start + 4)?;
    let bg = read_u32(payload, r.start + 8)?;
    let attrs = if version >= 2 {
        read_u32(payload, r.start + 12)?
    } else {
        read_u16(payload, r.start + 12)? as u32
    };
    Ok((
        Cell {
            ch,
            fg: Rgb(fg),
            bg: Rgb(bg),
            attrs: Attr(attrs),
        },
        r.end,
    ))
}
