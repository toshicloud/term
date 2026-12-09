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

/// Whether the byte `0x9C` at `hay[pos]` is a continuation byte of a UTF-8
/// sequence (final: `Ü` = C3 9C, `东` = E4 B8 9C; interior: `✓` = E2 9C 93,
/// U+1C000 = F0 9C 80 80) rather than an 8-bit ST. The preceding bytes must be
/// a lead plus continuations that RFC 3629 allows to be followed by `0x9C`.
/// `prior` is the payload already consumed before `hay`, so a sequence split
/// across feeds is recognised too.
pub(super) fn is_utf8_tail_9c(prior: &[u8], hay: &[u8], pos: usize) -> bool {
    let back = |d: usize| -> Option<u8> {
        if d <= pos {
            Some(hay[pos - d])
        } else {
            prior.len().checked_sub(d - pos).map(|i| prior[i])
        }
    };
    for k in 0..=2usize {
        let Some(lead) = back(k + 1) else {
            return false;
        };
        let (len, lo, hi) = match lead {
            0xC2..=0xDF => (2, 0x80, 0xBF),
            0xE0 => (3, 0xA0, 0xBF),
            0xED => (3, 0x80, 0x9F),
            0xE1..=0xEF => (3, 0x80, 0xBF),
            0xF0 => (4, 0x90, 0xBF),
            0xF4 => (4, 0x80, 0x8F),
            0xF1..=0xF3 => (4, 0x80, 0xBF),
            // Another continuation byte: keep looking back for the lead.
            0x80..=0xBF => continue,
            _ => return false,
        };
        // `0x9C` is byte k+2 of the sequence, which must be at least that long.
        let second = if k == 0 { 0x9C } else { back(k).unwrap_or(0) };
        return len >= k + 2 && (lo..=hi).contains(&second);
    }
    false
}

/// First terminator of an OSC (`bel`), APC, DCS, PM or SOS string in `hay`:
/// BEL (OSC only), `ESC`, or an 8-bit ST (`0x9C`) that is not part of a UTF-8
/// sequence. `prior` is the payload accumulated before `hay`.
pub(super) fn find_string_end(prior: &[u8], hay: &[u8], bel: bool) -> Option<usize> {
    let mut from = 0;
    loop {
        let rest = &hay[from..];
        let rel = if bel {
            memchr::memchr3(0x07, 0x1B, 0x9C, rest)
        } else {
            memchr::memchr2(0x1B, 0x9C, rest)
        }?;
        let pos = from + rel;
        if hay[pos] != 0x9C || !is_utf8_tail_9c(prior, hay, pos) {
            return Some(pos);
        }
        from = pos + 1;
    }
}

/// First CAN, SUB, ESC or 8-bit ST (not a UTF-8 tail) in an ignored string.
pub(super) fn find_ignore_end(tail: &[u8; 3], hay: &[u8]) -> Option<usize> {
    let mut from = 0;
    while let Some(rel) = hay[from..]
        .iter()
        .position(|&b| matches!(b, 0x18 | 0x1A | 0x1B | 0x9C))
    {
        let pos = from + rel;
        if hay[pos] != 0x9C || !is_utf8_tail_9c(tail, hay, pos) {
            return Some(pos);
        }
        from = pos + 1;
    }
    None
}

/// The last three bytes of `tail ++ hay`.
pub(super) fn next_tail(tail: [u8; 3], hay: &[u8]) -> [u8; 3] {
    let mut out = tail;
    for &b in &hay[hay.len().saturating_sub(3)..] {
        out = [out[1], out[2], b];
    }
    out
}

pub(super) fn is_sync_update(params: &[i32], inter: &[u8], action: u8) -> bool {
    (action == b'h' || action == b'l') && inter.first() == Some(&b'?') && params.contains(&2026)
}
