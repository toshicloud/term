//! Zero-dependency VT500/ECMA-48 escape sequence and invisible-Unicode text sanitizer.
//!
//! Removes ANSI/VT500 escape sequences (7-bit `ESC`-introduced sequences including nF
//! intermediate sequences such as `ESC ( B`, CSI, OSC, DCS, SOS, PM and APC, and 8-bit
//! C1 sequences, payloads included), disallowed C0/DEL/C1 control characters, and
//! invisible Unicode format characters using an O(N), O(1)-state 8-state parser.

#![forbid(unsafe_code)]

use std::borrow::Cow;

/// Whether `c` is an invisible format character or variation selector that can hide or
/// reorder text:
///
/// - soft hyphen (`U+00AD`)
/// - Arabic letter mark (`U+061C`)
/// - zero-width and directional marks (`U+200B..=U+200F`)
/// - line/paragraph separators and bidi embeddings/overrides (`U+2028..=U+202E`)
/// - word joiners and bidi isolates (`U+2060..=U+206F`)
/// - variation selectors (`U+FE00..=U+FE0F`, `U+E0100..=U+E01EF`)
/// - byte-order mark (`U+FEFF`)
/// - Unicode Tags block (`U+E0000..=U+E007F`)
#[inline]
#[must_use]
pub fn is_invisible_format_char(c: char) -> bool {
    matches!(
        c,
        '\u{00AD}'
            | '\u{061C}'
            | '\u{200B}'..='\u{200F}'
            | '\u{2028}'..='\u{202E}'
            | '\u{2060}'..='\u{206F}'
            | '\u{FE00}'..='\u{FE0F}'
            | '\u{FEFF}'
            | '\u{E0000}'..='\u{E007F}'
            | '\u{E0100}'..='\u{E01EF}'
    )
}

/// Whether `c` is any control character (C0, DEL, or C1, including `\n`, `\r`, and `\t`)
/// or an [invisible format character](is_invisible_format_char).
#[inline]
#[must_use]
pub fn is_disallowed_control_or_invisible(c: char) -> bool {
    c.is_control() || is_invisible_format_char(c)
}

/// How line breaks and tabs remaining after escape stripping are handled.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Breaks {
    /// `\n`, `\r`, and `\t` are dropped along with every other control character.
    Drop,
    /// `\n`, `\r`, and `\t` are each replaced with a single ASCII space.
    Space,
    /// `\n` and `\t` are kept; `\r` is dropped.
    KeepNewlineTab,
    /// `\t` is kept; `\n`, `\r`, and every other control character are dropped.
    KeepTab,
}

impl Breaks {
    /// Maps `c` to its output character, or `None` when it should be removed.
    #[inline]
    #[must_use]
    pub fn map(self, c: char) -> Option<char> {
        match (self, c) {
            (Self::Space, '\n' | '\r' | '\t') => Some(' '),
            (Self::KeepNewlineTab, '\n' | '\t') => Some(c),
            (Self::KeepTab, '\t') => Some('\t'),
            _ if is_disallowed_control_or_invisible(c) => None,
            _ => Some(c),
        }
    }
}

/// Sanitized text along with how many characters were removed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Sanitized {
    /// Text safe to display or pass to a model, with `\r\n` normalized to `\n`.
    pub text: String,
    /// Number of stripped characters (excluding `\r\n` -> `\n` normalization).
    pub stripped: usize,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum VtState {
    Ground,
    Esc,
    EscIntermediate,
    CsiParam,
    CsiIntermediate,
    CsiIgnore,
    Osc,
    String,
}

#[inline]
fn c1_introducer_state(code: u32) -> Option<VtState> {
    match code {
        0x9B => Some(VtState::CsiParam),
        0x9D => Some(VtState::Osc),
        0x90 | 0x98 | 0x9E | 0x9F => Some(VtState::String),
        _ => None,
    }
}

