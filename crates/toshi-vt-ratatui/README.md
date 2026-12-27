# toshi-vt-ratatui

Embedded [`ratatui-core`](https://crates.io/crates/ratatui-core) terminal widget
backed by [`toshi-vt`](../toshi-vt) and
[`toshi-text-sanitize`](../toshi-text-sanitize), with `#![forbid(unsafe_code)]`.

Core `toshi-vt` stays completely free of `ratatui` and `crossterm`; this crate
bridges the pure VT engine to `ratatui_core::buffer::Buffer` rendering and
`crossterm::event::KeyEvent` input encoding.

## Features

- **`VtEngine` trait & `ToshiVtEngine`:** pure-Rust virtual terminal seam with
  panic containment, bounded event queue (`MAX_PENDING_EVENTS = 1024`),
  OSC 7501 agent status events, mouse mode tracking/encoding (SGR 1006,
  SGR-Pixels 1016, legacy X10), focus events (DECSET 1004), and bracketed
  paste.
- **24-byte inline `CellGlyph`:** stores ASCII, CJK, emoji, and grapheme
  clusters up to 24 UTF-8 bytes inline without heap allocation, with a heap
  fallback for longer clusters.
- **Incremental dirty-row diffing:** `ToshiVtEngine::snapshot_viewport` reuses
  scratch buffers and reports `VtDirtyRows::None`, `VtDirtyRows::Rows(Vec<u16>)`,
  or `VtDirtyRows::All`, including multi-codepoint grapheme cluster changes.
- **`SnapshotWidget` & `TerminalPaneState`:** implements
  `ratatui_core::widgets::Widget` directly against `ratatui_core::buffer::Buffer`
  with cell sanitization, wide-glyph continuation skipping, full RGB / 256-color
  / ANSI-16 mapping, and optional `TerminalPalette` customization.
- **Input & paste helpers:** `encode_key_event` converts `crossterm::event::KeyEvent`
  to VT100/xterm bytes; `sanitize_paste_text` strips escape sequences, control
  characters, bare `\r`, and invisible/bidi characters before writing to a PTY.

## Example

```rust
use ratatui_core::buffer::Buffer;
use ratatui_core::layout::Rect;
use ratatui_core::widgets::Widget;
use toshi_vt_ratatui::{SnapshotWidget, TerminalPalette, TerminalPaneState};

let mut pane = TerminalPaneState::new(4, 20, 100);
pane.process(b"\x1b[1;32mHello\x1b[0m terminal");

let area = Rect::new(0, 0, 20, 4);
let mut buf = Buffer::empty(area);
let snapshot = pane.engine().snapshot_viewport();
SnapshotWidget::new(&snapshot)
    .palette(TerminalPalette::dark())
    .render(area, &mut buf);
```

## License

Dual-licensed under either of:

- Apache License, Version 2.0 ([LICENSE-APACHE](LICENSE-APACHE))
- MIT License ([LICENSE-MIT](LICENSE-MIT))

at your option (`Apache-2.0 OR MIT`).