//! Payload generators and toshi-vt benchmark scenarios.
//! Payload shapes follow the trex-bench reference generators
//! (write_seq / color_payload), reduced to toshi-vt-only code.

use std::io::Write as _;
use std::time::{Duration, Instant};

use toshi_vt::{Scrollback, VtParser};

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
#[derive(Clone, Copy, Debug)]
pub(crate) struct MemoryResult {
    pub(crate) panes: usize,
    pub(crate) lines_per_pane: usize,
    pub(crate) duration: Duration,
    pub(crate) rss_kib: Option<u64>,
    pub(crate) vsz_kib: Option<u64>,
    pub(crate) rss_delta_kib: Option<i64>,
}

/// Scenario 4: feed panes independent panes and report process RSS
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
    let retained: usize = grids.iter().map(|g| g.line_count() as usize).sum();
    std::hint::black_box(retained);
    let rss_kib = current_rss_kib();
    let vsz_kib = current_vsz_kib();
    let duration = start.elapsed();
    std::hint::black_box(&parsers);
    MemoryResult {
        panes,
        lines_per_pane,
        duration,
        rss_kib,
        vsz_kib,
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
        let result = bench_multi_pane_memory(3, 100);
        assert_eq!(result.panes, 3);
        assert_eq!(result.lines_per_pane, 100);
        assert_eq!(result.rss_delta_kib.is_some(), result.rss_kib.is_some());
    }
}
