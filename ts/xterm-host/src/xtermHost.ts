import { FitAddon } from "@xterm/addon-fit";
import type { Terminal } from "@xterm/xterm";
import * as xterm from "@xterm/xterm";

import { resolveTerminalTheme, type TerminalThemeOptions } from "./theme.js";

// Bundlers load xterm's ES module, which exports `Terminal` by name. Node loads its CommonJS build, whose
// exports are only reachable through `default`.
const xtermModule: {
  readonly Terminal?: typeof Terminal;
  readonly default?: { readonly Terminal: typeof Terminal };
} = xterm;

function createTerminal(options: ConstructorParameters<typeof Terminal>[0]): Terminal {
  const TerminalClass = xtermModule.Terminal ?? xtermModule.default?.Terminal;
  if (TerminalClass === undefined) throw new Error("@xterm/xterm does not export Terminal");
  return new TerminalClass(options);
}

/** `text-fallback`: xterm could not mount at all; the sanitized `<pre>` is the only view. */
export type TerminalRenderer = "webgl2" | "dom-fallback" | "text-fallback";

export interface XtermHostOptions {
  /**
   * Every chunk xterm emits: keystrokes, pastes and automatic query replies. `fromKeyboard` is true
   * when xterm emitted `data` for a live key event (`onKey`), such as Shift+F3 sending `ESC[1;2R`.
   */
  readonly onData: (data: string, fromKeyboard: boolean) => void;
  readonly onRendererChange: (renderer: TerminalRenderer) => void;
  /** Applied to clipboard text before xterm sees it. */
  readonly transformPaste: (raw: string) => string;
  /** CSS custom properties the colours and font are read from; see `DEFAULT_TERMINAL_CSS_VARS`. */
  readonly theme?: TerminalThemeOptions;
}

export interface XtermHost {
  renderer(): TerminalRenderer;
  /** Raw PTY output; xterm parses escape sequences itself. */
  write(data: string): void;
  /** Rows/cols that would fill the container, or undefined when it has no usable layout. */
  proposeFit(): { readonly rows: number; readonly cols: number } | undefined;
  resize(rows: number, cols: number): void;
  /** Disposes the emulator and opens a fresh one, dropping its pending write buffer and replies. */
  reset(): void;
  setInputEnabled(enabled: boolean): void;
  dispose(): void;
}

function textFallbackHost(): XtermHost {
  return {
    renderer: () => "text-fallback",
    write: () => {},
    proposeFit: () => undefined,
    resize: () => {},
    reset: () => {},
    setInputEnabled: () => {},
    dispose: () => {},
  };
}

interface XtermSession {
  readonly term: Terminal;
  readonly fit: FitAddon;
  /** Set once PTY output reached this emulator; a reset before then has nothing to discard. */
  written: boolean;
  dispose(): void;
}

/**
 * Mounts xterm + FitAddon into `container` and lazily upgrades to the WebGL2 renderer. A WebGL2
 * failure (missing context or a later context loss) disposes the addon and keeps xterm's default
 * DOM renderer; a failing `open()` (no canvas/layout, as in happy-dom) yields `text-fallback`.
 * `reset()` replaces the whole `Terminal`, so output xterm still has buffered for the previous
 * PTY (and any query reply it would trigger) can never reach the next one.
 */
