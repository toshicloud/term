/**
 * Pure PTY protocol helpers for the web terminal: input-origin tagging, paste hardening and
 * frame-bounded output batching. No DOM, no xterm: unit-testable in isolation.
 */

import { sanitizeText } from "@toshicloud/text-sanitize";

/** Who produced a chunk of terminal input: a person, or the emulator answering a query. */
export type TerminalInputOrigin = "HUMAN_INTERACTIVE" | "AUTOMATIC_INPUT";

/** `leader` drives the PTY size from this viewport; `observe` never resizes the PTY. */
export type TerminalSizeControlMode = "leader" | "observe";

// DECRQM mode report: `CSI [?] Ps ; Pm $ y`.
const DECRQM_REPLY_SOURCE = "\\x1b\\[\\??\\d+;\\d+\\$y";

/** Matches input made only of one or more DECRQM mode reports (`CSI [?] Ps ; Pm $ y`). */
export const DECRQM_REPLIES = new RegExp(`^(?:${DECRQM_REPLY_SOURCE})+$`);

// One automated terminal reply: DEC private / DA2 / DA3 CSI reports, CPR, DSR status, DECRQM, OSC 10/11/12/4
// colour replies, and XTVERSION / DECRQSS DCS replies. Every alternative starts at ESC and has a bounded
// terminator, and no two match the same text, so the `^(?:…)+$` anchor below stays linear. The first one
// already covers the `?` forms of CPR and DSR.
const AUTOMATED_REPLY_SOURCE = [
  "\\x1b\\[\\?[\\d;]*[a-zA-Z]",
  "\\x1b\\[>[\\d;]*[a-zA-Z]",
  "\\x1b\\[=[\\d;]*[a-zA-Z]",
  "\\x1b\\[\\d+;\\d+R",
  "\\x1b\\[\\d+n",
  DECRQM_REPLY_SOURCE,
  "\\x1b\\](?:10|11|12|4);[^\\x07\\x1b]*(?:\\x07|\\x1b\\\\)",
  "\\x1bP(?:>\\||[01]\\$r)[^\\x1b]*\\x1b\\\\",
].join("|");
const AUTOMATED_REPLIES = new RegExp(`^(?:${AUTOMATED_REPLY_SOURCE})+$`);

/**
 * Tags `data` as `AUTOMATIC_INPUT` when it consists solely of (one or more concatenated)
 * terminal query replies the emulator emitted on its own; anything else is `HUMAN_INTERACTIVE`.
 * `fromKeyboard` marks a chunk emitted for a live key event (Shift+F3 sends `ESC[1;2R`, which
 * looks like a CPR reply): it is always `HUMAN_INTERACTIVE`.
 */
export function classifyTerminalInput(
  data: string,
  opts?: { readonly fromKeyboard?: boolean },
): TerminalInputOrigin {
  if (opts?.fromKeyboard === true) return "HUMAN_INTERACTIVE";
  return data.length > 0 && AUTOMATED_REPLIES.test(data) ? "AUTOMATIC_INPUT" : "HUMAN_INTERACTIVE";
}

/**
 * Hardens clipboard text before it reaches the PTY: CRLF becomes LF, then `sanitizeText`
 * removes every ECMA-48 escape sequence (including bracketed-paste markers, so a paste cannot break
 * out of bracketed mode), lone CR, all C0/C1 controls except TAB and LF, and bidi/zero-width/BOM
 * codepoints. The result never contains ESC.
 */
export function sanitizeTerminalPaste(raw: string): string {
  return sanitizeText(raw.replace(/\r\n/g, "\n"));
}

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

type FrameHandle = { readonly kind: "raf"; readonly id: number } | { readonly kind: "timeout"; readonly id: ReturnType<typeof setTimeout> };

/**
 * Coalesces PTY output chunks and releases at most `maxCharsPerFrame` per animation frame
 * (`setTimeout(…, 0)` when `requestAnimationFrame` is unavailable). The pending count is
 * updated before `onFlush` runs, so `onFlush` observes the post-flush backpressure state.
 */
export function createBoundedWriteBatcher(options: BoundedWriteBatcherOptions): BoundedWriteBatcher {
  const maxChars = Math.max(1, Math.floor(options.maxCharsPerFrame));
  const highWater = Math.max(1, Math.floor(options.highWaterBytes));
  const chunks: string[] = [];
  let pending = 0;
  let frame: FrameHandle | undefined;
  let disposed = false;

  const cancelFrame = (): void => {
    if (frame === undefined) return;
    if (frame.kind === "raf") cancelAnimationFrame(frame.id);
    else clearTimeout(frame.id);
    frame = undefined;
  };

  const takeUpTo = (limit: number): string => {
    let out = "";
    while (chunks.length > 0 && out.length < limit) {
      const head = chunks[0] ?? "";
      const room = limit - out.length;
      if (head.length <= room) {
        out += head;
        chunks.shift();
        continue;
      }
      // Never split a UTF-16 surrogate pair across frames: leave it for the next frame, or take it
      // whole when it is the first thing in this one.
      let cut = room;
      const code = head.charCodeAt(cut - 1);
      if (code >= 0xd800 && code <= 0xdbff) cut += out.length + cut > 1 ? -1 : 1;
      if (cut === 0) break;
      out += head.slice(0, cut);
      chunks[0] = head.slice(cut);
      break;
    }
    pending -= out.length;
    return out;
  };

  const runFrame = (): void => {
    frame = undefined;
    if (disposed) return;
    const out = takeUpTo(maxChars);
    schedule();
    if (out.length > 0) options.onFlush(out);
  };

  const schedule = (): void => {
    if (disposed || frame !== undefined || pending === 0) return;
    frame =
      typeof requestAnimationFrame === "function"
        ? { kind: "raf", id: requestAnimationFrame(runFrame) }
        : { kind: "timeout", id: setTimeout(runFrame, 0) };
  };

  return {
    enqueue(chunk: string): void {
      if (disposed || chunk.length === 0) return;
      chunks.push(chunk);
      pending += chunk.length;
      schedule();
    },
    flushNow(): void {
      cancelFrame();
      if (disposed || pending === 0) return;
      const out = chunks.join("");
      chunks.length = 0;
      pending = 0;
      options.onFlush(out);
    },
    clear(): void {
      cancelFrame();
      chunks.length = 0;
      pending = 0;
    },
    dispose(): void {
      cancelFrame();
      chunks.length = 0;
      pending = 0;
      disposed = true;
    },
    pendingBytes: () => pending,
    isBackpressured: () => pending >= highWater,
  };
}