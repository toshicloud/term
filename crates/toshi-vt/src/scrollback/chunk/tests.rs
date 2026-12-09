use super::codec::decode_chunk;
use super::compress::validate_raw_len;
use super::decode::{Header, check_slice, read_u32};
use super::*;
use crate::{Attr, Cell, Rgb};

fn cell(ch: u32, fg: u32, bg: u32, attrs: u32) -> Cell {
    Cell {
        ch,
        fg: Rgb(fg),
        bg: Rgb(bg),
        attrs: Attr(attrs),
    }
}

fn sample_rows() -> Vec<Row> {
    let mut out = Vec::new();
    let mut r = Row::new(100, Cell::EMPTY);
    for (i, ch) in "hello world".chars().enumerate() {
        r.cells[i] = cell(ch as u32, 0x02000000, 0x03000000, 0);
    }
    r.used = 11;
    r.compact_redundant_tail();
    out.push(r);
    let mut r = Row::new(20, Cell::EMPTY);
    r.cells[0] = cell('界' as u32, 0x02000000, 0x03000000, Attr::WIDE);
    r.cells[1] = cell(0, 0x02000000, 0x03000000, Attr::WIDE_CONT);
    r.clusters.insert(0, Arc::from("界"));
    r.clusters.insert(0, Arc::from("e\u{301}"));
    r.links.insert(0, Arc::from("https://example.com/a"));
    r.links.insert(1, Arc::from("https://example.com/a"));
    r.used = 2;
    r.invalidate_padding_color(Cell::EMPTY);
    out.push(r);
    out
}

fn caps() -> ChunkCaps {
    ChunkCaps::default()
}

#[test]
fn roundtrip_and_range_decode() {
    let rows = sample_rows();
    let enc = encode_chunk(&rows, 100, caps()).unwrap();
    let mut budget = DecodeBudget::new(1 << 24, 1000);
    let dec = decode_chunk(&enc.blob, &enc.clusters, &enc.links, caps(), &mut budget).unwrap();
    assert_eq!(dec.len(), rows.len());
    assert_eq!(dec[0].cells, rows[0].cells);
    assert!(Arc::ptr_eq(
        dec[1].links.get(&0).unwrap(),
        dec[1].links.get(&1).unwrap()
    ));
    // Range decode returns only the requested rows.
    let mut budget = DecodeBudget::new(1 << 24, 1000);
    let one = decode_rows_range(
        &enc.blob,
        &enc.clusters,
        &enc.links,
        1,
        2,
        caps(),
        &mut budget,
    )
    .unwrap();
    assert_eq!(one.len(), 1);
    assert_eq!(one[0].cells, rows[1].cells);
    let mut budget = DecodeBudget::new(1 << 24, 1000);
    assert!(
        decode_rows_range(
            &enc.blob,
            &enc.clusters,
            &enc.links,
            2,
            2,
            caps(),
            &mut budget
        )
        .unwrap()
        .is_empty()
    );
}

#[test]
fn map_entries_are_counted_not_byte_charged() {
    let rows = sample_rows();
    let enc = encode_chunk(&rows, 100, caps()).unwrap();
    // Map entries fit, byte budget is ample: decode succeeds.
    let mut ok = DecodeBudget::new(1 << 24, 1000);
    assert!(decode_chunk(&enc.blob, &enc.clusters, &enc.links, caps(), &mut ok).is_ok());
    assert!(ok.map_entries >= 2);
    // Map entry cap smaller than the refs: rejected with the count error,
    // not a fabricated byte error.
    let mut small = DecodeBudget::new(1 << 24, 1);
    assert!(matches!(
        decode_chunk(&enc.blob, &enc.clusters, &enc.links, caps(), &mut small),
        Err(FormatError::MapEntriesExceeded)
    ));
}