export function mountXtermHost(container: HTMLElement, options: XtermHostOptions): XtermHost {
  let disposed = false;
  let inputEnabled = true;
  let current: TerminalRenderer | undefined;
  const setRenderer = (next: TerminalRenderer): void => {
    if (disposed || next === current) return;
    current = next;
    options.onRendererChange(next);
  };

  const open = (size?: { readonly rows: number; readonly cols: number }): XtermSession | undefined => {
    let terminal: Terminal | undefined;
    const fit = new FitAddon();
    try {
      const { fontFamily, theme } = resolveTerminalTheme(container, options.theme);
      terminal = createTerminal({
        allowProposedApi: false,
        convertEol: false,
        cursorBlink: true,
        fontFamily,
        fontSize: 12,
        scrollback: 5000,
        ...(size === undefined ? {} : { rows: size.rows, cols: size.cols }),
        // PTY output is untrusted: OSC 8 hyperlinks never open anything from here.
        linkHandler: { activate: () => {} },
        theme,
      });
      terminal.loadAddon(fit);
      terminal.open(container);
    } catch {
      try {
        terminal?.dispose();
      } catch {
        // A half-opened terminal may fail to dispose; the container is reset below either way.
      }
      container.replaceChildren();
      return undefined;
    }

    const term = terminal;
    let closed = false;
    term.options.disableStdin = !inputEnabled;
    // xterm fires `onKey` synchronously right before the `onData` of the same key event, so a
    // matching chunk in the same task is keyboard input even when it looks like a query reply.
    let keyData: string | undefined;
    const keySub = term.onKey(({ key }) => {
      keyData = key;
      queueMicrotask(() => {
        keyData = undefined;
      });
    });
    const dataSub = term.onData((data) => {
      const fromKeyboard = keyData !== undefined && keyData === data;
      keyData = undefined;
      if (!disposed && !closed) options.onData(data, fromKeyboard);
    });

    let webglDispose: (() => void) | undefined;
    void import("@xterm/addon-webgl")
      .then(({ WebglAddon }) => {
        if (disposed || closed) return;
        const addon = new WebglAddon();
        try {
          term.loadAddon(addon);
        } catch {
          try {
            addon.dispose();
          } catch {
            // Already torn down by the failed activation.
          }
          setRenderer("dom-fallback");
          return;
        }
        const lossSub = addon.onContextLoss(() => {
          webglDispose?.();
          if (!closed) setRenderer("dom-fallback");
        });
        webglDispose = () => {
          webglDispose = undefined;
          lossSub.dispose();
          try {
            addon.dispose();
          } catch {
            // A lost context can make addon teardown throw; xterm falls back to its DOM renderer.
          }
        };
        setRenderer("webgl2");
      })
      .catch(() => {
        if (!closed) setRenderer("dom-fallback");
      });

    return {
      term,
      fit,
      written: false,
      dispose: () => {
        if (closed) return;
        closed = true;
        webglDispose?.();
        keySub.dispose();
        dataSub.dispose();
        term.dispose();
      },
    };
  };

  let session = open();
  if (session === undefined) {
    setRenderer("text-fallback");
    return textFallbackHost();
  }
  setRenderer("dom-fallback");

  // Capture phase on the container runs before xterm's own textarea listener, so unsanitized
  // clipboard text never reaches the emulator; `paste()` applies bracketed-paste framing itself.
  const onPaste = (event: ClipboardEvent): void => {
    event.preventDefault();
    event.stopImmediatePropagation();
    const raw = event.clipboardData?.getData("text/plain") ?? "";
    const safe = options.transformPaste(raw);
    if (safe.length > 0 && inputEnabled && !disposed) session?.term.paste(safe);
  };
  container.addEventListener("paste", onPaste, { capture: true });

  return {
    renderer: () => current ?? "text-fallback",
    write: (data) => {
      if (disposed || session === undefined || data.length === 0) return;
      session.written = true;
      session.term.write(data);
    },
    proposeFit: () => {
      if (disposed || session === undefined) return undefined;
      let dims: { readonly rows: number; readonly cols: number } | undefined;
      try {
        dims = session.fit.proposeDimensions();
      } catch {
        return undefined;
      }
      if (dims === undefined) return undefined;
      const { rows, cols } = dims;
      if (!Number.isFinite(rows) || !Number.isFinite(cols) || rows < 1 || cols < 1) return undefined;
      return { rows: Math.floor(rows), cols: Math.floor(cols) };
    },
    resize: (rows, cols) => {
      const term = session?.term;
      if (disposed || term === undefined || (term.rows === rows && term.cols === cols)) return;
      try {
        term.resize(cols, rows);
      } catch {
        // Out-of-range or detached: keep the previous geometry.
      }
    },
    reset: () => {
      if (disposed || session === undefined) return;
      if (!session.written) {
        session.term.reset();
        return;
      }
      const size = { rows: session.term.rows, cols: session.term.cols };
      session.dispose();
      container.replaceChildren();
      session = open(size);
      setRenderer(session === undefined ? "text-fallback" : "dom-fallback");
    },
    setInputEnabled: (enabled) => {
      inputEnabled = enabled;
      if (!disposed && session !== undefined) session.term.options.disableStdin = !enabled;
    },
    dispose: () => {
      if (disposed) return;
      session?.dispose();
      session = undefined;
      disposed = true;
      container.removeEventListener("paste", onPaste, { capture: true });
    },
  };
}