/**
 * Pure PTY protocol helpers for the web terminal: input-origin tagging, paste hardening and
 * frame-bounded output batching. No DOM, no xterm: unit-testable in isolation.
 */
/** Who produced a chunk of terminal input: a person, or the emulator answering a query. */
export type TerminalInputOrigin = "HUMAN_INTERACTIVE" | "AUTOMATIC_INPUT";
/** `leader` drives the PTY size from this viewport; `observe` never resizes the PTY. */
export type TerminalSizeControlMode = "leader" | "observe";
/** Matches input made only of one or more DECRQM mode reports (`CSI [?] Ps ; Pm $ y`). */
export declare const DECRQM_REPLIES: RegExp;
/**
 * Tags `data` as `AUTOMATIC_INPUT` when it consists solely of (one or more concatenated)
 * terminal query replies the emulator emitted on its own; anything else is `HUMAN_INTERACTIVE`.
 * `fromKeyboard` marks a chunk emitted for a live key event (Shift+F3 sends `ESC[1;2R`, which
 * looks like a CPR reply): it is always `HUMAN_INTERACTIVE`.
 */
export declare function classifyTerminalInput(data: string, opts?: {
    readonly fromKeyboard?: boolean;
}): TerminalInputOrigin;
/**
 * Hardens clipboard text before it reaches the PTY: CRLF becomes LF, then `sanitizeText`
 * removes every ECMA-48 escape sequence (including bracketed-paste markers, so a paste cannot break
 * out of bracketed mode), lone CR, all C0/C1 controls except TAB and LF, and bidi/zero-width/BOM
 * codepoints. The result never contains ESC.
 */
export declare function sanitizeTerminalPaste(raw: string): string;
export interface BoundedWriteBatcherOptions {
    /** Pending size at or above which `isBackpressured()` reports true (the CREDIT window). */
    readonly highWaterBytes: number;
    /**
     * Most characters handed to `onFlush` per animation frame. A bound of 1 still emits a surrogate
     * pair whole.
     */
    readonly maxCharsPerFrame: number;
    readonly onFlush: (chunk: string) => void;
}
export interface BoundedWriteBatcher {
    enqueue(chunk: string): void;
    /** Emits everything pending in one `onFlush` call, ignoring the per-frame bound. */
    flushNow(): void;
    /** Drops everything pending and cancels the scheduled frame. */
    clear(): void;
    /** `clear()`, and every later call becomes a no-op. */
    dispose(): void;
    /** Pending output size, counted in UTF-16 code units. */
    pendingBytes(): number;
    isBackpressured(): boolean;
}
/**
 * Coalesces PTY output chunks and releases at most `maxCharsPerFrame` per animation frame
 * (`setTimeout(…, 0)` when `requestAnimationFrame` is unavailable). The pending count is
 * updated before `onFlush` runs, so `onFlush` observes the post-flush backpressure state.
 */
export declare function createBoundedWriteBatcher(options: BoundedWriteBatcherOptions): BoundedWriteBatcher;
