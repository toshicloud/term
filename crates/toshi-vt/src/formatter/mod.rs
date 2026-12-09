//! Terminal text formatter: render a [`crate::Scrollback`] viewport (or its whole
//! retained text) as plain text, a replayable VT stream, or standalone HTML.
//!
//! The formatter is pure: it reads a [`crate::FrameSnapshot`] (viewport) or the
//! scrollback's retained text and returns a `String`. It never mutates the
//! terminal and never panics on malformed cell data.

mod document;
mod history;
mod html;
mod layout;
mod options;
mod plain;
mod sanitize;
mod sgr;
#[cfg(test)]
mod tests;
mod vt;

pub use document::format_scrollback;
// Crate-internal entry point, kept at the module root for parity with the
// single-file formatter; callers use `document::format_snapshot` internally.
#[allow(unused_imports)]
pub(crate) use document::format_snapshot;
pub use options::{FormatKind, FormatOptions, FormatScope};
pub use sanitize::{PlainFormatOptions, SanitizationReport, format_plain_sanitized};
