//! toshi-bench: standalone toshi-vt benchmark harness.
//! Runs ASCII/SGR throughput, resize/reflow latency, and multi-pane
//! scrollback memory scenarios, prints a Markdown summary table to stdout,
//! and optionally writes the same report to --out <path>.

mod cli;
mod proc_stats;
mod report;
mod vt_bench;

use std::process::ExitCode;

use cli::{Args, Scale, Scenario};
use report::Row;
use vt_bench::{bench_ascii, bench_multi_pane_memory, bench_reflow, bench_sgr};

fn kib_fmt(value: Option<u64>) -> String {
    match value {
        Some(kib) => format!("{kib} KiB"),
        None => "N/A".to_owned(),
    }
}

fn run(args: &Args) -> Vec<Row> {
    let scale = Scale::for_quick(args.quick);
    let mut rows = Vec::new();
    if matches!(args.scenario, Scenario::All | Scenario::Ascii) {
        let r = bench_ascii(scale.ascii_lines);
        rows.push(Row::new(
            "ascii",
            format!("{} lines", r.lines),
            Some(r.mb_per_s()),
            r.duration.as_secs_f64() * 1e3,
            format!("{} bytes, {} rows retained", r.bytes, r.line_count),
        ));
    }
    if matches!(args.scenario, Scenario::All | Scenario::Sgr) {
        let r = bench_sgr(scale.sgr_lines);
        rows.push(Row::new(
            "sgr",
            format!("{} lines", r.lines),
            Some(r.mb_per_s()),
            r.duration.as_secs_f64() * 1e3,
            format!("{} bytes, {} rows retained", r.bytes, r.line_count),
        ));
    }
    if matches!(args.scenario, Scenario::All | Scenario::Reflow) {
        for rows_count in scale.reflow_rows {
            let r = bench_reflow(rows_count);
            rows.push(Row::new(
                "reflow",
                format!("{} rows 80x24->120x40->80x24", r.rows),
                None,
                r.duration.as_secs_f64() * 1e3,
                format!(
                    "{} rows retained afterwards, ends at {}x{}",
                    r.line_count, r.dimensions.0, r.dimensions.1
                ),
            ));
        }
    }
    if matches!(args.scenario, Scenario::All | Scenario::Memory) {
        let r = bench_multi_pane_memory(scale.memory_panes, scale.memory_lines_per_pane);
        let delta = match r.rss_delta_kib {
            Some(d) => format!(" ({d:+} KiB vs start)"),
            None => String::new(),
        };
        rows.push(Row::new(
            "memory",
            format!("{} panes x {} lines", r.panes, r.lines_per_pane),
            None,
            r.duration.as_secs_f64() * 1e3,
            format!(
                "RSS {}; VmSize {}{}",
                kib_fmt(r.rss_kib),
                kib_fmt(r.vsz_kib),
                delta
            ),
        ));
    }
    rows
}

fn main() -> ExitCode {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    let args = match cli::parse(&argv) {
        Ok(args) => args,
        Err(error) => {
            eprintln!("error: {error}\n\n{}", cli::HELP);
            return ExitCode::from(2);
        }
    };
    if args.help {
        print!("{}", cli::HELP);
        return ExitCode::SUCCESS;
    }
    let markdown = report::render(&run(&args));
    print!("{markdown}");
    if let Some(path) = &args.out
        && let Err(error) = std::fs::write(path, &markdown)
    {
        eprintln!("error: writing {}: {error}", path.display());
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}