/// Returns the VT500/ECMA-48 sanitized form of `input`, counting every stripped character.
///
/// When `normalize_crlf` is `true`, `\r\n` sequences in `Ground` state are normalized to
/// `\n` without incrementing the stripped count.
fn run_vt_sanitizer(input: &str, breaks: Breaks, normalize_crlf: bool) -> Sanitized {
    let mut out = String::with_capacity(input.len());
    let mut stripped = 0_usize;
    let mut state = VtState::Ground;
    let mut chars = input.chars().peekable();

    let emit_ground = |c: char,
                       chars: &mut std::iter::Peekable<std::str::Chars<'_>>,
                       out: &mut String,
                       stripped: &mut usize,
                       state: &mut VtState| {
        if normalize_crlf && c == '\r' && chars.peek() == Some(&'\n') {
            chars.next();
            if let Some(mapped) = breaks.map('\n') {
                out.push(mapped);
            }
            return;
        }
        let code = u32::from(c);
        if code == 0x1B {
            *state = VtState::Esc;
            *stripped = stripped.saturating_add(1);
            return;
        }
        if let Some(c1) = c1_introducer_state(code) {
            *state = c1;
            *stripped = stripped.saturating_add(1);
            return;
        }
        if let Some(mapped) = breaks.map(c) {
            out.push(mapped);
        } else {
            *stripped = stripped.saturating_add(1);
        }
    };

    let execute_in_sequence = |c: char, out: &mut String, stripped: &mut usize| {
        if c == '\t' || c == '\n' {
            if let Some(mapped) = breaks.map(c) {
                out.push(mapped);
            } else {
                *stripped = stripped.saturating_add(1);
            }
        } else {
            *stripped = stripped.saturating_add(1);
        }
    };

    while let Some(c) = chars.next() {
        let code = u32::from(c);
        match state {
            VtState::Ground => emit_ground(c, &mut chars, &mut out, &mut stripped, &mut state),
            VtState::Esc => match code {
                0x5B => {
                    state = VtState::CsiParam;
                    stripped = stripped.saturating_add(1);
                }
                0x5D => {
                    state = VtState::Osc;
                    stripped = stripped.saturating_add(1);
                }
                0x50 | 0x58 | 0x5E | 0x5F => {
                    state = VtState::String;
                    stripped = stripped.saturating_add(1);
                }
                0x20..=0x2F => {
                    state = VtState::EscIntermediate;
                    stripped = stripped.saturating_add(1);
                }
                0x30..=0x7E => {
                    state = VtState::Ground;
                    stripped = stripped.saturating_add(1);
                }
                0x1B => {
                    state = VtState::Esc;
                    stripped = stripped.saturating_add(1);
                }
                0x18 | 0x1A => {
                    state = VtState::Ground;
                    stripped = stripped.saturating_add(1);
                }
                0x00..=0x1F | 0x7F => execute_in_sequence(c, &mut out, &mut stripped),
                _ => {
                    state = VtState::Ground;
                    emit_ground(c, &mut chars, &mut out, &mut stripped, &mut state);
                }
            },
            VtState::EscIntermediate => match code {
                0x20..=0x2F => stripped = stripped.saturating_add(1),
                0x30..=0x7E => {
                    state = VtState::Ground;
                    stripped = stripped.saturating_add(1);
                }
                0x1B => {
                    state = VtState::Esc;
                    stripped = stripped.saturating_add(1);
                }
                0x18 | 0x1A => {
                    state = VtState::Ground;
                    stripped = stripped.saturating_add(1);
                }
                0x00..=0x1F | 0x7F => execute_in_sequence(c, &mut out, &mut stripped),
                _ => {
                    state = VtState::Ground;
                    emit_ground(c, &mut chars, &mut out, &mut stripped, &mut state);
                }
            },
            VtState::CsiParam => match code {
                0x30..=0x3F => stripped = stripped.saturating_add(1),
                0x20..=0x2F => {
                    state = VtState::CsiIntermediate;
                    stripped = stripped.saturating_add(1);
                }
                0x40..=0x7E => {
                    state = VtState::Ground;
                    stripped = stripped.saturating_add(1);
                }
                0x1B => {
                    state = VtState::Esc;
                    stripped = stripped.saturating_add(1);
                }
                0x18 | 0x1A => {
                    state = VtState::Ground;
                    stripped = stripped.saturating_add(1);
                }
                0x00..=0x1F | 0x7F => execute_in_sequence(c, &mut out, &mut stripped),
                _ => {
                    state = VtState::Ground;
                    emit_ground(c, &mut chars, &mut out, &mut stripped, &mut state);
                }
            },
            VtState::CsiIntermediate => match code {
                0x20..=0x2F => stripped = stripped.saturating_add(1),
                0x40..=0x7E => {
                    state = VtState::Ground;
                    stripped = stripped.saturating_add(1);
                }
                0x30..=0x3F => {
                    state = VtState::CsiIgnore;
                    stripped = stripped.saturating_add(1);
                }
                0x1B => {
                    state = VtState::Esc;
                    stripped = stripped.saturating_add(1);
                }
                0x18 | 0x1A => {
                    state = VtState::Ground;
                    stripped = stripped.saturating_add(1);
                }
                0x00..=0x1F | 0x7F => execute_in_sequence(c, &mut out, &mut stripped),
                _ => {
                    state = VtState::Ground;
                    emit_ground(c, &mut chars, &mut out, &mut stripped, &mut state);
                }
            },
            VtState::CsiIgnore => match code {
                0x40..=0x7E => {
                    state = VtState::Ground;
                    stripped = stripped.saturating_add(1);
                }
                0x1B => {
                    state = VtState::Esc;
                    stripped = stripped.saturating_add(1);
                }
                0x18 | 0x1A => {
                    state = VtState::Ground;
                    stripped = stripped.saturating_add(1);
                }
                0x00..=0x3F | 0x7F => execute_in_sequence(c, &mut out, &mut stripped),
                _ => {
                    state = VtState::Ground;
                    emit_ground(c, &mut chars, &mut out, &mut stripped, &mut state);
                }
            },
            VtState::Osc => match code {
                0x07 | 0x9C | 0x18 | 0x1A => {
                    state = VtState::Ground;
                    stripped = stripped.saturating_add(1);
                }
                0x1B => {
                    state = VtState::Esc;
                    stripped = stripped.saturating_add(1);
                }
                _ => {
                    stripped = stripped.saturating_add(1);
                    if let Some(c1) = c1_introducer_state(code) {
                        state = c1;
                    } else if (0x80..=0x9F).contains(&code) {
                        state = VtState::Ground;
                    }
                }
            },
            VtState::String => match code {
                // Canonical VT500: DCS/SOS/PM/APC terminate only on ST (or abort on CAN/SUB), not BEL.
                0x9C | 0x18 | 0x1A => {
                    state = VtState::Ground;
                    stripped = stripped.saturating_add(1);
                }
                0x1B => {
                    state = VtState::Esc;
                    stripped = stripped.saturating_add(1);
                }
                _ => {
                    stripped = stripped.saturating_add(1);
                    if let Some(c1) = c1_introducer_state(code) {
                        state = c1;
                    } else if (0x80..=0x9F).contains(&code) {
                        state = VtState::Ground;
                    }
                }
            },
        }
    }

    Sanitized {
        text: out,
        stripped,
    }
}