#[test]
fn cold_roundtrip_and_corrupt_raw_len() {
    let rows = sample_rows();
    let enc = encode_chunk(&rows, 100, caps()).unwrap();
    let mut sc = Scratch::new();
    let cold = compress(&enc.blob, &mut sc).unwrap().expect("compresses");
    let raw = decompress(&cold, &mut sc).unwrap().to_vec();
    assert_eq!(raw, enc.blob);
    let mut bad = Cold {
        bytes: cold.bytes.clone(),
        raw_len: u32::MAX,
    };
    assert!(matches!(
        validate_raw_len(&bad),
        Err(CodecError::RawLenTooLarge)
    ));
    bad.raw_len = (bad.bytes.len() as u64 * LZ4_MAX_RATIO + 4096) as u32;
    assert!(matches!(
        validate_raw_len(&bad),
        Err(CodecError::RawLenInconsistent)
    ));
    assert!(sc.dec.capacity() <= enc.blob.len());
}

#[test]
fn text_reader_matches_rows_and_validates_malformed_input() {
    let rows = sample_rows();
    let enc = encode_chunk(&rows, 100, caps()).unwrap();
    let mut sc = TextScratch::default();
    let expected = |rows: &[Row]| -> String {
        let mut t = String::new();
        for r in rows {
            r.append_text(&mut t, 0..r.used);
            if !r.wrapped {
                t.push('\n');
            }
        }
        t
    };
    let mut text = String::new();
    append_chunk_text(
        &enc.blob,
        &enc.clusters,
        &enc.links,
        0,
        caps(),
        &mut sc,
        &mut text,
    )
    .expect("stream");
    assert_eq!(text, expected(&rows), "streamed text must equal row text");
    // Skipped prefix is parsed but not emitted.
    let mut skipped = String::new();
    append_chunk_text(
        &enc.blob,
        &enc.clusters,
        &enc.links,
        2,
        caps(),
        &mut sc,
        &mut skipped,
    )
    .expect("stream skip");
    assert_eq!(skipped, expected(&rows[2..]));
    // Every truncated prefix is rejected.
    for n in 0..enc.blob.len() {
        let mut t = String::new();
        assert!(
            append_chunk_text(
                &enc.blob[..n],
                &enc.clusters,
                &enc.links,
                0,
                caps(),
                &mut sc,
                &mut t
            )
            .is_err()
        );
    }
    // Wrong sidecar table lengths are rejected.
    assert!(
        append_chunk_text(
            &enc.blob,
            &[],
            &enc.links,
            0,
            caps(),
            &mut sc,
            &mut String::new()
        )
        .is_err()
    );
    // Bad style id in the first run.
    let h = Header::parse(&enc.blob).unwrap();
    let mut bad = enc.blob.clone();
    let dir = check_slice(&bad, h.dir_off, 4).unwrap();
    let row0 = read_u32(&bad, dir.start).unwrap() as usize;
    let blank = if bad[row0 + 8] & 0b10 != 0 {
        if bad[4] >= VERSION_V2 {
            BLANK_WIRE_V2
        } else {
            BLANK_WIRE_V1
        }
    } else {
        0
    };
    let sid_off = row0 + 9 + blank;
    bad[sid_off..sid_off + 2].copy_from_slice(&0xFFFFu16.to_le_bytes());
    assert!(
        append_chunk_text(
            &bad,
            &enc.clusters,
            &enc.links,
            0,
            caps(),
            &mut sc,
            &mut String::new()
        )
        .is_err()
    );
    // Out-of-range cluster and link refs are both rejected (links even
    // though they contribute no text).
    if h.cluster_refs > 0 {
        let mut bad = enc.blob.clone();
        let cref = h.cref_off as usize;
        bad[cref + 4..cref + 8].copy_from_slice(&0xFFFF_FFFFu32.to_le_bytes());
        assert!(
            append_chunk_text(
                &bad,
                &enc.clusters,
                &enc.links,
                0,
                caps(),
                &mut sc,
                &mut String::new()
            )
            .is_err()
        );
    }
    if h.link_refs > 0 {
        let mut bad = enc.blob.clone();
        let lref = h.lref_off as usize;
        bad[lref + 4..lref + 8].copy_from_slice(&0xFFFF_FFFFu32.to_le_bytes());
        assert!(
            append_chunk_text(
                &bad,
                &enc.clusters,
                &enc.links,
                0,
                caps(),
                &mut sc,
                &mut String::new()
            )
            .is_err()
        );
    }
}

