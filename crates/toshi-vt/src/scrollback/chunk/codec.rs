use std::collections::HashMap;

use crate::Cell;

use super::decode::{Header, decode_rows_range, parse_row_head};
use super::*;

// ---- Encode ---------------------------------------------------------------

struct TempBudget {
    remaining: i64,
}

impl TempBudget {
    fn charge(&mut self, bytes: u64) -> Result<(), EncodeError> {
        self.remaining -= bytes as i64;
        if self.remaining < 0 {
            Err(EncodeError::TooLarge)
        } else {
            Ok(())
        }
    }
}

/// Encode rows with all caps enforced before the writes that would cross
/// them. Interning hash-map heap is codec-owned; only known items are charged.
pub(crate) fn encode_chunk(
    rows: &[Row],
    cols: u16,
    caps: ChunkCaps,
) -> Result<PackedChunk, EncodeError> {
    if rows.len() > u16::MAX as usize || rows.len() > caps.max_rows {
        return Err(EncodeError::BadRow);
    }
    let cells: usize = rows.iter().map(|r| r.cells.len()).sum();
    if cells > caps.max_cells {
        return Err(EncodeError::BadRow);
    }
    let refs_total: usize = rows
        .iter()
        .map(|r| r.clusters.len() + r.links.len() + r.underline.len())
        .sum();
    if refs_total > caps.max_map_entries {
        return Err(EncodeError::BadRow);
    }
    let mut blob_upper: u64 = HEADER_LEN as u64 + rows.len() as u64 * DIR_ENTRY_BYTES;
    for row in rows {
        blob_upper = blob_upper
            .checked_add(row_upper_blob_bytes(row))
            .ok_or(EncodeError::TooLarge)?;
    }
    if blob_upper > caps.max_encoded_bytes {
        return Err(EncodeError::TooLarge);
    }
    let mut temp = TempBudget {
        remaining: caps.max_temp_bytes as i64,
    };
    temp.charge(HEADER_LEN as u64 + rows.len() as u64 * DIR_ENTRY_BYTES)?;

    let mut styles: Vec<(u32, u32, u32)> = Vec::new();
    let mut style_ids: HashMap<(u32, u32, u32), u32> = HashMap::new();
    let mut clusters: Vec<Arc<str>> = Vec::new();
    let mut cluster_ids: HashMap<Arc<str>, u32> = HashMap::new();
    let mut links: Vec<Arc<str>> = Vec::new();
    let mut link_ids: HashMap<Arc<str>, u32> = HashMap::new();
    let mut cref: Vec<(u16, u16, u32)> = Vec::new();
    let mut lref: Vec<(u16, u16, u32)> = Vec::new();
    let mut uref: Vec<(u16, u16, u32)> = Vec::new();
    let mut row_data: Vec<u8> = Vec::new();
    let mut row_offs: Vec<u32> = Vec::with_capacity(rows.len());

    for (ri, row) in rows.iter().enumerate() {
        if row.cells.len() > MAX_CELLS_PER_ROW
            || row.clusters.iter().any(|(c, _)| *c > u16::MAX as usize)
            || row.links.iter().any(|(c, _)| *c > u16::MAX as usize)
            || row.underline.iter().any(|(c, _)| *c > u16::MAX as usize)
        {
            return Err(EncodeError::BadRow);
        }
        row_data
            .try_reserve_exact(row_upper_blob_bytes(row) as usize)
            .map_err(|_| EncodeError::TooLarge)?;
        let rel = row_data.len();
        if rel > u32::MAX as usize {
            return Err(EncodeError::TooLarge);
        }
        row_offs.push(rel as u32);
        let ri16 = ri as u16;

        temp.charge(ROW_HEAD_BYTES)?;
        row_data.extend_from_slice(&(row.cells.len() as u32).to_le_bytes());
        row_data.extend_from_slice(&(row.used as u32).to_le_bytes());
        let mut flags = 0u8;
        if row.wrapped {
            flags |= 0b01;
        }
        let blank = row.blank_cell();
        if blank.is_some() {
            flags |= 0b10;
        }
        row_data.push(flags);
        if let Some(b) = blank {
            row_data.extend_from_slice(&b.ch.to_le_bytes());
            row_data.extend_from_slice(&b.fg.0.to_le_bytes());
            row_data.extend_from_slice(&b.bg.0.to_le_bytes());
            row_data.extend_from_slice(&b.attrs.0.to_le_bytes());
        }

        let mut i = 0usize;
        while i < row.cells.len() {
            let cell = row.cells[i];
            let sid = intern_style(
                &mut styles,
                &mut style_ids,
                cell,
                caps.max_map_entries,
                &mut temp,
            )?;
            let mut run = 1usize;
            while i + run < row.cells.len() {
                let n = row.cells[i + run];
                if n.ch == cell.ch && n.fg == cell.fg && n.bg == cell.bg && n.attrs == cell.attrs {
                    run += 1;
                    if run == u16::MAX as usize {
                        break;
                    }
                } else {
                    break;
                }
            }
            temp.charge(RUN_ENTRY_BYTES)?;
            row_data.extend_from_slice(&(sid as u16).to_le_bytes());
            row_data.extend_from_slice(&(run as u16).to_le_bytes());
            row_data.extend_from_slice(&cell.ch.to_le_bytes());
            i += run;
        }

        temp.charge(
            (row.clusters.len() + row.links.len() + row.underline.len()) as u64 * RUN_ENTRY_BYTES,
        )?;
        for (col, s) in &row.clusters {
            let idx = intern_str(&mut clusters, &mut cluster_ids, s, &mut temp)?;
            cref.push((ri16, *col as u16, idx));
        }
        for (col, s) in &row.links {
            let idx = intern_str(&mut links, &mut link_ids, s, &mut temp)?;
            lref.push((ri16, *col as u16, idx));
        }
        for (col, color) in &row.underline {
            uref.push((ri16, *col as u16, color.0));
        }
    }

    let style_bytes = styles.len() * STYLE_WIRE_V2;
    let dir_bytes = rows.len() * 4;
    let style_off = HEADER_LEN;
    let dir_off = style_off + style_bytes;
    let rows_off = dir_off + dir_bytes;
    let cref_off = rows_off + row_data.len();
    let lref_off = cref_off + cref.len() * 8;
    let uref_off = lref_off + lref.len() * 8;
    let total = uref_off + uref.len() * 8;
    if total as u64 > caps.max_encoded_bytes || total > u32::MAX as usize {
        return Err(EncodeError::TooLarge);
    }

    let mut blob: Vec<u8> = Vec::new();
    blob.try_reserve_exact(total)
        .map_err(|_| EncodeError::TooLarge)?;
    blob.extend_from_slice(&MAGIC);
    blob.push(VERSION);
    blob.push(0);
    blob.extend_from_slice(&cols.to_le_bytes());
    blob.extend_from_slice(&(rows.len() as u32).to_le_bytes());
    blob.extend_from_slice(&(styles.len() as u32).to_le_bytes());
    blob.extend_from_slice(&(clusters.len() as u32).to_le_bytes());
    blob.extend_from_slice(&(links.len() as u32).to_le_bytes());
    blob.extend_from_slice(&(cref.len() as u32).to_le_bytes());
    blob.extend_from_slice(&(lref.len() as u32).to_le_bytes());
    blob.extend_from_slice(&(style_off as u32).to_le_bytes());
    blob.extend_from_slice(&(dir_off as u32).to_le_bytes());
    blob.extend_from_slice(&(rows_off as u32).to_le_bytes());
    blob.extend_from_slice(&(cref_off as u32).to_le_bytes());
    blob.extend_from_slice(&(lref_off as u32).to_le_bytes());
    blob.extend_from_slice(&(total as u32).to_le_bytes());
    blob.extend_from_slice(&(uref_off as u32).to_le_bytes());
    blob.extend_from_slice(&(uref.len() as u32).to_le_bytes());
    for (fg, bg, attrs) in &styles {
        blob.extend_from_slice(&fg.to_le_bytes());
        blob.extend_from_slice(&bg.to_le_bytes());
        blob.extend_from_slice(&attrs.to_le_bytes());
    }
    for o in &row_offs {
        let abs = (rows_off as u64)
            .checked_add(*o as u64)
            .ok_or(EncodeError::TooLarge)?;
        if abs > u32::MAX as u64 {
            return Err(EncodeError::TooLarge);
        }
        blob.extend_from_slice(&(abs as u32).to_le_bytes());
    }
    blob.extend_from_slice(&row_data);
    for (row, col, idx) in &cref {
        blob.extend_from_slice(&row.to_le_bytes());
        blob.extend_from_slice(&col.to_le_bytes());
        blob.extend_from_slice(&idx.to_le_bytes());
    }
    for (row, col, idx) in &lref {
        blob.extend_from_slice(&row.to_le_bytes());
        blob.extend_from_slice(&col.to_le_bytes());
        blob.extend_from_slice(&idx.to_le_bytes());
    }
    for (row, col, color) in &uref {
        blob.extend_from_slice(&row.to_le_bytes());
        blob.extend_from_slice(&col.to_le_bytes());
        blob.extend_from_slice(&color.to_le_bytes());
    }
    debug_assert_eq!(blob.len(), total);
    Ok(PackedChunk {
        blob,
        clusters,
        links,
    })
}