/// Strips ANSI/VT500 escape sequences (payloads included) and disallowed control or
/// invisible Unicode characters from `input`, mapping `\n`, `\r`, and `\t` according to
/// `breaks`.
///
/// Borrows `input` directly (zero allocation) when nothing changes.
#[must_use]
pub fn sanitize_with(input: &str, breaks: Breaks) -> Cow<'_, str> {
    if input.chars().all(|c| breaks.map(c) == Some(c)) {
        return Cow::Borrowed(input);
    }
    Cow::Owned(run_vt_sanitizer(input, breaks, false).text)
}

/// Strips escape sequences, invisible format characters, and all control characters
/// (including `\n`, `\r`, and `\t`). Borrows when `input` is already clean.
#[must_use]
pub fn sanitize_terminal_text(input: &str) -> Cow<'_, str> {
    sanitize_with(input, Breaks::Drop)
}

/// Like [`sanitize_terminal_text`] for single-row display: `\n`, `\r`, and `\t` each
/// become a single ASCII space. Borrows when `input` is already clean.
#[must_use]
pub fn sanitize_single_line_text(input: &str) -> Cow<'_, str> {
    sanitize_with(input, Breaks::Space)
}

/// Like [`sanitize_terminal_text`] for multi-line display: `\n` and `\t` are kept and
/// `\r` is dropped. Borrows when `input` is already clean.
#[must_use]
pub fn sanitize_multiline_text(input: &str) -> Cow<'_, str> {
    sanitize_with(input, Breaks::KeepNewlineTab)
}

