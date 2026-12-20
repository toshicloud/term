//! Bounded terminal output and streaming redaction.

use crate::Spill;
use std::collections::VecDeque;
use std::io;
use std::sync::Arc;

/// Maximum bytes retained in memory before spilling, excluding redactor lookbehind.
pub const SPILL_THRESHOLD: usize = 32 * 1024;

/// Describes how to split and redact raw output. All cuts and lengths refer
/// to input bytes. A match straddling a cut is replaced once, never in parts.
pub trait OutputRedactor: Send + Sync {
    /// Number of trailing bytes a future match can still affect.
    fn reach(&self) -> usize;
    /// Length of the prefix safe to publish before the stream ends.
    fn shown_while_running(&self, held: &[u8]) -> usize;
    /// Redacts through the cut, consuming a crossing match in full. Returns
    /// the replacement text and the number of input bytes consumed (at least
    /// `cut`, at most `bytes.len()`).
    fn redact_through(&self, bytes: &[u8], cut: usize) -> (Vec<u8>, usize);
    /// Redacted prefix, excluding any replacement for a match crossing the cut.
    fn redact_before(&self, bytes: &[u8], cut: usize) -> Vec<u8>;
    /// Complement of [`Self::redact_before`], including a crossing replacement.
    fn redact_from(&self, bytes: &[u8], cut: usize) -> Vec<u8>;
}

/// Passes all bytes through without redaction or holdback.
#[derive(Clone, Copy, Default, Debug)]
pub struct NoopRedactor;

impl OutputRedactor for NoopRedactor {
    fn reach(&self) -> usize {
        0
    }
    fn shown_while_running(&self, held: &[u8]) -> usize {
        held.len()
    }
    fn redact_through(&self, bytes: &[u8], cut: usize) -> (Vec<u8>, usize) {
        (self.redact_before(bytes, cut), cut.min(bytes.len()))
    }
    fn redact_before(&self, bytes: &[u8], cut: usize) -> Vec<u8> {
        bytes[..cut.min(bytes.len())].to_vec()
    }
    fn redact_from(&self, bytes: &[u8], cut: usize) -> Vec<u8> {
        bytes[cut.min(bytes.len())..].to_vec()
    }
}

/// A point-in-time view of the captured stream.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TailSnapshot {
    /// Visible suffix after redaction and lossy UTF-8 decoding.
    pub output: String,
    /// Whether earlier output was discarded.
    pub truncated: bool,
    /// Visible byte count including discarded output, excluding running holdback.
    pub total_bytes: i64,
}

/// Retains the last `limit` bytes of output, plus redactor lookbehind.
/// Large tails spill only redacted bytes. Clones share any existing
/// [`Spill`] file; take a [`Self::snapshot`] to freeze the current output.
#[derive(Clone)]
pub struct Tail<R: OutputRedactor = NoopRedactor> {
    bytes: VecDeque<u8>,
    spill: Option<Spill>,
    limit: usize,
    redactor: Arc<R>,
    truncated: bool,
    // Post-redaction, lossy UTF-8 bytes no longer present in memory or on disk.
    dropped_bytes: i64,
    // Incomplete UTF-8 scalar at the end of the discarded prefix.
    carry: Vec<u8>,
}

impl Tail<NoopRedactor> {
    /// Captures up to `limit` bytes without redaction.
    pub fn with_noop(limit: usize) -> Self {
        Self::new(limit, Arc::new(NoopRedactor))
    }
}

impl<R: OutputRedactor> Tail<R> {
    /// Starts an empty tail with the specified byte limit and redaction policy.
    pub fn new(limit: usize, redactor: Arc<R>) -> Self {
        Self {
            bytes: VecDeque::new(),
            spill: None,
            limit,
            redactor,
            truncated: false,
            dropped_bytes: 0,
            carry: Vec::new(),
        }
    }

    /// Shared redactor for this capture.
    pub fn redactor(&self) -> &Arc<R> {
        &self.redactor
    }

    /// Number of raw bytes still in memory, including lookbehind.
    pub fn buffered_len(&self) -> usize {
        self.bytes.len()
    }

    /// The backing ring, if the tail has spilled to disk.
    pub fn spill(&self) -> Option<&Spill> {
        self.spill.as_ref()
    }

    /// Appends output. If spilling fails, capture continues in memory.
    pub fn append(&mut self, bytes: &[u8]) {
        let reach = self.redactor.reach();
        // Limit temporary allocations even when the caller provides a huge slice.
        for chunk in bytes.chunks(SPILL_THRESHOLD) {
            if self.limit <= SPILL_THRESHOLD {
                self.keep(chunk);
                continue;
            }
            self.bytes.extend(chunk);
            if self.bytes.len() > SPILL_THRESHOLD.saturating_add(reach)
                && self.flush(self.bytes.len() - reach).is_err()
            {
                self.abandon_spill();
            }
        }
    }

    /// Moves the bytes before `cut`, and the rest of a secret that crosses it, into the spill.
    fn flush(&mut self, cut: usize) -> io::Result<()> {
        let spill = match &mut self.spill {
            Some(spill) => spill,
            None => self.spill.insert(Spill::create(self.limit)?),
        };
        let (redacted, taken) = self
            .redactor
            .redact_through(self.bytes.make_contiguous(), cut);
        spill.push(&redacted)?;
        self.bytes.drain(..taken);
        Ok(())
    }