#[test]
fn shared_validation_covers_caps_refs_and_implicit_padding() {
    // 1) Reduced max_cells: both readers reject the aggregate before any
    // allocation.
    let rows = sample_rows();
    let enc = encode_chunk(&rows, 100, caps()).unwrap();
    let mut small = caps();
    small.max_cells = 3;
    let mut t = String::new();
    let mut sc = TextScratch::default();
    assert!(matches!(
        append_chunk_text(
            &enc.blob,
            &enc.clusters,
            &enc.links,
            0,
            small,
            &mut sc,
            &mut t
        ),
        Err(FormatError::BadCount)
    ));
    let mut budget = DecodeBudget::new(1 << 24, 1000);
    assert!(matches!(
        decode_rows_range(
            &enc.blob,
            &enc.clusters,
            &enc.links,
            0,
            1,
            small,
            &mut budget
        ),
        Err(FormatError::BadCount)
    ));

    // 2) Reordered and duplicated cluster refs: both readers reject (the
    // shared walk requires row-major unique ordering).
    let h = Header::parse(&enc.blob).unwrap();
    if h.cluster_refs >= 2 {
        let cref = h.cref_off as usize;
        let mut swapped = enc.blob.clone();
        let a: Vec<u8> = swapped[cref..cref + 8].to_vec();
        let b: Vec<u8> = swapped[cref + 8..cref + 16].to_vec();
        swapped[cref..cref + 8].copy_from_slice(&b);
        swapped[cref + 8..cref + 16].copy_from_slice(&a);
        let mut t = String::new();
        assert!(matches!(
            append_chunk_text(
                &swapped,
                &enc.clusters,
                &enc.links,
                0,
                caps(),
                &mut sc,
                &mut t
            ),
            Err(FormatError::BadCount)
        ));
        let mut budget = DecodeBudget::new(1 << 24, 1000);
        assert!(matches!(
            decode_rows_range(
                &swapped,
                &enc.clusters,
                &enc.links,
                0,
                1,
                caps(),
                &mut budget
            ),
            Err(FormatError::BadCount)
        ));
        let mut dupe = enc.blob.clone();
        dupe[cref + 8..cref + 16].copy_from_slice(&a);
        assert!(matches!(
            append_chunk_text(
                &dupe,
                &enc.clusters,
                &enc.links,
                0,
                caps(),
                &mut sc,
                &mut String::new()
            ),
            Err(FormatError::BadCount)
        ));
    }

    // 3) Implicit blank beyond the stored prefix: `used > cells_len` with a
    // recorded blank must synthesize the same glyphs in both readers.
    let mut row = Row::new(
        0,
        Cell {
            ch: b'.' as u32,
            fg: Rgb::DEFAULT_FG,
            bg: Rgb::DEFAULT_BG,
            attrs: Attr(0),
        },
    );
    row.cells = vec![
        Cell {
            ch: b'a' as u32,
            fg: Rgb::DEFAULT_FG,
            bg: Rgb::DEFAULT_BG,
            attrs: Attr(0),
        },
        Cell {
            ch: b'b' as u32,
            fg: Rgb::DEFAULT_FG,
            bg: Rgb::DEFAULT_BG,
            attrs: Attr(0),
        },
    ];
    row.used = 5;
    row.wrapped = true; // compare row text only (no newline)
    let enc2 = encode_chunk(&[row], 8, caps()).unwrap();
    let mut budget = DecodeBudget::new(1 << 24, 1000);
    let decoded = decode_rows_range(
        &enc2.blob,
        &enc2.clusters,
        &enc2.links,
        0,
        1,
        caps(),
        &mut budget,
    )
    .expect("decode");
    let mut decoded_text = String::new();
    decoded[0].append_text(&mut decoded_text, 0..decoded[0].used);
    let mut streamed = String::new();
    append_chunk_text(
        &enc2.blob,
        &enc2.clusters,
        &enc2.links,
        0,
        caps(),
        &mut sc,
        &mut streamed,
    )
    .expect("stream");
    assert_eq!(streamed, decoded_text, "implicit padding must match");
    assert_eq!(streamed, "ab...", "recorded blank glyph synthesized");
}

