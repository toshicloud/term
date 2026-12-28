/**
 * Pure PTY protocol helpers for the web terminal: input-origin tagging, paste hardening and
 * frame-bounded output batching. No DOM, no xterm: unit-testable in isolation.
 */
import { sanitizeText } from "@toshicloud/text-sanitize";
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
export function classifyTerminalInput(data, opts) {
    if (opts?.fromKeyboard === true)
        return "HUMAN_INTERACTIVE";
    return data.length > 0 && AUTOMATED_REPLIES.test(data) ? "AUTOMATIC_INPUT" : "HUMAN_INTERACTIVE";
}
/**
 * Hardens clipboard text before it reaches the PTY: CRLF becomes LF, then `sanitizeText`
 * removes every ECMA-48 escape sequence (including bracketed-paste markers, so a paste cannot break
 * out of bracketed mode), lone CR, all C0/C1 controls except TAB and LF, and bidi/zero-width/BOM
 * codepoints. The result never contains ESC.
 */
export function sanitizeTerminalPaste(raw) {
    return sanitizeText(raw.replace(/\r\n/g, "\n"));
}
/**
 * Coalesces PTY output chunks and releases at most `maxCharsPerFrame` per animation frame
 * (`setTimeout(…, 0)` when `requestAnimationFrame` is unavailable). The pending count is
 * updated before `onFlush` runs, so `onFlush` observes the post-flush backpressure state.
 */
export function createBoundedWriteBatcher(options) {
    const maxChars = Math.max(1, Math.floor(options.maxCharsPerFrame));
    const highWater = Math.max(1, Math.floor(options.highWaterBytes));
    const chunks = [];
    let pending = 0;
    let frame;
    let disposed = false;
    const cancelFrame = () => {
        if (frame === undefined)
            return;
        if (frame.kind === "raf")
            cancelAnimationFrame(frame.id);
        else
            clearTimeout(frame.id);
        frame = undefined;
    };
    const takeUpTo = (limit) => {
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
            if (code >= 0xd800 && code <= 0xdbff)
                cut += out.length + cut > 1 ? -1 : 1;
            if (cut === 0)
                break;
            out += head.slice(0, cut);
            chunks[0] = head.slice(cut);
            break;
        }
        pending -= out.length;
        return out;
    };
    const runFrame = () => {
        frame = undefined;
        if (disposed)
            return;
        const out = takeUpTo(maxChars);
        schedule();
        if (out.length > 0)
            options.onFlush(out);
    };
    const schedule = () => {
        if (disposed || frame !== undefined || pending === 0)
            return;
        frame =
            typeof requestAnimationFrame === "function"
                ? { kind: "raf", id: requestAnimationFrame(runFrame) }
                : { kind: "timeout", id: setTimeout(runFrame, 0) };
    };
    return {
        enqueue(chunk) {
            if (disposed || chunk.length === 0)
                return;
            chunks.push(chunk);
            pending += chunk.length;
            schedule();
        },
        flushNow() {
            cancelFrame();
            if (disposed || pending === 0)
                return;
            const out = chunks.join("");
            chunks.length = 0;
            pending = 0;
            options.onFlush(out);
        },
        clear() {
            cancelFrame();
            chunks.length = 0;
            pending = 0;
        },
        dispose() {
            cancelFrame();
            chunks.length = 0;
            pending = 0;
            disposed = true;
        },
        pendingBytes: () => pending,
        isBackpressured: () => pending >= highWater,
    };
}