/// Returns an owned string with escape sequences, disallowed controls other than `\n`
/// and `\t`, and [invisible format characters](is_invisible_format_char) removed.
#[must_use]
pub fn sanitize_text(input: &str) -> String {
    sanitize_multiline_text(input).into_owned()
}

/// Returns an owned single-line string with escape sequences, disallowed controls,
/// `\n`, `\r`, `\t`, and [invisible format characters](is_invisible_format_char) removed.
#[must_use]
pub fn sanitize_single_line(input: &str) -> String {
    sanitize_terminal_text(input).into_owned()
}

/// Returns [`sanitize_text`] as one line of at most `max_chars` Unicode scalar values:
/// each whitespace run becomes a single space, leading and trailing whitespace is trimmed,
/// and a longer line is truncated to `max_chars - 1` characters (dropping trailing spaces)
/// followed by `…`. A non-empty line with `max_chars` of 0 or 1 becomes `…` alone.
#[must_use]
pub fn sanitize_collapsed_line(input: &str, max_chars: usize) -> String {
    let mut chars: Vec<char> = Vec::new();
    for c in sanitize_text(input).chars() {
        if c.is_whitespace() {
            if chars.last().is_some_and(|last| *last != ' ') {
                chars.push(' ');
            }
        } else {
            chars.push(c);
        }
    }
    while chars.last() == Some(&' ') {
        chars.pop();
    }
    if chars.len() > max_chars {
        chars.truncate(max_chars.saturating_sub(1));
        while chars.last() == Some(&' ') {
            chars.pop();
        }
        chars.push('…');
    }
    chars.into_iter().collect()
}

/// Strips VT500/ECMA-48 escape sequences, invisible formatters (Unicode Tag block, bidi
/// overrides/isolates, zero-width formatters, variation selectors), and disallowed C0/C1
/// control characters from `input`, normalizing `\r\n` to `\n` and counting stripped
/// characters.
#[must_use]
pub fn sanitize_untrusted_text(input: &str) -> Sanitized {
    run_vt_sanitizer(input, Breaks::KeepNewlineTab, true)
}

