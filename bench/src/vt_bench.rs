//! Payload generators and toshi-vt benchmark scenarios.
//! Payload shapes follow the trex-bench reference generators
//! (write_seq / color_payload), reduced to toshi-vt-only code.

use std::io::Write as _;
use std::time::{Duration, Instant};

use toshi_vt::{PackStats, Scrollback, VtParser};

use crate::proc_stats::{current_rss_kib, current_vsz_kib};

const COLS: u16 = 80;
const ROWS: u16 = 24;

/// ASCII line payload: "<i> THE QUICK BROWN FOX ..." per line.
pub(crate) fn ascii_payload(lines: usize) -> Vec<u8> {
    let mut v = Vec::with_capacity(lines * 64);
    for i in 0..lines {
        let _ = writeln!(
            v,
            "{i:08} THE QUICK BROWN FOX jumps over the lazy dog 0123456789"
        );
    }
    v
}

/// SGR-colored payload: one color escape run per line (reference color_payload).
pub(crate) fn sgr_payload(lines: usize) -> Vec<u8> {
    let mut v = Vec::with_capacity(lines * 48);
    for i in 0..lines {
        let c = 31 + (i % 7) as u8;
        let _ = writeln!(v, "\x1b[{c}mline {i:05} abcdefghijklmnopqrstuvwxyz\x1b[0m");
    }
    v
}

/// Throughput result for a byte-payload scenario.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Throughput {
    pub(crate) bytes: usize,
    pub(crate) lines: usize,
    pub(crate) duration: Duration,
    pub(crate) line_count: u32,
}

impl Throughput {
    pub(crate) fn mb_per_s(&self) -> f64 {
        let secs = self.duration.as_secs_f64();
        if secs <= 0.0 {
            0.0
        } else {
            self.bytes as f64 / secs / 1e6
        }
    }
}

fn bench_payload(payload: &[u8], lines: usize) -> Throughput {
    let mut parser = VtParser::new();
    let mut grid = Scrollback::new(COLS, ROWS, lines + usize::from(ROWS));
    let start = Instant::now();
    parser.feed(payload, grid.as_sink());
    let duration = start.elapsed();
    Throughput {
        bytes: payload.len(),
        lines,
        duration,
        line_count: grid.line_count(),
    }
}

/// Scenario 1: ASCII throughput.
pub(crate) fn bench_ascii(lines: usize) -> Throughput {
    bench_payload(&ascii_payload(lines), lines)
}

/// Scenario 2: SGR churn throughput.
pub(crate) fn bench_sgr(lines: usize) -> Throughput {
    bench_payload(&sgr_payload(lines), lines)
}

/// Reflow latency result.
#[derive(Clone, Copy, Debug)]
pub(crate) struct ReflowResult {
    pub(crate) rows: usize,
    pub(crate) duration: Duration,
    pub(crate) line_count: u32,
    pub(crate) dimensions: (u16, u16),
}

/// Scenario 3: resize/reflow latency, 80x24 -> 120x40 -> 80x24 over rows
/// lines of history. The timed section covers both resizes only.
pub(crate) fn bench_reflow(rows: usize) -> ReflowResult {
    let mut parser = VtParser::new();
    let mut grid = Scrollback::new(COLS, ROWS, rows + usize::from(ROWS));
    let payload = ascii_payload(rows);
    parser.feed(&payload, grid.as_sink());
    let start = Instant::now();
    grid.resize(120, 40);
    grid.resize(COLS, ROWS);
    let duration = start.elapsed();
    ReflowResult {
        rows,
        duration,
        line_count: grid.line_count(),
        dimensions: grid.dimensions(),
    }
}

/// Multi-pane scrollback memory result.
///
/// `rss_kib` is measured *after* every pane has been through
/// `Scrollback::compact_cold()`, i.e. the compressed (LZ4 cold-history
/// packed) footprint; `rss_pre_pack_kib` is the RSS just before packing and
/// `pack_stats` aggregates the per-pane `PackStats` returned by
/// `compact_cold()`.
#[derive(Clone, Copy, Debug)]
// `rss_pre_pack_kib`/`pack_stats` are asserted in tests; surfacing them in
// the printed report needs a `bench/src/main.rs` change (out of scope here).
#[allow(dead_code)]
pub(crate) struct MemoryResult {
    pub(crate) panes: usize,
    pub(crate) lines_per_pane: usize,
    pub(crate) duration: Duration,
    pub(crate) rss_kib: Option<u64>,
    pub(crate) rss_pre_pack_kib: Option<u64>,
    pub(crate) vsz_kib: Option<u64>,
    pub(crate) rss_delta_kib: Option<i64>,
    pub(crate) pack_stats: PackStats,
}

