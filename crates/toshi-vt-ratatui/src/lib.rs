//! Embedded `ratatui-core` terminal widget backed by `toshi-vt` and `toshi-text-sanitize`.
//!
//! Core `toshi-vt` stays free of `ratatui` and `crossterm`. This crate provides:
//!
//! - [`VtEngine`], a pure-Rust virtual-terminal seam with [`CellGlyph`], [`VtCell`],
//!   [`VtViewportSnapshot`], [`VtDirtyRows`], mouse/focus reporting, and [`sanitize_paste_text`].
//! - [`ToshiVtEngine`], the default [`VtEngine`] backed by `toshi-vt` with panic containment,
//!   bounded event queues, and incremental dirty-row viewport diffing.
//! - [`SnapshotWidget`], [`TerminalPalette`], and [`TerminalPaneState`], rendering directly into
//!   `ratatui_core::buffer::Buffer` with cell sanitization and wide-glyph continuation skipping.
//! - [`encode_key_event`], converting `crossterm::event::KeyEvent` into raw VT100/xterm bytes.

#![forbid(unsafe_code)]

pub mod toshi_vt_engine;
pub mod vt_engine;
pub mod widget;

pub use toshi_vt_engine::{DefaultVtEngine, ToshiVtEngine};
pub use vt_engine::{
    CELL_GLYPH_INLINE_CAPACITY, CellGlyph, VtAgentStatus, VtCell, VtCellAttrs, VtColor, VtCursor,
    VtDirtyRows, VtEngine, VtEvent, VtMouseButton, VtMouseEvent, VtMouseKind, VtMouseModes,
    VtMouseTracking, VtViewportSnapshot, sanitize_paste_text,
};
pub use widget::{
    SnapshotWidget, TerminalPalette, TerminalPaneState, cursor_position_in_area, encode_key_event,
    map_vt_color, render_snapshot_into, vt_cell_style,
};
