//! Minimal manual CLI parsing (zero external crates beyond toshi-vt).

use std::path::PathBuf;

/// Which benchmark scenarios to run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Scenario {
    All,
    Ascii,
    Sgr,
    Reflow,
    Memory,
}

impl Scenario {
    fn parse(value: &str) -> Result<Self, String> {
        match value {
            "all" => Ok(Self::All),
            "ascii" => Ok(Self::Ascii),
            "sgr" => Ok(Self::Sgr),
            "reflow" => Ok(Self::Reflow),
            "memory" => Ok(Self::Memory),
            other => Err(format!(
                "unknown scenario '{other}' (expected all|ascii|sgr|reflow|memory)"
            )),
        }
    }
}

/// Parsed command-line arguments.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Args {
    pub(crate) scenario: Scenario,
    pub(crate) quick: bool,
    pub(crate) out: Option<PathBuf>,
    pub(crate) help: bool,
}

impl Default for Args {
    fn default() -> Self {
        Self {
            scenario: Scenario::All,
            quick: false,
            out: None,
            help: false,
        }
    }
}

/// Work sizes for one run mode.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Scale {
    pub(crate) ascii_lines: usize,
    pub(crate) sgr_lines: usize,
    pub(crate) reflow_rows: [usize; 2],
    pub(crate) memory_panes: usize,
    pub(crate) memory_lines_per_pane: usize,
}

impl Scale {
    /// Normal sizes: ASCII 100K, SGR 50K, reflow 10K/50K rows, 100 panes.
    pub(crate) const NORMAL: Self = Self {
        ascii_lines: 100_000,
        sgr_lines: 50_000,
        reflow_rows: [10_000, 50_000],
        memory_panes: 100,
        memory_lines_per_pane: 1_000,
    };

    /// --quick sizes, sized to finish in well under 3 seconds.
    pub(crate) const QUICK: Self = Self {
        ascii_lines: 10_000,
        sgr_lines: 5_000,
        reflow_rows: [2_000, 5_000],
        memory_panes: 20,
        memory_lines_per_pane: 1_000,
    };

    pub(crate) fn for_quick(quick: bool) -> Self {
        if quick { Self::QUICK } else { Self::NORMAL }
    }
}

pub(crate) const HELP: &str = "toshi-bench -- standalone toshi-vt benchmark harness\n\nUsage: toshi-bench [OPTIONS]\n\nOptions:\n  --quick                Reduced sizes so the run completes in < 3 seconds\n  --scenario <NAME>      all | ascii | sgr | reflow | memory (default: all)\n  --out <PATH>           Also write the Markdown report to PATH\n  --help                 Show this help\n";

fn take_value<'a>(
    args: &'a [String],
    i: &mut usize,
    inline: Option<&'a str>,
    flag: &str,
) -> Result<String, String> {
    if let Some(value) = inline {
        if value.is_empty() {
            return Err(format!("{flag} requires a value"));
        }
        return Ok(value.to_owned());
    }
    *i += 1;
    args.get(*i)
        .filter(|v| !v.starts_with("--"))
        .cloned()
        .ok_or_else(|| format!("{flag} requires a value"))
}

/// Parse arguments (excluding the program name).
pub(crate) fn parse(args: &[String]) -> Result<Args, String> {
    let mut parsed = Args::default();
    let mut i = 0;
    while i < args.len() {
        let arg = &args[i];
        let (flag, inline) = match arg.split_once('=') {
            Some((name, value)) if name.starts_with("--") => (name, Some(value)),
            _ => (arg.as_str(), None),
        };
        match flag {
            "--help" | "-h" => parsed.help = true,
            "--quick" => parsed.quick = true,
            "--scenario" => {
                let value = take_value(args, &mut i, inline, "--scenario")?;
                parsed.scenario = Scenario::parse(&value)?;
            }
            "--out" => {
                let value = take_value(args, &mut i, inline, "--out")?;
                parsed.out = Some(PathBuf::from(value));
            }
            other => return Err(format!("unknown argument '{other}'")),
        }
        i += 1;
    }
    Ok(parsed)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse_str(input: &str) -> Result<Args, String> {
        parse(
            &input
                .split_whitespace()
                .map(ToOwned::to_owned)
                .collect::<Vec<_>>(),
        )
    }

    #[test]
    fn defaults_to_all_scenario() {
        let args = parse_str("").unwrap();
        assert_eq!(args.scenario, Scenario::All);
        assert!(!args.quick);
        assert_eq!(args.out, None);
    }

    #[test]
    fn parses_quick_scenario_and_out() {
        let args = parse_str("--quick --scenario sgr --out report.md").unwrap();
        assert!(args.quick);
        assert_eq!(args.scenario, Scenario::Sgr);
        assert_eq!(args.out.as_deref(), Some(std::path::Path::new("report.md")));
    }

    #[test]
    fn parses_inline_values_and_help() {
        let args = parse_str("--scenario=ascii --help").unwrap();
        assert_eq!(args.scenario, Scenario::Ascii);
        assert!(args.help);
    }

    #[test]
    fn rejects_unknown_and_missing_values() {
        assert!(parse_str("--bogus").is_err());
        assert!(parse_str("--scenario").is_err());
        assert!(parse_str("--scenario nope").is_err());
        assert!(parse_str("--out").is_err());
    }

    #[test]
    fn quick_scale_is_smaller_than_normal() {
        let quick = Scale::for_quick(true);
        let normal = Scale::for_quick(false);
        assert!(quick.ascii_lines < normal.ascii_lines);
        assert!(quick.memory_panes < normal.memory_panes);
    }
}