    /// Without a working spill file, the terminal goes on as one whose limit is [`SPILL_THRESHOLD`]: the command
    /// runs on, memory stays bounded, and the output says it is cut.
    pub fn abandon_spill(&mut self) {
        if let Some(spill) = self.spill.take() {
            self.dropped_bytes = self
                .dropped_bytes
                .saturating_add(i64::try_from(spill.written()).unwrap_or(i64::MAX));
            self.carry.extend_from_slice(spill.carry());
            self.truncated |= spill.written() != 0 || !spill.carry().is_empty();
        }
        self.limit = self.limit.min(SPILL_THRESHOLD);
        self.keep(&[]);
    }

    /// Adds `bytes` to the output kept in memory, dropping from the front what no longer fits.
    fn keep(&mut self, bytes: &[u8]) {
        let held = self.limit.saturating_add(self.redactor.reach());
        // Include lookahead when cutting through a match. At most reach()
        // extra bytes are consumed, all before the visible suffix.
        self.bytes.extend(bytes);
        if self.bytes.len() > held {
            let cut = self.bytes.len() - held;
            let (dropped, taken) = self
                .redactor
                .redact_through(self.bytes.make_contiguous(), cut);
            self.bytes.drain(..taken);
            self.count_dropped(&dropped);
        }
    }

    fn count_dropped(&mut self, bytes: &[u8]) {
        self.truncated = true;
        self.carry.extend_from_slice(bytes);
        let whole = self.carry.len() - crate::spill::unfinished(&self.carry);
        let emitted = String::from_utf8_lossy(&self.carry[..whole]).len();
        self.dropped_bytes = self
            .dropped_bytes
            .saturating_add(i64::try_from(emitted).unwrap_or(i64::MAX));
        self.carry = self.carry.split_off(whole);
    }

    /// Returns visible output, withholding possible partial matches while running.
    pub fn snapshot(&self, running: bool) -> TailSnapshot {
        let (front, back) = self.bytes.as_slices();
        let held: &[u8] = &[front, back].concat();
        if let Some(spill) = &self.spill {
            return self.snapshot_spilled(spill, held, running);
        }
        let cut = held.len().saturating_sub(self.limit);
        let truncated = self.truncated || cut != 0;
        let shown = if running {
            self.redactor.shown_while_running(held)
        } else {
            held.len()
        };
        let cut = cut.min(shown);
        let mut visible = self.carry.clone();
        if cut != 0 {
            visible.extend(self.redactor.redact_before(&held[..shown], cut));
        }
        let redacted = self.redactor.redact_from(&held[..shown], cut);
        // Count the joined stream, not independently decoded eviction slices.
        visible.extend_from_slice(&redacted);
        let emitted_total = String::from_utf8_lossy(&visible).len();
        // A byte-limit cut can leave up to three continuation bytes from a lost leading character.
        let split = if truncated {
            redacted
                .iter()
                .take(3)
                .take_while(|&&byte| byte & 0xc0 == 0x80)
                .count()
        } else {
            0
        };
        let text = String::from_utf8_lossy(&redacted[split..]);
        // Invalid bytes can grow when represented by replacement characters.
        let start = text.ceil_char_boundary(text.len().saturating_sub(self.limit));
        let emitted = text[start..].to_owned();
        let total_bytes = self
            .dropped_bytes
            .saturating_add(i64::try_from(emitted_total).unwrap_or(i64::MAX));
        TailSnapshot {
            output: emitted,
            truncated: truncated || start != 0,
            total_bytes,
        }
    }

    /// [`Self::snapshot`] once output has spilled: the end of the spill's text, then `held`. A spill that can't be
    /// read leaves only `held`, and the output says it is cut.
    fn snapshot_spilled(&self, spill: &Spill, held: &[u8], running: bool) -> TailSnapshot {
        let shown = if running {
            self.redactor.shown_while_running(held)
        } else {
            held.len()
        };
        let mut live = spill.carry().to_vec();
        live.extend(self.redactor.redact_from(&held[..shown], 0));
        let live = String::from_utf8_lossy(&live);
        let total = spill.written().saturating_add(live.len() as u64);
        let total_bytes = self
            .dropped_bytes
            .saturating_add(i64::try_from(total).unwrap_or(i64::MAX));
        let mut bytes = spill
            .last(self.limit.saturating_sub(live.len()))
            .unwrap_or_default();
        bytes.extend_from_slice(&live.as_bytes()[live.len().saturating_sub(self.limit)..]);
        // A cut can leave up to three continuation bytes from a lost leading character.
        let split = bytes
            .iter()
            .take(3)
            .take_while(|&&byte| byte & 0xc0 == 0x80)
            .count();
        bytes.drain(..split);
        let emitted = String::from_utf8(bytes)
            .unwrap_or_else(|error| String::from_utf8_lossy(error.as_bytes()).into_owned());
        let truncated = self.truncated || (emitted.len() as u64) < total;
        TailSnapshot {
            output: emitted,
            truncated,
            total_bytes,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failed_spill_write_retains_recent_output_and_counts_lost_prefix() -> io::Result<()> {
        let mut tail = Tail::with_noop(2 * SPILL_THRESHOLD);
        tail.append(&vec![b'a'; SPILL_THRESHOLD + 1]);
        let spill = tail
            .spill
            .as_mut()
            .ok_or_else(|| io::Error::other("expected spill"))?;
        spill.make_read_only()?;
        tail.append(&vec![b'b'; SPILL_THRESHOLD + 1]);
        assert!(tail.spill().is_none());
        let view = tail.snapshot(false);
        assert!(view.truncated);
        assert_eq!(view.output, "b".repeat(SPILL_THRESHOLD));
        assert_eq!(view.total_bytes, 2 * (SPILL_THRESHOLD as i64 + 1));
        Ok(())
    }
}
