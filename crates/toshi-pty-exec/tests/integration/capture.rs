use std::io;
use std::os::unix::fs::MetadataExt;
use std::sync::Arc;
use toshi_pty_exec::{OutputRedactor, SPILL_THRESHOLD, Spill, Tail};

#[test]
fn private_file_wraps_and_larger_writes_keep_only_the_suffix() -> io::Result<()> {
    let mut spill = Spill::create_with_prefix("capture", 8)?;
    let meta = spill.metadata()?;
    assert_eq!(meta.mode() & 0o777, 0o600);
    assert_eq!(meta.nlink(), 0);
    spill.push(b"01234")?;
    spill.push(b"56789ab")?;
    assert_eq!(spill.written(), 12);
    assert_eq!(spill.last(8)?, b"456789ab");
    assert_eq!(spill.last(4)?, b"89ab");
    spill.push(b"abcdefghijklmnop")?;
    assert_eq!(spill.clone().last(20)?, b"ijklmnop");
    assert_eq!(spill.metadata()?.len(), 8);
    assert!(Spill::create_with_prefix("../not-a-prefix", 8).is_err());
    Ok(())
}

#[test]
fn carry_reassembles_utf8_and_replaces_invalid_bytes() -> io::Result<()> {
    let mut spill = Spill::create(32)?;
    spill.push(b"ok\xe4")?;
    assert_eq!(spill.carry(), b"\xe4");
    assert_eq!(spill.written(), 2);
    spill.push(b"\xb8")?;
    spill.push(b"\xad!\xff")?;
    assert!(spill.carry().is_empty());
    assert_eq!(spill.last(32)?, "ok中!�".as_bytes());
    Ok(())
}

#[test]
fn threshold_and_fallback_keep_byte_counts() {
    let mut tail = Tail::with_noop(4 * SPILL_THRESHOLD);
    tail.append(&vec![b'x'; SPILL_THRESHOLD]);
    assert!(tail.spill().is_none());
    tail.append(b"!");
    assert!(tail.spill().is_some());
    tail.abandon_spill();
    tail.append(b"end");
    let view = tail.snapshot(false);
    assert_eq!(view.output, "end");
    assert!(view.truncated);
    assert_eq!(view.total_bytes, (SPILL_THRESHOLD + 4) as i64);
    tail.append(&vec![b'a'; 2 * SPILL_THRESHOLD]);
    assert!(tail.spill().is_none());
    assert_eq!(tail.buffered_len(), SPILL_THRESHOLD);
}

#[test]
fn wrapped_spill_and_split_codepoints_match_the_original_text() {
    let limit = 2 * SPILL_THRESHOLD;
    let input = "line €!".repeat(25_000);
    for size in [8191, input.len()] {
        let mut tail = Tail::with_noop(limit);
        for chunk in input.as_bytes().chunks(size) {
            tail.append(chunk);
            assert!(tail.buffered_len() <= SPILL_THRESHOLD);
        }
        let view = tail.snapshot(false);
        assert!(view.truncated);
        assert_eq!(view.total_bytes, input.len() as i64);
        assert_eq!(
            view.output,
            &input[input.ceil_char_boundary(input.len() - limit)..]
        );
    }
}

#[test]
fn memory_cut_skips_continuations_and_counts_original_utf8_bytes() {
    for limit in 0..=9 {
        let mut tail = Tail::with_noop(limit);
        let text = "a€🚀b";
        for byte in text.as_bytes() {
            tail.append(&[*byte]);
        }
        let view = tail.snapshot(false);
        assert_eq!(
            view.output,
            &text[text.ceil_char_boundary(text.len() - limit)..]
        );
        assert_eq!(view.total_bytes, text.len() as i64);
        assert_eq!(view.truncated, limit < text.len());
    }
}

#[derive(Clone)]
struct Mask;

const WORD: &[u8] = b"password";

impl Mask {
    fn before(bytes: &[u8], cut: usize) -> usize {
        let start = cut.saturating_sub(WORD.len() - 1);
        for i in start..cut {
            if bytes[i..].starts_with(WORD) {
                return i;
            }
        }
        cut
    }

    fn mask(bytes: &[u8]) -> Vec<u8> {
        String::from_utf8_lossy(bytes)
            .replace("password", "***")
            .into_bytes()
    }
}

impl OutputRedactor for Mask {
    fn reach(&self) -> usize {
        WORD.len() - 1
    }
    fn shown_while_running(&self, held: &[u8]) -> usize {
        (1..=self.reach())
            .rev()
            .find(|&n| held.ends_with(&WORD[..n]))
            .map_or(held.len(), |n| held.len() - n)
    }
    fn redact_through(&self, bytes: &[u8], cut: usize) -> (Vec<u8>, usize) {
        let start = Self::before(bytes, cut);
        let end = if start < cut { start + WORD.len() } else { cut };
        (Self::mask(&bytes[..end]), end)
    }
    fn redact_before(&self, bytes: &[u8], cut: usize) -> Vec<u8> {
        Self::mask(&bytes[..Self::before(bytes, cut)])
    }
    fn redact_from(&self, bytes: &[u8], cut: usize) -> Vec<u8> {
        Self::mask(&bytes[Self::before(bytes, cut)..])
    }
}

#[test]
fn running_holdback_and_truncation_count_only_shown_text() {
    let mask = Arc::new(Mask);
    let mut tail = Tail::new(32, mask.clone());
    assert!(Arc::ptr_eq(tail.redactor(), &mask));
    tail.append(b"hello pass");
    let live = tail.snapshot(true);
    assert_eq!(live.output, "hello ");
    assert_eq!(live.total_bytes, 6);
    assert_eq!(tail.clone().snapshot(false).output, "hello pass");
    tail.append(b"word!");
    assert_eq!(tail.snapshot(true).output, "hello ***!");
    assert_eq!(tail.snapshot(true).total_bytes, 10);
    let mut short = Tail::new(5, mask);
    short.append(b"password then password!");
    let view = short.snapshot(false);
    assert_eq!(view.output, "***!");
    assert!(view.truncated);
    assert_eq!(view.total_bytes, 13);
}

#[test]
fn split_matches_are_replaced_once_before_spilling() -> io::Result<()> {
    for split in 1..WORD.len() {
        let mut tail = Tail::new(4 * SPILL_THRESHOLD, Arc::new(Mask));
        // The last byte completes the match and triggers a flush with
        // the cut inside it, regardless of how the input was split.
        let prefix = "a".repeat(SPILL_THRESHOLD);
        tail.append(prefix.as_bytes());
        tail.append(&WORD[..split]);
        assert_eq!(tail.snapshot(true).output, prefix);
        tail.append(&WORD[split..]);
        tail.append(b"!");
        let disk = tail
            .spill()
            .ok_or_else(|| io::Error::other("expected spill"))?;
        assert_eq!(disk.last(3)?, b"***");
        let view = tail.snapshot(false);
        assert_eq!(view.output, format!("{prefix}***!"));
        assert!(!view.truncated);
        assert_eq!(view.total_bytes, view.output.len() as i64);
    }
    Ok(())
}
