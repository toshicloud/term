pub(super) fn append_control(buffer: &mut Vec<u8>, bytes: &[u8], overflow: &mut bool) {
    if *overflow {
        return;
    }
    if buffer.len().saturating_add(bytes.len()) > 2 * 1024 * 1024 {
        buffer.clear();
        *overflow = true;
    } else {
        buffer.extend_from_slice(bytes);
    }
}

/// Whether any byte of the 8-byte word `w` is outside printable ASCII
/// (0x20–0x7E). Carries and borrows only start at such a byte, so a set bit
/// always means the word holds one.
#[inline(always)]
fn word_has_special(w: u64) -> bool {
    const LO: u64 = 0x0101_0101_0101_0101;
    const HI: u64 = 0x8080_8080_8080_8080;
    ((w | w.wrapping_add(LO) | w.wrapping_sub(0x20 * LO)) & HI) != 0
}

#[inline]
fn scalar_special(hay: &[u8]) -> Option<usize> {
    hay.iter().position(|&b| !(0x20..0x7F).contains(&b))
}

/// First byte that is not printable ASCII (0x20–0x7E).
///
/// Portable safe SWAR: 32-byte blocks are tested as four independent 8-byte
/// words (which the compiler can keep in vector registers), then 8-byte words,
/// then a scalar tail. No `unsafe` and no target features, so it is identical
/// on native and `wasm32-unknown-unknown`.
#[inline]
pub fn find_special(hay: &[u8]) -> Option<usize> {
    let mut i = 0;
    let (blocks, _) = hay.as_chunks::<32>();
    for block in blocks {
        let (words, _) = block.as_chunks::<8>();
        let hit = words.iter().fold(false, |hit, w| {
            hit | word_has_special(u64::from_ne_bytes(*w))
        });
        if hit && let Some(p) = scalar_special(block) {
            return Some(i + p);
        }
        i += 32;
    }
    let (words, _) = hay[i..].as_chunks::<8>();
    for w in words {
        if word_has_special(u64::from_ne_bytes(*w))
            && let Some(p) = scalar_special(w)
        {
            return Some(i + p);
        }
        i += 8;
    }
    scalar_special(&hay[i..]).map(|p| i + p)
}

/// The longest well-formed UTF-8 prefix of `hay` made only of non-ASCII
/// scalars. Stops before any ASCII byte (text or control), so printable ASCII
/// keeps the `print_ascii` path and controls are never swallowed, and before
/// any ill-formed or truncated sequence, which the byte-wise decoder handles.
///
/// One forward pass that never looks past the first byte it rejects, so
/// alternating valid and invalid input stays linear overall.
pub(super) fn leading_utf8_run(hay: &[u8]) -> &str {
    let mut end = 0;
    while let Some(&lead) = hay.get(end) {
        // RFC 3629 §4: sequence length and the first continuation byte range.
        let (len, lo, hi) = match lead {
            0xC2..=0xDF => (2, 0x80, 0xBF),
            0xE0 => (3, 0xA0, 0xBF),
            0xED => (3, 0x80, 0x9F),
            0xE1..=0xEF => (3, 0x80, 0xBF),
            0xF0 => (4, 0x90, 0xBF),
            0xF4 => (4, 0x80, 0x8F),
            0xF1..=0xF3 => (4, 0x80, 0xBF),
            // ASCII, stray continuation, overlong C0/C1 or F5..=FF.
            _ => break,
        };
        let Some(seq) = hay.get(end..end + len) else {
            break;
        };
        if !(lo..=hi).contains(&seq[1]) || !seq[2..].iter().all(|b| (0x80..=0xBF).contains(b)) {
            break;
        }
        end += len;
    }
    std::str::from_utf8(&hay[..end]).unwrap_or_default()
}

pub(super) fn find_osc_end(hay: &[u8]) -> Option<usize> {
    memchr::memchr2(0x07, 0x1B, hay)
}

pub(super) fn is_sync_update(params: &[i32], inter: &[u8], action: u8) -> bool {
    (action == b'h' || action == b'l') && inter.first() == Some(&b'?') && params.contains(&2026)
}