/// Sanitizes an untrusted header or metadata value into a clean single-line string by
/// running [`sanitize_untrusted_text`], collapsing whitespace runs into a single ASCII
/// space, and trimming leading and trailing whitespace.
#[must_use]
pub fn sanitize_header_value(input: &str) -> String {
    let sanitized = sanitize_untrusted_text(input);
    let mut out = String::with_capacity(sanitized.text.len());
    let mut pending_space = false;
    for c in sanitized.text.chars() {
        if matches!(c, '\n' | '\r' | '\t' | ' ') {
            if !out.is_empty() {
                pending_space = true;
            }
        } else {
            if pending_space {
                out.push(' ');
                pending_space = false;
            }
            out.push(c);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL_COW: [fn(&str) -> Cow<'_, str>; 3] = [
        sanitize_terminal_text,
        sanitize_single_line_text,
        sanitize_multiline_text,
    ];

    #[test]
    fn strips_csi_sequences_whole() {
        assert_eq!(sanitize_text("\x1b[31mred\x1b[0m"), "red");
        assert_eq!(sanitize_text("a\x1b[1;32;40mb\x1b[2Jc\x1b[?25ld"), "abcd");
        assert_ne!(sanitize_text("\x1b[31mred"), "[31mred");
        for f in ALL_COW {
            assert_eq!(f("\u{009B}31mred\u{009B}0m"), "red");
            assert_eq!(f("a\x1b[1;32;40mb\x1b[201~c"), "abc");
        }
    }

    #[test]
    fn strips_osc_dcs_sos_pm_apc_sequences() {
        assert_eq!(
            sanitize_text("\x1b]8;;https://evil.example\x07click\x1b]8;;\x07"),
            "click"
        );
        assert_eq!(
            sanitize_text("\x1b]8;;https://evil.example\x1b\\click\x1b]8;;\x1b\\"),
            "click"
        );
        assert_eq!(sanitize_text("x\x1b]52;c;ZXZpbA==\x07y"), "xy");
        assert_eq!(sanitize_text("a\x1bPq#0;2;0;0;0\x1b\\b"), "ab");
        assert_eq!(
            sanitize_text("a\x1bXsos\x1b\\b\x1b^pm\x1b\\c\x1b_apc\x1b\\d"),
            "abcd"
        );
        // Canonical VT500: BEL does not terminate DCS/SOS/PM/APC (only ST/CAN/SUB do),
        // while OSC still accepts BEL.
        for f in ALL_COW {
            assert_eq!(f("a\x1b^pm\x07c\x1b\\d"), "ad");
            assert_eq!(f("a\x1bPdcs\x07c\x1b\\d"), "ad");
            assert_eq!(f("a\x1bXsos\x07c\x1b\\d"), "ad");
            assert_eq!(f("a\x1b_apc\x07c\x1b\\d"), "ad");
            assert_eq!(f("a\x1b]0;title\x07b"), "ab");
            assert_eq!(f("a\x1b7b\x1bc"), "ab");
            assert_eq!(f("tail\x1b"), "tail");
        }
    }

    #[test]
    fn strips_eight_bit_c1_sequences() {
        for f in ALL_COW {
            assert_eq!(f("\u{009B}31mred\u{009B}0m"), "red");
            assert_eq!(f("a\u{009D}8;;https://x\u{009C}b"), "ab");
            assert_eq!(
                f("a\u{0090}dcs\u{009C}b\u{009E}pm\u{009C}c\u{009F}apc\x1b\\d\u{0098}sos\u{009C}e"),
                "abcde"
            );
            assert_eq!(f("a\u{0085}b\u{0080}c"), "abc");
        }
    }

    #[test]
    fn strips_invisible_format_characters() {
        assert_eq!(sanitize_text("abc\u{202E}fed"), "abcfed");
        assert_eq!(sanitize_text("soft\u{00AD}hyphen"), "softhyphen");
        assert_eq!(
            sanitize_text("zero\u{200B}width\u{FEFF}\u{2066}iso\u{2069}"),
            "zerowidthiso"
        );
        assert_eq!(
            sanitize_text("a\u{061C}b\u{2028}c\u{2029}d\u{2060}e"),
            "abcde"
        );
        for c in [
            '\u{00AD}', '\u{061C}', '\u{200B}', '\u{200F}', '\u{2028}', '\u{202E}', '\u{2060}',
            '\u{206F}', '\u{FEFF}',
        ] {
            assert!(is_invisible_format_char(c), "{c:?}");
            assert!(is_disallowed_control_or_invisible(c), "{c:?}");
        }
        for c in ['a', ' ', 'é', '\u{2030}', '\u{2070}', '\u{FEFE}'] {
            assert!(!is_invisible_format_char(c), "{c:?}");
            assert!(!is_disallowed_control_or_invisible(c), "{c:?}");
        }
        for c in ['\n', '\t', '\r', '\x00', '\x7f', '\u{009B}'] {
            assert!(is_disallowed_control_or_invisible(c), "{c:?}");
        }
    }

    #[test]
    fn strips_soft_hyphen_and_unicode_tag_characters() {
        assert_eq!(
            sanitize_text("a\u{00AD}b\u{E0000}c\u{E0041}d\u{E007F}e"),
            "abcde"
        );
        for c in ['\u{00AD}', '\u{E0000}', '\u{E0041}', '\u{E007F}'] {
            assert!(is_invisible_format_char(c), "{c:?}");
        }
        for c in ['\u{DFFFF}', '\u{E0080}'] {
            assert!(!is_invisible_format_char(c), "{c:?}");
        }
    }

    #[test]
    fn strips_unicode_variation_selectors_in_both_blocks() {
        for f in ALL_COW {
            assert_eq!(
                f("a\u{FE00}b\u{FE0E}c\u{FE0F}d\u{E0100}e\u{E01EF}f"),
                "abcdef"
            );
        }
        for c in ['\u{FE00}', '\u{FE0E}', '\u{FE0F}', '\u{E0100}', '\u{E01EF}'] {
            assert!(is_invisible_format_char(c), "{c:?}");
            assert!(is_disallowed_control_or_invisible(c), "{c:?}");
        }
        assert!(!is_invisible_format_char('\u{FDFF}'));
        assert!(!is_invisible_format_char('\u{FE10}'));
        assert!(!is_invisible_format_char('\u{E00FF}'));
        assert!(!is_invisible_format_char('\u{E01F0}'));
    }

    #[test]
    fn keeps_newline_and_tab_but_drops_other_controls() {
        assert_eq!(
            sanitize_text("a\nb\tc\rd\x00e\x07f\x7fg\x08h"),
            "a\nb\tcdefgh"
        );
        assert_eq!(
            sanitize_text("plain text, ünïcödé ✓"),
            "plain text, ünïcödé ✓"
        );
    }

    #[test]
    fn line_breaks_and_zero_copy_fast_path() {
        let text = "a\nb\tc\r\nd\x07e";
        assert_eq!(sanitize_terminal_text(text), "abcde");
        assert_eq!(sanitize_single_line_text(text), "a b c  de");
        assert_eq!(sanitize_multiline_text(text), "a\nb\tc\nde");
        assert_eq!(sanitize_with(text, Breaks::KeepTab), "ab\tcde");

        for f in ALL_COW {
            assert!(matches!(f("plain ✓"), Cow::Borrowed("plain ✓")));
        }
        assert!(matches!(sanitize_multiline_text("a\n\tb"), Cow::Borrowed(_)));
        assert!(matches!(sanitize_with("a\tb", Breaks::KeepTab), Cow::Borrowed(_)));
    }

    #[test]
    fn single_line_drops_newline_tab_and_carriage_return() {
        assert_eq!(sanitize_single_line("a\nb\tc\r\nd"), "abcd");
        assert_eq!(sanitize_single_line("\x1b[1mtitle\x1b[0m\u{202E}"), "title");
        assert_eq!(sanitize_single_line("two words"), "two words");
    }

    #[test]
    fn collapsed_line_turns_whitespace_runs_into_one_space() {
        assert_eq!(sanitize_collapsed_line("  a \n\n b\t\tc  ", 80), "a b c");
        assert_eq!(
            sanitize_collapsed_line("\x1b[31m red \x1b[0m\u{200B} text", 80),
            "red text"
        );
        assert_eq!(sanitize_collapsed_line("a\u{00A0}\u{3000}b", 80), "a b");
        assert_eq!(sanitize_collapsed_line(" \n\t ", 80), "");
    }

    #[test]
    fn collapsed_line_truncates_with_ellipsis() {
        assert_eq!(sanitize_collapsed_line("abcdef", 6), "abcdef");
        assert_eq!(sanitize_collapsed_line("abcdefg", 6), "abcde…");
        assert_eq!(sanitize_collapsed_line("éééé", 3), "éé…");
        assert_eq!(sanitize_collapsed_line("abcd efgh", 6), "abcd…");
        assert_eq!(sanitize_collapsed_line("abc", 0), "…");
        assert_eq!(sanitize_collapsed_line("abc", 1), "…");
        assert_eq!(sanitize_collapsed_line("a", 1), "a");
        assert_eq!(sanitize_collapsed_line("", 0), "");
        assert_eq!(sanitize_collapsed_line("ab", 2), "ab");
        assert_eq!(sanitize_collapsed_line("abc", 2), "a…");
    }

    #[test]
    fn vt500_intermediate_can_sub_and_malformed_csi() {
        for f in ALL_COW {
            assert_eq!(f("a\x1b(Bb\x1b)0c\x1b#8d"), "abcd");
            assert_eq!(f("a\x1b( \x1b(Bhi"), "ahi");
            assert_eq!(f("a\x1b[31\x18visible"), "avisible");
            assert_eq!(f("a\x1b[31\x1avisible"), "avisible");
            assert_eq!(f("a\x1b]0;title\x18visible"), "avisible");
            assert_eq!(f("a\x1bPdcs\x1avisible"), "avisible");
            assert_eq!(f("a\x1b(\x18visible"), "avisible");
            assert_eq!(f("a\x1b[1 2mb"), "ab");
            assert_eq!(f("a\x1b]0;unclosed\x1b[31mb"), "ab");
        }
        assert_eq!(sanitize_terminal_text("a\x1b[31\n\tmb"), "ab");
        assert_eq!(sanitize_single_line_text("a\x1b[31\n\tmb"), "a  b");
        assert_eq!(sanitize_multiline_text("a\x1b[31\n\tmb"), "a\n\tb");
    }

    #[test]
    fn untrusted_text_strips_escapes_variations_tags_and_counts() {
        let s = sanitize_untrusted_text("a\u{FE0F}b");
        assert_eq!(s.text, "ab");
        assert_eq!(s.stripped, 1);

        let s = sanitize_untrusted_text("★\u{FE0F}");
        assert_eq!(s.text, "★");
        assert_eq!(s.stripped, 1);

        let s = sanitize_untrusted_text("x\u{FE00}y");
        assert_eq!(s.text, "xy");
        assert_eq!(s.stripped, 1);

        let s = sanitize_untrusted_text("x\u{E0100}y\u{E01EF}z");
        assert_eq!(s.text, "xyz");
        assert_eq!(s.stripped, 2);

        let s = sanitize_untrusted_text("keep\ttext\nhere\u{E0041}\u{200B}\u{00AD}");
        assert_eq!(s.text, "keep\ttext\nhere");
        assert_eq!(s.stripped, 3);

        let s = sanitize_untrusted_text("a\r\nb");
        assert_eq!(s.text, "a\nb");
        assert_eq!(s.stripped, 0);

        let s = sanitize_untrusted_text("a\x1b[31mred\x1b[0mb");
        assert_eq!(s.text, "aredb");
        assert!(s.stripped > 0);
    }

    #[test]
    fn header_value_strips_escapes_and_collapses_whitespace() {
        assert_eq!(sanitize_header_value("\u{FE0F}  a \t\r\n  b  "), "a b");
        assert_eq!(sanitize_header_value("x\u{E0100}"), "x");
        assert_eq!(
            sanitize_header_value("a\u{FE0F}\\r\\n\\tb"),
            "a\\r\\n\\tb"
        );
        assert_eq!(
            sanitize_header_value("a\u{FE0F}\r\n\tb \u{E0100}  c"),
            "a b c"
        );
        assert_eq!(
            sanitize_header_value("\x1b]0;spoof\x07  hello \n world  "),
            "hello world"
        );
    }
}