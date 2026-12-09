//! Retained history text output.

use super::html::{escape_html, pre_open};
use super::options::{FormatKind, FormatOptions};

// ---------------------------------------------------------------------------
// Whole-history scope
// ---------------------------------------------------------------------------

pub(super) fn format_history(text: &str, opts: &FormatOptions) -> String {
    let body = if opts.trim_trailing_spaces {
        let mut lines: Vec<&str> = text
            .strip_suffix('\n')
            .unwrap_or(text)
            .split('\n')
            .map(|l| l.trim_end_matches(' '))
            .collect();
        while lines.last().is_some_and(|l| l.is_empty()) {
            lines.pop();
        }
        lines.join("\n")
    } else {
        text.to_owned()
    };
    match opts.kind {
        FormatKind::Plain => body,
        FormatKind::Vt => body.replace('\n', "\r\n"),
        FormatKind::Html => {
            let pal = opts.palette.unwrap_or_default();
            let mut out = pre_open(&pal);
            escape_html(&mut out, &body);
            out.push_str("</pre>");
            out
        }
    }
}
