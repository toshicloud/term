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
const STATE_GROUND = 0;
const STATE_ESC = 1;
const STATE_ESC_INTERMEDIATE = 2;
const STATE_CSI_PARAM = 3;
const STATE_CSI_INTERMEDIATE = 4;
const STATE_CSI_IGNORE = 5;
const STATE_OSC = 6;
const STATE_STRING = 7;
function isStrippedGroundChar(code) {
    if (code < 0x20) {
        // Preserve \t (0x09) and \n (0x0a); strip all other C0 controls including \r (0x0d).
        return code !== 0x09 && code !== 0x0a;
    }
    if (code < 0x7f) {
        return false;
    }
    if (code <= 0x9f || code === 0x00ad || code === 0x061c || code === 0xfeff) {
        return true;
    }
    if (code >= 0x200b && code <= 0x200f) {
        return true;
    }
    if (code >= 0x2028 && code <= 0x202e) {
        return true;
    }
    if (code >= 0x2060 && code <= 0x206f) {
        return true;
    }
    return ((code >= 0xfe00 && code <= 0xfe0f) ||
        (code >= 0xe0000 && code <= 0xe007f) ||
        (code >= 0xe0100 && code <= 0xe01ef));
}
function c1IntroducerState(code) {
    switch (code) {
        case 0x9b: // C1 CSI
            return STATE_CSI_PARAM;
        case 0x9d: // C1 OSC
            return STATE_OSC;
        case 0x90: // C1 DCS
        case 0x98: // C1 SOS
        case 0x9e: // C1 PM
        case 0x9f: // C1 APC
            return STATE_STRING;
        default:
            return undefined;
    }
}
/**
 * Stateful O(N) linear-time, O(1)-state ECMA-48 terminal output sanitizer.
 * Handles split-chunk 7-bit ESC (including intermediate sequences like `ESC ( B`),
 * CSI, OSC (terminated by BEL, `ESC \\`, or C1 ST), DCS/SOS/PM/APC (terminated by
 * `ESC \\` or C1 ST), and 8-bit C1 sequences across arbitrary chunk boundaries
 * without bounded holdback overflow or regex backtracking.
 */
