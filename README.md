# toshicloud/term (`toshi-vt`, `toshi-vt-ratatui`, `toshi-pty-holder`, `toshi-pty-exec`, `toshi-text-sanitize`)

Pure-Rust terminal stack for Toshi Workspace and general Rust consumers:

- **`toshi-vt`** (`crates/toshi-vt`): `#![forbid(unsafe_code)]`, clockless
  virtual terminal (VT) parser, grid, reflow, scrollback, and stealth-text
  sanitization engine — extracted from `trex-vt`.
- **`toshi-pty-holder`** (`crates/toshi-pty-holder`): standalone per-PTY holder
  library and binary owning an authoritative `toshi-vt` instance over a
  private, token-authenticated Unix socket so terminal panes survive daemon
  restarts (see [`crates/toshi-pty-holder/README.md`](crates/toshi-pty-holder/README.md)).
- **[`toshi-pty-exec`](crates/toshi-pty-exec/README.md)**: standalone Unix PTY
  I/O, process-group supervision, and bounded output capture with optional
  redaction and private file-backed storage.
- **[`toshi-text-sanitize`](crates/toshi-text-sanitize/README.md)**:
  zero-dependency (`std`-only, `#![forbid(unsafe_code)]`) VT500/ECMA-48 escape
  sequence and invisible-Unicode text sanitizer with a zero-copy `Cow` fast
  path.
- **[`toshi-vt-ratatui`](crates/toshi-vt-ratatui/README.md)**:
  `ratatui-core` embedded terminal widget backed by `toshi-vt` and
  `toshi-text-sanitize`, with 24-byte inline `CellGlyph`, incremental dirty-row
  viewport diffing, `SnapshotWidget`, paste sanitization, and `crossterm` key
  encoding (keeping core `toshi-vt` free of `ratatui` and `crossterm`).
- **[`@toshicloud/xterm-host`](ts/xterm-host/README.md)**: TypeScript browser
  host for xterm.js with WebGL2 fallback, terminal-reply tagging, paste
  sanitization, and credited output backpressure, plus an optional Solid 2.0
  hook.

`toshi-vt` parses VT/ANSI input into a cell grid with scrollback history,
reflows soft-wrapped rows, and renders plain text, VT streams, or HTML. It is
clockless and contains no
`unsafe` code. There is no external `base64` crate dependency: the RFC 4648
codec used internally is in-tree safe Rust.

## Feature flags

The default feature set is empty (minimal headless build); Toshi Workspace
UI integration is opt-in:

| Features | Use |
|---|---|
| `--no-default-features` (the default) | Minimal headless / agent use — no workspace UI. |
| `--features workspace-ui` | Layout/paint workspace UI integration. |
| `--features graphics` | Image support backed by `flate2`. |
| `--all-features` | Everything above. |

```sh
cargo test --no-default-features   # minimal headless build
cargo test --all-features          # full workspace build
```

## Stealth-text sanitization

`format_plain_sanitized` renders scrollback to plain text while stripping
concealed content: hidden (SGR 8) cells, low-contrast cells (WCAG 2.x ratio
below the configured floor), invisible / zero-width / Default_Ignorable /
Cf codepoints, bidi controls, Unicode tag-block codepoints, variation
selectors, excess combining marks, and OSC 8 hyperlink metadata (plain text
never emits URIs). Stripped cells are replaced with a space so adjacent
visible tokens are never merged, and a `SanitizationReport` counts what was
removed per category.

```rust
use toshi_vt::{FormatScope, PlainFormatOptions, format_plain_sanitized};

let opts = PlainFormatOptions::default()
    .with_strip_hidden(true)
    .with_min_contrast_ratio(1.5)
    .with_strip_invisible_unicode(true)
    .with_strip_hyperlinks(true);

let (text, report) = format_plain_sanitized(&scrollback, FormatScope::Viewport, &opts);

if report.had_stealth_content() {
    eprintln!("stripped {} stealth items", report.total_stripped());
}
```

Defaults (`PlainFormatOptions::default()`) already enable trailing-space
trimming, hidden-cell stripping, invisible-Unicode stripping, and hyperlink
stripping, with a minimum contrast ratio of `1.5`.

## Benchmarks

Benchmarks live in the excluded `bench/` crate:

```sh
cd bench && cargo run --release -- --quick
```

The multi-pane memory scenario feeds each pane, then calls
`Scrollback::compact_cold()` on every pane so the reported RSS is the real
compressed (LZ4 cold-history packed) footprint; the aggregated `PackStats`
(chunks packed, cold/raw chunk and row counts, cold/raw byte sizes) is
reported in `MemoryResult::pack_stats` (`bench/src/vt_bench.rs`).

## Fuzzing

Deterministic seed-corpus tests live in the excluded `fuzz/` crate and run
on stable:

```sh
cd fuzz && cargo test --lib
```

For continuous fuzzing with libFuzzer (nightly required):

```sh
cargo +nightly fuzz run <target> --features libfuzzer
```

## License

Dual-licensed under either of:

- Apache License, Version 2.0 (`LICENSE-APACHE`)
- MIT License (`LICENSE-MIT`)

at your option (`Apache-2.0 OR MIT`).
