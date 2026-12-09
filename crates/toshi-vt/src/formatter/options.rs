//! Output flavour, region and palette options.

use super::sanitize::{PlainFormatOptions, SanitizationReport, format_plain_sanitized};
use crate::palette::Palette;
use crate::scrollback::Scrollback;

/// Output flavour of the formatter.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FormatKind {
    /// Text only, no styling.
    #[default]
    Plain,
    /// A VT stream that recreates the text, SGR styling and OSC 8 links when
    /// replayed into a terminal. Hard line ends are `\r\n`.
    Vt,
    /// A `<pre>` block with inline styles and sanitized links.
    Html,
}

/// Which part of the terminal to format.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FormatScope {
    /// Only the visible viewport.
    #[default]
    Viewport,
    /// All retained history plus the screen. `Vt` and `Html` carry per-cell
    /// styling, grapheme text, underline colors and OSC 8 links of history rows
    /// exactly like the viewport; `Plain` is the retained text.
    All,
}

/// Formatter options.
#[derive(Clone, Debug, Default)]
pub struct FormatOptions {
    /// Output flavour.
    pub kind: FormatKind,
    /// Region to format.
    pub scope: FormatScope,
    /// Drop trailing blank cells from hard-ended rows and trailing blank
    /// rows from the output.
    pub trim_trailing_spaces: bool,
    /// Palette used to resolve colors for [`FormatKind::Html`]. `None` uses
    /// the default palette with the frame's application color overrides.
    pub palette: Option<Palette>,
}

impl FormatOptions {
    /// Sanitized plain-text options derived from these options:
    /// [`PlainFormatOptions::default`] with `trim_trailing_spaces` and
    /// `palette` copied from `self`.
    pub fn to_plain_options(&self) -> PlainFormatOptions {
        let mut plain =
            PlainFormatOptions::default().with_trim_trailing_spaces(self.trim_trailing_spaces);
        plain.palette = self.palette;
        plain
    }

    /// Formats `sb` over [`Self::scope`] as sanitized plain text using
    /// [`Self::to_plain_options`]; [`Self::kind`] is ignored.
    pub fn format_plain_sanitized(&self, sb: &Scrollback) -> (String, SanitizationReport) {
        format_plain_sanitized(sb, self.scope, &self.to_plain_options())
    }
}
