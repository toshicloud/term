# @toshicloud/xterm-host

Browser host for [xterm.js](https://xtermjs.org): WebGL2 rendering with a DOM fallback, terminal-reply tagging, paste sanitization, and frame-bounded output with credit backpressure. The core has no framework dependency; an optional Solid 2.0 hook lives at `@toshicloud/xterm-host/solid`.

## Install

```sh
npm install @toshicloud/xterm-host @toshicloud/text-sanitize @xterm/xterm @xterm/addon-fit @xterm/addon-webgl
```

The package has no `dependencies`; everything it uses is a peer:

| Peer | Required |
|---|---|
| `@xterm/xterm`, `@xterm/addon-fit`, `@toshicloud/text-sanitize` | yes |
| `@xterm/addon-webgl` | no — without it the DOM renderer is used |
| `solid-js`, `@solidjs/web` | only for `./solid` |

xterm needs its stylesheet, which this package does not import for you:

```ts
import "@xterm/xterm/css/xterm.css";
```

## Core

```ts
import {
  classifyTerminalInput,
  createCreditedOutput,
  DEFAULT_CREDIT_WINDOW_BYTES,
  DEFAULT_MAX_CHUNK_CHARS_PER_FRAME,
  mountXtermHost,
  sanitizeTerminalPaste,
} from "@toshicloud/xterm-host";

const host = mountXtermHost(container, {
  onData: (data, fromKeyboard) => send(data, classifyTerminalInput(data, { fromKeyboard })),
  onRendererChange: (renderer) => console.log(renderer), // "webgl2" | "dom-fallback" | "text-fallback"
  transformPaste: sanitizeTerminalPaste,
});

const output = createCreditedOutput({
  highWaterBytes: DEFAULT_CREDIT_WINDOW_BYTES,
  maxCharsPerFrame: DEFAULT_MAX_CHUNK_CHARS_PER_FRAME,
  write: (chunk) => host.write(chunk),
});
for await (const chunk of ptyOutput) {
  output.enqueue(chunk);
  await output.waitForCredit(signal);
}
```

- `mountXtermHost` attaches the WebGL2 renderer once its addon loads and returns to the DOM renderer if WebGL2 is missing or its context is lost. If xterm cannot open at all, it reports `text-fallback` and every method is a no-op.
- `host.reset()` replaces the terminal once output was written, so buffered output and late query replies never reach the next PTY.
- `classifyTerminalInput` returns `AUTOMATIC_INPUT` for replies the emulator sends by itself (DA, CPR, DSR, DECRQM, DECRQSS, XTVERSION and OSC colour reports) and `HUMAN_INTERACTIVE` for everything else. `DECRQM_REPLIES` matches mode reports alone.
- `createCreditedOutput` writes at most `maxCharsPerFrame` per animation frame without splitting surrogate pairs; `waitForCredit` waits while `highWaterBytes` or more is pending.
- `pasteSanitizedIntoInput` applies the same paste sanitization to a single-line `<input>`.

## Theme

Colours and font come from CSS custom properties on the container, read each time a terminal opens. Pass `theme.cssVars` to use your own names; any you leave out keep their default.

| Key | Default |
|---|---|
| `background` | `--terminal-bg` |
| `foreground` | `--terminal-fg` |
| `cursor` | `--terminal-cursor` |
| `selectionBackground` | `--terminal-selection-bg` |
| `fontFamily` | `--font-mono` |

```ts
mountXtermHost(container, {
  ...options,
  theme: { cssVars: { background: "--app-code-bg", cursor: "--app-accent" } },
});
```

## Solid

```tsx
import {
  DEFAULT_CREDIT_WINDOW_BYTES,
  DEFAULT_MAX_CHUNK_CHARS_PER_FRAME,
  useXtermHost,
} from "@toshicloud/xterm-host/solid";

function TerminalView(props: { readonly enabled: boolean }) {
  const xterm = useXtermHost({
    creditWindowBytes: DEFAULT_CREDIT_WINDOW_BYTES,
    maxCharsPerFrame: DEFAULT_MAX_CHUNK_CHARS_PER_FRAME,
    theme: { cssVars: { background: "--app-code-bg" } },
  });
  xterm.mount({
    inputEnabled: () => props.enabled,
    connect: () => ({
      onData: (data, fromKeyboard) => send(data, fromKeyboard),
      fit: (host) => {
        const size = host.proposeFit();
        if (size !== undefined) host.resize(size.rows, size.cols);
      },
    }),
  });
  return <div ref={xterm.ref} data-renderer={xterm.renderer()} />;
}
```

The hook owns the host, its `ResizeObserver` and the output buffer (`xterm.output`), and disposes all three with the component.

## Scripts

- `npm run build` — compile `src/` to `dist/`
- `npm run typecheck` — typecheck sources and tests
- `npm test` — run Vitest
- `npm run check:dist` — rebuild and verify committed `dist/` is up to date
