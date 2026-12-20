# toshi-text-sanitize

Zero-dependency (`std`-only, `#![forbid(unsafe_code)]`) text sanitizer that strips
VT500/ECMA-48 escape sequences (CSI, OSC, DCS, SOS, PM, APC, 8-bit C1, and nF
intermediate sequences), disallowed C0/DEL/C1 control characters, and invisible
Unicode format characters (zero-width marks, bidi overrides/isolates, soft hyphen,
BOM, variation selectors, and the Unicode Tags block).

## Features

- **Zero external dependencies:** empty `[dependencies]` table, pure `std`.
- **No `unsafe`:** `#![forbid(unsafe_code)]`.
- **Zero-copy fast path:** `sanitize_with`, `sanitize_terminal_text`,
  `sanitize_single_line_text`, and `sanitize_multiline_text` return `Cow::Borrowed`
  when the input is already clean.
- **Canonical 8-state VT500/ECMA-48 parser:** O(N) time, O(1) state.
- **Untrusted text & header helpers:** `sanitize_untrusted_text` normalizes
  `\r\n` to `\n` and returns a `Sanitized { text, stripped }` count;
  `sanitize_header_value` produces a clean single-line header string.

## Example

```rust
use std::borrow::Cow;
use toshi_text_sanitize::{sanitize_terminal_text, sanitize_untrusted_text};

assert_eq!(sanitize_terminal_text("\x1b[31mred\x1b[0m"), "red");
assert!(matches!(sanitize_terminal_text("clean"), Cow::Borrowed("clean")));

let sanitized = sanitize_untrusted_text("hi\u{200B}\u{E0041}\r\nbye");
assert_eq!(sanitized.text, "hi\nbye");
assert_eq!(sanitized.stripped, 2);
```

## License

Dual-licensed under either of:

- Apache License, Version 2.0 ([LICENSE-APACHE](LICENSE-APACHE))
- MIT License ([LICENSE-MIT](LICENSE-MIT))

at your option (`Apache-2.0 OR MIT`).
