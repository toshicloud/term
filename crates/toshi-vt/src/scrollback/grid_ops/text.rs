use super::*;

pub(crate) fn sanitize_import_text(text: &str) -> (String, bool) {
    let mut sanitized = false;
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        let u = ch as u32;
        if u <= 0x1F || u == 0x7F || (0x80..=0x9F).contains(&u) {
            out.push('\u{FFFD}');
            sanitized = true;
        } else {
            out.push(ch);
        }
    }
    (out, sanitized)
}

pub(crate) fn cap_history_bytes(
    lines: Vec<HistoryLine>,
    max_bytes: usize,
) -> (Vec<HistoryLine>, bool) {
    let mut used = 0usize;
    let mut keep = Vec::new();
    let mut truncated = false;
    for line in lines.into_iter().rev() {
        let n = line.text.len();
        if used.saturating_add(n) > max_bytes {
            if keep.is_empty() {
                keep.push(HistoryLine {
                    text: utf8_prefix(&line.text, max_bytes),
                    wrapped: line.wrapped,
                });
                truncated = true;
            } else {
                truncated = true;
            }
            break;
        }
        used += n;
        keep.push(line);
    }
    keep.reverse();
    (keep, truncated)
}

pub(crate) fn utf8_prefix(s: &str, max_bytes: usize) -> String {
    if s.len() <= max_bytes {
        return s.to_string();
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    s[..end].to_string()
}

/// Apply an upward shift of `count` rows through an `i32`-delta shifter in
/// chunks; stops and returns false as soon as an anchor falls above row 0.
pub(crate) fn shift_rows_up(count: u32, mut shift: impl FnMut(i32) -> bool) -> bool {
    let mut remaining = count;
    while remaining > 0 {
        let step = remaining.min(i32::MAX as u32);
        if !shift(-(step as i32)) {
            return false;
        }
        remaining -= step;
    }
    true
}

pub(crate) fn shift_pos(pos: &mut GridPosition, delta: i32) -> bool {
    if delta < 0 {
        let sub = delta.unsigned_abs();
        match pos.row.checked_sub(sub) {
            Some(row) => {
                pos.row = row;
                true
            }
            None => false,
        }
    } else {
        pos.row = pos.row.saturating_add(delta as u32);
        true
    }
}

pub(crate) fn bump_pos_from(pos: &mut GridPosition, from: u32, delta: i32) {
    if pos.row >= from {
        let _ = shift_pos(pos, delta);
    }
}
