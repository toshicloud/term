//! Clean Markdown table formatter for stdout / the optional --out file.

/// One benchmark result row.
#[derive(Clone, Debug)]
pub(crate) struct Row {
    pub(crate) scenario: String,
    pub(crate) detail: String,
    pub(crate) throughput_mb_s: Option<f64>,
    pub(crate) time_ms: f64,
    pub(crate) note: String,
}

impl Row {
    pub(crate) fn new(
        scenario: impl Into<String>,
        detail: impl Into<String>,
        throughput_mb_s: Option<f64>,
        time_ms: f64,
        note: impl Into<String>,
    ) -> Self {
        Self {
            scenario: scenario.into(),
            detail: detail.into(),
            throughput_mb_s,
            time_ms,
            note: note.into(),
        }
    }
}

/// Render rows as a Markdown table (always includes the header).
pub(crate) fn render(rows: &[Row]) -> String {
    let mut out = String::from(
        "# toshi-bench results\n\n| scenario | detail | throughput | time | notes |\n|---|---|---:|---:|---|\n",
    );
    for row in rows {
        let throughput = match row.throughput_mb_s {
            Some(value) => format!("{value:.1} MB/s"),
            None => "—".to_owned(),
        };
        out.push_str(&format!(
            "| {} | {} | {} | {:.3} ms | {} |\n",
            row.scenario, row.detail, throughput, row.time_ms, row.note
        ));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_header_and_rows() {
        let md = render(&[Row::new("ascii", "10K lines", Some(123.4), 1.5, "ok")]);
        assert!(md.contains("| scenario | detail | throughput | time | notes |"));
        assert!(md.contains("| ascii | 10K lines | 123.4 MB/s | 1.500 ms | ok |"));
    }

    #[test]
    fn renders_dash_for_unknown_throughput() {
        let md = render(&[Row::new("memory", "20 panes", None, 2.0, "N/A")]);
        assert!(md.contains("| — |"));
    }
}
