//! Terminal core: VT parser, grid and scrollback, and the pure data types they
//! exchange with protocol, rendering and multiplexing layers.

#![forbid(unsafe_code)]

pub(crate) mod base64_rfc4648;
pub mod cell;
pub mod dirty;
pub mod encode;
pub mod formatter;
pub mod keys;
#[cfg(feature = "workspace-ui")]
pub mod layout;
#[cfg(feature = "workspace-ui")]
pub mod paint;
pub mod palette;
pub mod parser;
pub mod protocol;
pub mod scrollback;
pub mod snapshot;

pub use cell::{Attr, Cell, CursorShape, CursorState, Rgb, Underline};
pub use dirty::{DirtyRows, DirtyState};
pub use encode::{
    encode_decrpm, encode_focus, encode_key, encode_mouse, encode_paste, encode_size_report,
    paste_is_safe,
};
pub use formatter::{
    FormatKind, FormatOptions, FormatScope, PlainFormatOptions, SanitizationReport,
    format_plain_sanitized, format_scrollback,
};
pub use keys::*;
#[cfg(feature = "workspace-ui")]
pub use layout::{FloatingPane, FocusDir, PaneRect, PaneSnapshot, PaneTree, SplitDir};
#[cfg(feature = "workspace-ui")]
pub use paint::{
    ChromeMetrics, FontSettings, PaintCmd, PaintFrame, PaintRect, RendererConfig, RendererMetrics,
    SymbolMapping,
};
pub use palette::{DEFAULT_ANSI, Palette};
pub use parser::{VtParser, VtSink, find_special};
pub use protocol::{
    AgentState, AgentStatus, ClipboardPolicy, ColorOverrides, HostEvent, Osc7501Command,
    Osc7501Event, PackStats, TerminalEffect, format_osc_7501_reply, parse_osc_7501,
};
pub use scrollback::{
    GraphicsPolicy, OscCommand, Scrollback, SgrAttr, SharedRowPool, Tabstops, parse_osc, parse_sgr,
    parse_sgr_with_seps,
};
pub use snapshot::{
    CommandBlock, CommandBlockView, FrameSnapshot, GraphemeCell, GridPosition, HistoryImport,
    HistoryImportRejection, HistoryImportReport, HistoryLine, HoveredLink, HyperlinkSpan,
    ImageData, ImageFormat, ImageZBand, InlineImage, KITTY_BELOW_BACKGROUND_Z, KITTY_PLACEHOLDER,
    MAX_IMPORT_HISTORY_BYTES, MAX_IMPORT_HISTORY_ROWS, PaneProgress, PlaceholderFragment,
    PlaceholderGeometry, ProgressState, PromptMark, ScrollbarUi, SearchHit, SearchRow, SearchRows,
    SearchSpan, SearchUi, SelectionRange, SourceRect, TabInfo, TailLines, UnderlineColor,
    image_z_order, render_placeholder_fragment, underline_color_at, underline_color_to_id,
};
