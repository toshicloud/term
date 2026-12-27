/**
 * Zero-dependency, linear-time, O(1)-state streaming sanitizer for VT500/ECMA-48
 * escape sequences, disallowed C0/DEL/C1 controls, and invisible Unicode format
 * characters.
 *
 * Behaviour matches the `toshi-text-sanitize` Rust crate's `sanitize_text`:
 * `\n` and `\t` are preserved, `\r` and every other C0/DEL/C1 control are
 * removed, and invisible format characters (soft hyphen, bidi controls/isolates,
 * zero-width formatters, variation selectors, BOM, and Unicode Tags) are removed.
 *
 * The parser is O(N) with no regexp backtracking and constant memory, so
 * arbitrarily long OSC/DCS/SOS/PM/APC payloads are discarded without buffering.
 */
/** Streaming terminal output sanitizer. */
export interface TerminalOutputSanitizer {
    /** Feed one chunk; returns the sanitized prefix ready to emit. */
    push(chunk: string): string;
    /** Finish the stream, returning any held trailing output and resetting state. */
    flush(): string;
}
/**
 * Stateful O(N) linear-time, O(1)-state ECMA-48 terminal output sanitizer.
 * Handles split-chunk 7-bit ESC (including intermediate sequences like `ESC ( B`),
 * CSI, OSC (terminated by BEL, `ESC \\`, or C1 ST), DCS/SOS/PM/APC (terminated by
 * `ESC \\` or C1 ST), and 8-bit C1 sequences across arbitrary chunk boundaries
 * without bounded holdback overflow or regex backtracking.
 */
export declare function createTerminalSanitizer(): TerminalOutputSanitizer;
/**
 * Strip terminal escapes, disallowed controls, bidi and zero-width markers, Unicode
 * tags, and variation selectors. Preserves \n and \t; drops \r and every other
 * control character.
 */
export declare function sanitizeText(input: string): string;
/**
 * Strip untrusted ANSI/CSI/OSC/DCS/SOS/PM/APC/C1 escapes, bidi override/isolate
 * controls, ZWSP/BOM, and non-printable C0/C1 control characters from terminal output.
 */
export declare function sanitizeTerminalOutput(input: string): string;