#[test]
fn range_decode_with_refs_after_the_range_is_valid() {
    // sample_rows() carries cluster and link refs in row 1. Decoding only
    // row 0 must not reject those later refs.
    let rows = sample_rows();
    let enc = encode_chunk(&rows, 100, caps()).unwrap();
    let mut budget = DecodeBudget::new(1 << 24, 1000);
    let first = decode_rows_range(
        &enc.blob,
        &enc.clusters,
        &enc.links,
        0,
        1,
        caps(),
        &mut budget,
    );
    assert!(
        first.is_ok(),
        "refs after the requested range must validate: {:?}",
        first.err()
    );
    let first = first.unwrap();
    assert_eq!(first.len(), 1);
    assert_eq!(first[0].cells, rows[0].cells);
}

#[test]
fn range_budget_is_checked_before_construction() {
    let rows = sample_rows();
    let enc = encode_chunk(&rows, 100, caps()).unwrap();
    // Row 0 needs at least its cells; a 4-byte budget must fail before any
    // cell allocation (BudgetExceeded, not a later panic).
    let mut tiny = DecodeBudget::new(4, 1000);
    assert!(matches!(
        decode_rows_range(
            &enc.blob,
            &enc.clusters,
            &enc.links,
            0,
            1,
            caps(),
            &mut tiny
        ),
        Err(FormatError::BudgetExceeded)
    ));
    // Map entries are charged before insertion: row 1 has refs, so a zero
    // entry cap fails with the count error and no map bytes are claimed.
    let mut no_maps = DecodeBudget::new(1 << 24, 0);
    assert!(matches!(
        decode_rows_range(
            &enc.blob,
            &enc.clusters,
            &enc.links,
            1,
            2,
            caps(),
            &mut no_maps
        ),
        Err(FormatError::MapEntriesExceeded)
    ));
}

#[test]
fn truncated_prefixes_never_panic() {
    let rows = sample_rows();
    let enc = encode_chunk(&rows, 100, caps()).unwrap();
    for n in 0..enc.blob.len() {
        let mut b = DecodeBudget::new(1 << 24, 1000);
        assert!(decode_chunk(&enc.blob[..n], &enc.clusters, &enc.links, caps(), &mut b).is_err());
    }
}

