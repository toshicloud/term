import { type TerminalThemeOptions } from "./theme.js";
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
    proposeFit(): {
        readonly rows: number;
        readonly cols: number;
    } | undefined;
    resize(rows: number, cols: number): void;
    /** Disposes the emulator and opens a fresh one, dropping its pending write buffer and replies. */
    reset(): void;
    setInputEnabled(enabled: boolean): void;
    dispose(): void;
}
/**
 * Mounts xterm + FitAddon into `container` and lazily upgrades to the WebGL2 renderer. A WebGL2
 * failure (missing context or a later context loss) disposes the addon and keeps xterm's default
 * DOM renderer; a failing `open()` (no canvas/layout, as in happy-dom) yields `text-fallback`.
 * `reset()` replaces the whole `Terminal`, so output xterm still has buffered for the previous
 * PTY (and any query reply it would trigger) can never reach the next one.
 */
export declare function mountXtermHost(container: HTMLElement, options: XtermHostOptions): XtermHost;