export function createTerminalSanitizer() {
    let state = STATE_GROUND;
    let pendingHighSurrogate = "";
    return {
        push(chunk) {
            if (chunk.length === 0)
                return "";
            // Defer a possible split code point, even when it follows an escape sequence.
            let input = pendingHighSurrogate + chunk;
            const last = input.charCodeAt(input.length - 1);
            if (last >= 0xd800 && last <= 0xdbff) {
                pendingHighSurrogate = input.slice(-1);
                input = input.slice(0, -1);
            }
            else {
                pendingHighSurrogate = "";
            }
            let out = "";
            let runStart = -1;
            const emitGround = (code, index) => {
                if (code === 0x1b) {
                    if (runStart !== -1) {
                        out += input.slice(runStart, index);
                        runStart = -1;
                    }
                    state = STATE_ESC;
                    return;
                }
                const c1 = c1IntroducerState(code);
                if (c1 !== undefined) {
                    if (runStart !== -1) {
                        out += input.slice(runStart, index);
                        runStart = -1;
                    }
                    state = c1;
                    return;
                }
                if (isStrippedGroundChar(code)) {
                    if (runStart !== -1) {
                        out += input.slice(runStart, index);
                        runStart = -1;
                    }
                    return;
                }
                if (runStart === -1) {
                    runStart = index;
                }
            };
            // VT500 executes a C0 control met inside an escape/CSI sequence WITHOUT leaving that sequence:
            // \t and \n keep their effect (emitted), every other C0 and DEL is stripped, and the sequence
            // carries on, so its trailing parameter/final bytes can never leak as text. Escape states are
            // only entered with no pending ground run (runStart === -1), so emitting here keeps order.
            const executeInSequence = (code) => {
                if (code === 0x09 || code === 0x0a) {
                    out += code === 0x09 ? "\t" : "\n";
                }
            };
            for (let i = 0; i < input.length;) {
                const code = input.codePointAt(i);
                switch (state) {
                    case STATE_GROUND: {
                        emitGround(code, i);
                        break;
                    }
                    case STATE_ESC: {
                        if (code === 0x5b) {
                            // ESC [ -> CSI
                            state = STATE_CSI_PARAM;
                        }
                        else if (code === 0x5d) {
                            // ESC ] -> OSC
                            state = STATE_OSC;
                        }
                        else if (code === 0x50 || code === 0x58 || code === 0x5e || code === 0x5f) {
                            // ESC P (DCS), ESC X (SOS), ESC ^ (PM), ESC _ (APC)
                            state = STATE_STRING;
                        }
                        else if (code >= 0x20 && code <= 0x2f) {
                            // Intermediate bytes (e.g., ESC ( B, ESC ) 0, ESC # 8)
                            state = STATE_ESC_INTERMEDIATE;
                        }
                        else if (code >= 0x30 && code <= 0x7e) {
                            // 2-byte ESC final (e.g., ESC =, ESC >, ESC 7, ESC 8, ESC c, ESC \\)
                            state = STATE_GROUND;
                        }
                        else if (code === 0x1b) {
                            state = STATE_ESC;
                        }
                        else if (code === 0x18 || code === 0x1a) {
                            // CAN / SUB cancel the escape sequence.
                            state = STATE_GROUND;
                        }
                        else if (code < 0x20 || code === 0x7f) {
                            // C0/DEL after ESC is executed/ignored in place (canonical VT500): still in ESC.
                            executeInSequence(code);
                        }
                        else {
                            // Malformed byte after ESC (C1 or non-ASCII): drop the dangling ESC and process this char in GROUND.
                            state = STATE_GROUND;
                            emitGround(code, i);
                        }
                        break;
                    }
                    case STATE_ESC_INTERMEDIATE: {
                        if (code >= 0x20 && code <= 0x2f) {
                            // Additional intermediate bytes
                            state = STATE_ESC_INTERMEDIATE;
                        }
                        else if (code >= 0x30 && code <= 0x7e) {
                            // Final byte completes ESC + intermediate(s) + final
                            state = STATE_GROUND;
                        }
                        else if (code === 0x1b) {
                            state = STATE_ESC;
                        }
                        else if (code === 0x18 || code === 0x1a) {
                            state = STATE_GROUND;
                        }
                        else if (code < 0x20 || code === 0x7f) {
                            // C0/DEL inside the intermediate run is executed/ignored in place.
                            executeInSequence(code);
                        }
                        else {
                            // Malformed byte ends intermediate sequence; process char in GROUND.
                            state = STATE_GROUND;
                            emitGround(code, i);
                        }
                        break;
                    }
                    case STATE_CSI_PARAM: {
                        if (code >= 0x30 && code <= 0x3f) {
                            // Parameter bytes 0-9:;<=>?
                            state = STATE_CSI_PARAM;
                        }
                        else if (code >= 0x20 && code <= 0x2f) {
                            // Intermediate bytes
                            state = STATE_CSI_INTERMEDIATE;
                        }
                        else if (code >= 0x40 && code <= 0x7e) {
                            // Final byte completes CSI
                            state = STATE_GROUND;
                        }
                        else if (code === 0x1b) {
                            state = STATE_ESC;
                        }
                        else if (code === 0x18 || code === 0x1a) {
                            // CAN / SUB cancel sequence
                            state = STATE_GROUND;
                        }
                        else if (code < 0x20 || code === 0x7f) {
                            // Embedded C0/DEL inside CSI: executed (\t, \n) or ignored, CSI state kept.
                            executeInSequence(code);
                        }
                        else {
                            state = STATE_GROUND;
                            emitGround(code, i);
                        }
                        break;
                    }
                    case STATE_CSI_INTERMEDIATE: {
                        if (code >= 0x20 && code <= 0x2f) {
                            state = STATE_CSI_INTERMEDIATE;
                        }
                        else if (code >= 0x40 && code <= 0x7e) {
                            state = STATE_GROUND;
                        }
                        else if (code >= 0x30 && code <= 0x3f) {
                            // Parameter byte after intermediate byte: malformed CSI, ignore until final byte
                            state = STATE_CSI_IGNORE;
                        }
                        else if (code === 0x1b) {
                            state = STATE_ESC;
                        }
                        else if (code === 0x18 || code === 0x1a) {
                            state = STATE_GROUND;
                        }
                        else if (code < 0x20 || code === 0x7f) {
                            // Embedded C0/DEL: executed (\t, \n) or ignored, CSI state kept.
                            executeInSequence(code);
                        }
                        else {
                            state = STATE_GROUND;
                            emitGround(code, i);
                        }
                        break;
                    }
                    case STATE_CSI_IGNORE: {
                        if (code >= 0x40 && code <= 0x7e) {
                            state = STATE_GROUND;
                        }
                        else if (code === 0x1b) {
                            state = STATE_ESC;
                        }
                        else if (code === 0x18 || code === 0x1a) {
                            state = STATE_GROUND;
                        }
                        else if (code <= 0x3f || code === 0x7f) {
                            // Discard until final byte; \t / \n embedded in the ignored CSI are still executed.
                            executeInSequence(code);
                        }
                        else {
                            state = STATE_GROUND;
                            emitGround(code, i);
                        }
                        break;
                    }
                    case STATE_OSC: {
                        if (code === 0x07 || code === 0x9c || code === 0x18 || code === 0x1a) {
                            // Terminated by BEL / C1 ST or aborted by CAN / SUB (canonical VT500)
                            state = STATE_GROUND;
                        }
                        else if (code === 0x1b) {
                            // Canonical VT500: ESC exits OSC into STATE_ESC (following \` is consumed as ST;
                            // any other sequence such as \`ESC [\` begins cleanly without blanking subsequent output).
                            state = STATE_ESC;
                        }
                        else {
                            const c1 = c1IntroducerState(code);
                            if (c1 !== undefined) {
                                state = c1;
                            }
                            else if (code >= 0x80 && code <= 0x9f) {
                                // Any other C1 control (not a string introducer or ST) is executed "anywhere" in
                                // canonical VT500: it aborts the string back to GROUND, stripped.
                                state = STATE_GROUND;
                            }
                        }
                        // All other bytes discarded in O(1) memory regardless of payload length.
                        break;
                    }
                    case STATE_STRING: {
                        if (code === 0x9c || code === 0x18 || code === 0x1a) {
                            // Terminated by C1 ST or aborted by CAN / SUB (canonical VT500)
                            state = STATE_GROUND;
                        }
                        else if (code === 0x1b) {
                            // Canonical VT500: ESC exits DCS/SOS/PM/APC into STATE_ESC (following \` is consumed as ST;
                            // any other sequence begins cleanly so a stray binary introducer cannot blank output).
                            state = STATE_ESC;
                        }
                        else {
                            const c1 = c1IntroducerState(code);
                            if (c1 !== undefined) {
                                state = c1;
                            }
                            else if (code >= 0x80 && code <= 0x9f) {
                                // Any other C1 control (not a string introducer or ST) is executed "anywhere" in
                                // canonical VT500: it aborts the string back to GROUND, stripped.
                                state = STATE_GROUND;
                            }
                        }
                        // All other bytes discarded in O(1) memory regardless of payload length.
                        break;
                    }
                }
                i += code > 0xffff ? 2 : 1;
            }
            if (runStart !== -1) {
                if (out.length === 0 && runStart === 0) {
                    return input;
                }
                out += input.slice(runStart);
            }
            return out;
        },
        flush() {
            // Any unclosed escape/CSI/OSC/DCS/SOS/PM/APC sequence at EOF is dropped cleanly; reset to GROUND.
            const tail = state === STATE_GROUND ? pendingHighSurrogate : "";
            pendingHighSurrogate = "";
            state = STATE_GROUND;
            return tail;
        },
    };
}
/**
 * Strip terminal escapes, disallowed controls, bidi and zero-width markers, Unicode
 * tags, and variation selectors. Preserves \n and \t; drops \r and every other
 * control character.
 */
export function sanitizeText(input) {
    if (input.length === 0)
        return "";
    const sanitizer = createTerminalSanitizer();
    const out = sanitizer.push(input);
    const tail = sanitizer.flush();
    return tail.length === 0 ? out : out + tail;
}
/**
 * Strip untrusted ANSI/CSI/OSC/DCS/SOS/PM/APC/C1 escapes, bidi override/isolate
 * controls, ZWSP/BOM, and non-printable C0/C1 control characters from terminal output.
 */
export function sanitizeTerminalOutput(input) {
    return sanitizeText(input);
}