#[test]
fn decoration_styles_packed_cold_and_v1_roundtrip() {
    use crate::Underline;
    let mut attrs = Attr::empty();
    attrs.set_underline(Underline::Curly);
    attrs.insert(Attr::OVERLINE);
    attrs.insert(Attr::STRIKE);
    let mut row = Row::new(256, Cell::EMPTY);
    for i in 0..256 {
        row.cells[i] = cell(b'X' as u32, 0x112233, 0x445566, attrs.0);
    }
    row.used = 256;
    row.underline.insert(0, Rgb::new(10, 20, 30));
    row.underline.insert(255, Rgb::from_ansi(4));
    row.invalidate_padding_color(Cell::EMPTY);
    let enc = encode_chunk(&[row], 256, caps()).unwrap();
    assert_eq!(enc.blob[4], VERSION);
    let mut budget = DecodeBudget::new(1 << 24, 1000);
    let dec = decode_chunk(&enc.blob, &enc.clusters, &enc.links, caps(), &mut budget).unwrap();
    assert_eq!(dec[0].cells[0].attrs.underline(), Underline::Curly);
    assert!(dec[0].cells[0].attrs.contains(Attr::OVERLINE));
    assert!(dec[0].cells[0].attrs.contains(Attr::STRIKE));
    assert_eq!(dec[0].underline.get(&0), Some(&Rgb::new(10, 20, 30)));
    assert_eq!(dec[0].underline.get(&255), Some(&Rgb::from_ansi(4)));

    let mut sc = Scratch::new();
    let cold = compress(&enc.blob, &mut sc)
        .unwrap()
        .expect("repetitive decorated row must LZ4-compress");
    let raw = decompress(&cold, &mut sc).unwrap();
    let mut budget = DecodeBudget::new(1 << 24, 1000);
    let cold_dec = decode_chunk(raw, &enc.clusters, &enc.links, caps(), &mut budget).unwrap();
    assert_eq!(cold_dec[0].cells[0].attrs, dec[0].cells[0].attrs);
    assert_eq!(cold_dec[0].cells[255].attrs, dec[0].cells[255].attrs);
    assert_eq!(cold_dec[0].underline, dec[0].underline);

    let mut v2 = enc.blob.clone();
    v2[4] = VERSION_V2;
    let mut budget = DecodeBudget::new(1 << 24, 1000);
    let v2_dec = decode_chunk(&v2, &enc.clusters, &enc.links, caps(), &mut budget).unwrap();
    assert_eq!(v2_dec[0].cells[0].attrs, dec[0].cells[0].attrs);
    assert!(
        v2_dec[0].underline.is_empty(),
        "v2 blobs have no underline-color refs"
    );

    // VERSION 1 stores attrs as u16; UNDERLINE bit zero-extends to Single.
    let mut v1 = Vec::new();
    v1.extend_from_slice(&MAGIC);
    v1.push(VERSION_V1);
    v1.push(0);
    v1.extend_from_slice(&8u16.to_le_bytes());
    v1.extend_from_slice(&1u32.to_le_bytes());
    v1.extend_from_slice(&1u32.to_le_bytes());
    v1.extend_from_slice(&0u32.to_le_bytes());
    v1.extend_from_slice(&0u32.to_le_bytes());
    v1.extend_from_slice(&0u32.to_le_bytes());
    v1.extend_from_slice(&0u32.to_le_bytes());
    let style_off = HEADER_LEN as u32;
    let dir_off = style_off + 10;
    let rows_off = dir_off + 4;
    let row_len = 4 + 4 + 1 + 8;
    let end = rows_off + row_len;
    v1.extend_from_slice(&style_off.to_le_bytes());
    v1.extend_from_slice(&dir_off.to_le_bytes());
    v1.extend_from_slice(&rows_off.to_le_bytes());
    v1.extend_from_slice(&end.to_le_bytes());
    v1.extend_from_slice(&end.to_le_bytes());
    v1.extend_from_slice(&end.to_le_bytes());
    v1.extend_from_slice(&[0u8; 8]);
    v1.extend_from_slice(&0x0200_0000u32.to_le_bytes());
    v1.extend_from_slice(&0x0300_0000u32.to_le_bytes());
    v1.extend_from_slice(&(Attr::UNDERLINE as u16).to_le_bytes());
    v1.extend_from_slice(&rows_off.to_le_bytes());
    v1.extend_from_slice(&1u32.to_le_bytes());
    v1.extend_from_slice(&1u32.to_le_bytes());
    v1.push(0);
    v1.extend_from_slice(&0u16.to_le_bytes());
    v1.extend_from_slice(&1u16.to_le_bytes());
    v1.extend_from_slice(&(b'Y' as u32).to_le_bytes());
    assert_eq!(v1.len(), end as usize);
    let mut budget = DecodeBudget::new(1 << 24, 1000);
    let old = decode_chunk(&v1, &[], &[], caps(), &mut budget).unwrap();
    assert_eq!(old[0].cells[0].glyph(), 'Y');
    assert_eq!(old[0].cells[0].attrs.underline(), Underline::Single);
    assert!(old[0].cells[0].attrs.contains(Attr::UNDERLINE));
}
