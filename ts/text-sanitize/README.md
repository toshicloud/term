# @toshicloud/text-sanitize

Zero-dependency, linear-time, O(1)-memory sanitizer for VT500/ECMA-48 escape sequences, disallowed C0/DEL/C1 controls, bidi and zero-width controls, variation selectors, and Unicode Tags.

Behaviour matches the `toshi-text-sanitize` Rust crate in the same repository; the shared golden parity fixtures live in `crates/toshi-text-sanitize/testdata/parity_cases.tsv` and are executed by both the Rust and TypeScript test suites.

## API

```ts
import {
  createTerminalSanitizer,
  sanitizeExternalUrl,
  sanitizeHttpsUrl,
  sanitizeTerminalOutput,
  sanitizeText,
} from "@toshicloud/text-sanitize";

sanitizeText("\x1b[31mred\x1b[0m"); // "red"
sanitizeTerminalOutput("plain\ntext\t!"); // "plain\ntext\t!"
sanitizeExternalUrl("https://example.com"); // "https://example.com/"
sanitizeHttpsUrl("javascript:alert(1)"); // null

const stream = createTerminalSanitizer();
stream.push("\x1b[3"); // ""
stream.push("1mred"); // "red"
stream.push("\x1b[0m"); // ""
stream.flush(); // ""
```

`sanitizeText` and `sanitizeTerminalOutput` preserve `\n` and `\t`, drop `\r` and every other control character, and remove invisible format characters. `createTerminalSanitizer` produces the same output across arbitrary streaming chunk boundaries.

## Scripts

- `npm run build` — compile `src/` to `dist/`
- `npm run typecheck` — typecheck sources and tests
- `npm test` — run Vitest unit and Rust/TS parity tests
- `npm run check:dist` — rebuild and verify committed `dist/` is up to date