/// Adds one pane's `PackStats` into an aggregate across panes.
fn add_pack_stats(acc: &mut PackStats, stats: PackStats) {
    acc.chunks_packed += stats.chunks_packed;
    acc.cold_chunks += stats.cold_chunks;
    acc.packed_chunks += stats.packed_chunks;
    acc.raw_chunks += stats.raw_chunks;
    acc.cold_rows += stats.cold_rows;
    acc.raw_rows += stats.raw_rows;
    acc.cold_body_bytes += stats.cold_body_bytes;
    acc.raw_cells_bytes += stats.raw_cells_bytes;
}

/// Scenario 4: feed independent panes, pack every pane's cold history
/// with `compact_cold()`, and report the compressed process RSS
/// (VmRSS: on Linux; None/N/A elsewhere).
pub(crate) fn bench_multi_pane_memory(panes: usize, lines_per_pane: usize) -> MemoryResult {
    let rss_before = current_rss_kib();
    let payload = sgr_payload(lines_per_pane);
    let start = Instant::now();
    let mut grids: Vec<Scrollback> = Vec::with_capacity(panes);
    let mut parsers: Vec<VtParser> = Vec::with_capacity(panes);
    for _ in 0..panes {
        let mut parser = VtParser::new();
        let mut grid = Scrollback::new(COLS, ROWS, lines_per_pane + usize::from(ROWS));
        parser.feed(&payload, grid.as_sink());
        parsers.push(parser);
        grids.push(grid);
    }
    let rss_pre_pack_kib = current_rss_kib();
    let mut pack_stats = PackStats::default();
    for grid in &mut grids {
        add_pack_stats(&mut pack_stats, grid.compact_cold());
    }
    let retained: usize = grids.iter().map(|g| g.line_count() as usize).sum();
    std::hint::black_box(retained);
    std::hint::black_box(pack_stats);
    let rss_kib = current_rss_kib();
    let vsz_kib = current_vsz_kib();
    let duration = start.elapsed();
    std::hint::black_box(&parsers);
    MemoryResult {
        panes,
        lines_per_pane,
        duration,
        rss_kib,
        rss_pre_pack_kib,
        vsz_kib,
        pack_stats,
        rss_delta_kib: match (rss_kib, rss_before) {
            (Some(after), Some(before)) => Some(after as i64 - before as i64),
            _ => None,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ascii_payload_has_one_line_per_entry() {
        let payload = ascii_payload(3);
        let text = std::str::from_utf8(&payload).unwrap();
        assert_eq!(text.lines().count(), 3);
        assert!(text.starts_with("00000000 THE QUICK BROWN FOX"));
        assert!(payload.ends_with(b"\n"));
    }

    #[test]
    fn sgr_payload_wraps_each_line_in_color() {
        let payload = sgr_payload(8);
        let text = std::str::from_utf8(&payload).unwrap();
        assert!(text.contains("\x1b[31mline 00000"));
        assert!(text.contains("\x1b[0m"));
        assert_eq!(text.lines().count(), 8);
    }

    #[test]
    fn ascii_bench_feeds_all_lines() {
        let result = bench_ascii(200);
        assert_eq!(result.lines, 200);
        assert!(result.bytes > 0);
        assert!(result.line_count > 0);
        assert!(result.mb_per_s() > 0.0);
    }

    #[test]
    fn reflow_restores_dimensions_and_keeps_history() {
        let result = bench_reflow(500);
        assert_eq!(result.rows, 500);
        assert_eq!(result.dimensions, (COLS, ROWS));
        assert!(result.line_count > 0);
    }

    #[test]
    fn memory_bench_reports_pane_counts() {
        // 3000 lines/pane is well past the 256-row hot tail, so
        // `compact_cold()` must actually pack cold chunks.
        let result = bench_multi_pane_memory(2, 3000);
        assert_eq!(result.panes, 2);
        assert_eq!(result.lines_per_pane, 3000);
        assert_eq!(result.rss_delta_kib.is_some(), result.rss_kib.is_some());
        assert_eq!(result.rss_pre_pack_kib.is_some(), result.rss_kib.is_some());
        assert!(
            result.pack_stats.chunks_packed > 0,
            "compact_cold must pack cold chunks: {:?}",
            result.pack_stats
        );
        assert!(result.pack_stats.cold_chunks > 0);
        assert!(result.pack_stats.cold_body_bytes > 0);
    }
}