fn intern_style(
    styles: &mut Vec<(u32, u32, u32)>,
    ids: &mut HashMap<(u32, u32, u32), u32>,
    cell: Cell,
    max_styles: usize,
    temp: &mut TempBudget,
) -> Result<u32, EncodeError> {
    let key = (cell.fg.0, cell.bg.0, cell.attrs.0);
    if let Some(id) = ids.get(&key) {
        return Ok(*id);
    }
    if styles.len() >= u16::MAX as usize || styles.len() >= max_styles {
        return Err(EncodeError::StyleOverflow);
    }
    temp.charge(STYLE_WIRE_V2 as u64 + STYLE_TUPLE_BYTES)?;
    let id = styles.len() as u32;
    styles.push(key);
    ids.insert(key, id);
    Ok(id)
}

fn intern_str(
    table: &mut Vec<Arc<str>>,
    ids: &mut HashMap<Arc<str>, u32>,
    s: &Arc<str>,
    temp: &mut TempBudget,
) -> Result<u32, EncodeError> {
    if let Some(id) = ids.get(s) {
        return Ok(*id);
    }
    temp.charge(TABLE_ENTRY_BYTES)?;
    let id = table.len() as u32;
    table.push(s.clone());
    ids.insert(s.clone(), id);
    Ok(id)
}

// ---- Decode ---------------------------------------------------------------

pub(crate) fn decoded_estimate(blob: &[u8]) -> Result<u64, FormatError> {
    let h = Header::parse(blob)?;
    let mut total = h.row_count as u64 * size_of::<Row>() as u64;
    total = total
        .checked_add(h.style_count as u64 * STYLE_TUPLE_BYTES)
        .ok_or(FormatError::BadLength)?;
    for r in 0..h.row_count {
        let off = h.row_offset(blob, r)?;
        let (cells_len, _used, _has_blank, _cur) = parse_row_head(blob, off)?;
        total = total
            .checked_add(cells_len as u64 * CELL_BYTES)
            .ok_or(FormatError::BadLength)?;
    }
    Ok(total)
}

/// Full-chunk decode (reflow path).
#[allow(dead_code, reason = "decode entry point exercised by chunk.rs tests")]
pub(super) fn decode_chunk(
    blob: &[u8],
    clusters: &[Arc<str>],
    links: &[Arc<str>],
    caps: ChunkCaps,
    budget: &mut DecodeBudget,
) -> Result<Vec<Row>, FormatError> {
    decode_rows_range(blob, clusters, links, 0, u32::MAX, caps, budget)
}
