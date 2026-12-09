//! The compact key dialect selected by `KeyEncodeOptions::compact`.

use super::key::{ALL_KEYS, ALTERNATE_KEYS, ASSOCIATED_TEXT, DISAMBIGUATE, EVENT_TYPES};
use crate::{KeyEvent, KeyLocation, PhysicalKey};

const ESC: u8 = 0x1b;
const SHIFT: u32 = 1;
const ALT: u32 = 1 << 1;
const CTRL: u32 = 1 << 2;
const SUPER: u32 = 1 << 3;
const CAPS_LOCK: u32 = 1 << 6;
const NUM_LOCK: u32 = 1 << 7;
/// Modifiers that change what a key means (locks excluded).
const SIGNIFICANT_MODS: u32 = SHIFT | ALT | CTRL | SUPER;
/// Every defined protocol flag.
const ALL_FLAGS: u8 = DISAMBIGUATE | EVENT_TYPES | ALTERNATE_KEYS | ALL_KEYS | ASSOCIATED_TEXT;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Action {
    Press,
    Repeat,
    Release,
}

/// A key event in the dialect's terms: codepoints are `0` when unknown.
#[derive(Clone, Copy, Debug)]
struct Key<'a> {
    key: PhysicalKey,
    /// Unshifted codepoint of a text key (`0` when unknown).
    codepoint: u32,
    shifted: u32,
    base: u32,
    mods: u32,
    action: Action,
    location: KeyLocation,
    text: &'a str,
}

impl<'a> Key<'a> {
    fn new(ev: &'a KeyEvent) -> Self {
        let m = ev.mods;
        let mods = [
            (m.shift, SHIFT),
            (m.alt, ALT),
            (m.ctrl, CTRL),
            (m.super_key, SUPER),
            (m.caps_lock, CAPS_LOCK),
            (m.num_lock, NUM_LOCK),
        ]
        .into_iter()
        .filter(|&(on, _)| on)
        .fold(0, |acc, (_, bit)| acc | bit);
        let action = match (ev.pressed, ev.repeat) {
            (false, _) => Action::Release,
            (true, true) => Action::Repeat,
            (true, false) => Action::Press,
        };
        Self {
            key: ev.key,
            codepoint: match ev.key {
                PhysicalKey::Char(c) => u32::from(c),
                _ => 0,
            },
            shifted: ev.shifted_key.map_or(0, u32::from),
            base: ev.base_key.map_or(0, u32::from),
            mods,
            action,
            location: ev.location,
            text: ev.text.as_deref().unwrap_or(""),
        }
    }

    fn has(&self, modifier: u32) -> bool {
        self.mods & modifier != 0
    }

    /// The xterm modifier parameter (`1 + shift + alt*2 + ctrl*4 + super*8`).
    fn xterm_mods(&self) -> u32 {
        1 + (self.mods & SIGNIFICANT_MODS)
    }

    /// The protocol modifier parameter, including the lock bits.
    fn kitty_mods(&self) -> u32 {
        1 + self.mods
    }
}

/// Encodes `ev` under protocol `flags` (`0` is legacy) into `out`.
pub(super) fn encode(ev: &KeyEvent, flags: u8, app_cursor: bool, out: &mut Vec<u8>) {
    let key = Key::new(ev);
    let flags = flags & ALL_FLAGS;
    if flags == 0 {
        encode_legacy(&key, app_cursor, out);
    } else {
        encode_kitty(&key, flags, app_cursor, out);
    }
}

/// Legacy-compatible functional key: `CSI num ; mods final` where `num`
/// is `1` (omitted when unmodified) for letter finals.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Functional {
    num: u32,
    final_byte: u8,
    /// Unmodified form is `SS3 final` under application cursor keys.
    cursor: bool,
    /// Unmodified form is always `SS3 final` (F1-F4 in legacy mode).
    ss3: bool,
}

const fn func(num: u32, final_byte: u8) -> Functional {
    Functional {
        num,
        final_byte,
        cursor: false,
        ss3: false,
    }
}

const fn cursor(final_byte: u8) -> Functional {
    Functional {
        num: 1,
        final_byte,
        cursor: true,
        ss3: false,
    }
}

const fn ss3(final_byte: u8) -> Functional {
    Functional {
        num: 1,
        final_byte,
        cursor: false,
        ss3: true,
    }
}

/// Functional keys shared by both encodings. `kitty` selects the
/// protocol's F3 (`CSI 13 ~`) and drops the legacy SS3 forms of F1-F4.
fn functional(key: PhysicalKey, kitty: bool) -> Option<Functional> {
    use PhysicalKey as K;
    let f1_f4 = |final_byte| {
        if kitty {
            func(1, final_byte)
        } else {
            ss3(final_byte)
        }
    };
    Some(match key {
        K::ArrowUp => cursor(b'A'),
        K::ArrowDown => cursor(b'B'),
        K::ArrowRight => cursor(b'C'),
        K::ArrowLeft => cursor(b'D'),
        K::Home => cursor(b'H'),
        K::End => cursor(b'F'),
        K::Insert => func(2, b'~'),
        K::Delete => func(3, b'~'),
        K::PageUp => func(5, b'~'),
        K::PageDown => func(6, b'~'),
        K::F(1) => f1_f4(b'P'),
        K::F(2) => f1_f4(b'Q'),
        K::F(3) if kitty => func(13, b'~'),
        K::F(3) => ss3(b'R'),
        K::F(4) => f1_f4(b'S'),
        K::F(n @ 5..=12) => func(u32::from(super::key::function_number(n)?), b'~'),
        _ => return None,
    })
}

/// VT220 numbers for F13-F20, which have no other legacy encoding.
fn legacy_high_f_key(key: PhysicalKey) -> Option<u32> {
    Some(match key {
        PhysicalKey::F(13) => 25,
        PhysicalKey::F(14) => 26,
        PhysicalKey::F(15) => 28,
        PhysicalKey::F(16) => 29,
        PhysicalKey::F(17) => 31,
        PhysicalKey::F(18) => 32,
        PhysicalKey::F(19) => 33,
        PhysicalKey::F(20) => 34,
        _ => return None,
    })
}

fn push_num(out: &mut Vec<u8>, n: u32) {
    out.extend_from_slice(n.to_string().as_bytes());
}

fn push_char(out: &mut Vec<u8>, cp: u32) {
    if let Some(c) = char::from_u32(cp) {
        let mut tmp = [0u8; 4];
        out.extend_from_slice(c.encode_utf8(&mut tmp).as_bytes());
    }
}

/// Legacy encoding of a functional key with xterm modifier parameter `mods`.
fn push_legacy_functional(out: &mut Vec<u8>, f: Functional, mods: u32, app_cursor: bool) {
    if mods > 1 {
        out.extend_from_slice(b"\x1b[");
        push_num(out, f.num);
        out.push(b';');
        push_num(out, mods);
        out.push(f.final_byte);
    } else if f.ss3 || (f.cursor && app_cursor) {
        out.extend_from_slice(&[ESC, b'O', f.final_byte]);
    } else {
        out.extend_from_slice(b"\x1b[");
        if f.final_byte == b'~' {
            push_num(out, f.num);
        }
        out.push(f.final_byte);
    }
}

/// Control byte for Ctrl+`cp` in legacy mode, if any.
fn ctrl_byte(cp: u32) -> Option<u8> {
    let c = char::from_u32(cp)?;
    if !c.is_ascii() {
        return None;
    }
    let b = c.to_ascii_lowercase() as u8;
    Some(match b {
        b'a'..=b'z' => b - b'a' + 1,
        b'@' | b' ' | b'2' => 0x00,
        b'[' | b'3' => 0x1b,
        b'\\' | b'4' => 0x1c,
        b']' | b'5' => 0x1d,
        b'^' | b'6' | b'~' => 0x1e,
        b'_' | b'7' | b'/' => 0x1f,
        b'?' | b'8' => 0x7f,
        _ => return None,
    })
}

/// Legacy encoding of a text-producing key.
fn push_legacy_char(out: &mut Vec<u8>, key: &Key<'_>) {
    let alt = key.has(ALT);
    if key.has(CTRL) {
        let ctrl = ctrl_byte(key.codepoint).or_else(|| ctrl_byte(key.base));
        if let Some(b) = ctrl {
            if alt {
                out.push(ESC);
            }
            out.push(b);
            return;
        }
    }
    let start = out.len();
    if alt {
        out.push(ESC);
    }
    let body = out.len();
    if !key.text.is_empty() {
        out.extend_from_slice(key.text.as_bytes());
    } else if key.has(SHIFT) && key.shifted != 0 {
        push_char(out, key.shifted);
    } else {
        push_char(out, key.codepoint);
    }
    if out.len() == body {
        // Nothing to send: drop a dangling Alt prefix.
        out.truncate(start);
    }
}

/// Legacy encoding of `key` (press or repeat). Releases produce nothing.
fn encode_legacy(key: &Key<'_>, app_cursor: bool, out: &mut Vec<u8>) {
    use PhysicalKey as K;
    if key.action == Action::Release {
        return;
    }
    let alt_prefix = |out: &mut Vec<u8>| {
        if key.has(ALT) {
            out.push(ESC);
        }
    };
    match key.key {
        K::Char(_) | K::Other => push_legacy_char(out, key),
        K::Enter => {
            alt_prefix(out);
            out.push(b'\r');
        }
        K::Tab if key.has(SHIFT) => {
            let mods = key.xterm_mods();
            if mods == 2 {
                out.extend_from_slice(b"\x1b[Z");
            } else {
                out.extend_from_slice(b"\x1b[1;");
                push_num(out, mods);
                out.push(b'Z');
            }
        }
        K::Tab => {
            alt_prefix(out);
            out.push(b'\t');
        }
        K::Backspace => {
            alt_prefix(out);
            out.push(if key.has(CTRL) { 0x08 } else { 0x7f });
        }
        K::Escape => {
            alt_prefix(out);
            out.push(ESC);
        }
        code => {
            if let Some(f) = functional(code, false) {
                push_legacy_functional(out, f, key.xterm_mods(), app_cursor);
            } else if let Some(num) = legacy_high_f_key(code) {
                push_legacy_functional(out, func(num, b'~'), key.xterm_mods(), app_cursor);
            }
            // Modifier, lock and other keys without a legacy form: nothing.
        }
    }
}

/// Protocol key numbers for keys that only have a `CSI u` form.
fn kitty_csi_u_only(key: PhysicalKey) -> Option<u32> {
    Some(match key {
        PhysicalKey::PrintScreen => 57361,
        PhysicalKey::Pause => 57362,
        PhysicalKey::Menu => 57363,
        PhysicalKey::F(n @ 13..=35) => 57376 + u32::from(n - 13),
        _ => return None,
    })
}

/// Protocol key numbers for modifier and lock keys, which are reported
/// only with report-all.
fn kitty_modifier_key(key: PhysicalKey, location: KeyLocation) -> Option<u32> {
    use PhysicalKey as K;
    let right = location == KeyLocation::Right;
    let side = |left: u32, right_code: u32| if right { right_code } else { left };
    Some(match key {
        K::Shift => side(57441, 57447),
        K::Control => side(57442, 57448),
        K::Alt => side(57443, 57449),
        K::Super => side(57444, 57450),
        K::CapsLock => 57358,
        K::ScrollLock => 57359,
        K::NumLock => 57360,
        _ => return None,
    })
}

/// Protocol key numbers for keypad keys (`location == Numpad`).
fn kitty_keypad_key(key: &Key<'_>) -> Option<u32> {
    use PhysicalKey as K;
    if key.location != KeyLocation::Numpad {
        return None;
    }
    Some(match key.key {
        K::Char(_) | K::Other => match char::from_u32(key.codepoint)? {
            d @ '0'..='9' => 57399 + (u32::from(d) - u32::from('0')),
            '.' => 57409,
            '/' => 57410,
            '*' => 57411,
            '-' => 57412,
            '+' => 57413,
            '=' => 57415,
            ',' => 57416,
            _ => return None,
        },
        K::Enter => 57414,
        K::ArrowLeft => 57417,
        K::ArrowRight => 57418,
        K::ArrowUp => 57419,
        K::ArrowDown => 57420,
        K::PageUp => 57421,
        K::PageDown => 57422,
        K::Home => 57423,
        K::End => 57424,
        K::Insert => 57425,
        K::Delete => 57426,
        _ => return None,
    })
}

/// Fields of one protocol escape sequence.
#[derive(Clone, Copy, Debug)]
struct KittySeq<'a> {
    num: u32,
    final_byte: u8,
    shifted: u32,
    base: u32,
    mods: u32,
    event: u8,
    text: &'a str,
}

/// Writes `CSI num[:shifted[:base]][;mods[:event]][;text] final`. For
/// letter finals the `1` key number is omitted when no other field is
/// present.
fn push_kitty(out: &mut Vec<u8>, seq: KittySeq<'_>) {
    let has_text = !seq.text.is_empty();
    let has_mods = seq.mods != 1 || seq.event != 1;
    let has_alternates = seq.shifted != 0 || seq.base != 0;
    out.extend_from_slice(b"\x1b[");
    let letter = seq.final_byte.is_ascii_uppercase();
    if !letter || has_mods || has_text || has_alternates {
        push_num(out, seq.num);
    }
    if has_alternates {
        out.push(b':');
        if seq.shifted != 0 {
            push_num(out, seq.shifted);
        }
        if seq.base != 0 {
            out.push(b':');
            push_num(out, seq.base);
        }
    }
    if has_mods || has_text {
        out.push(b';');
        if has_mods {
            push_num(out, seq.mods);
            if seq.event != 1 {
                out.push(b':');
                push_num(out, u32::from(seq.event));
            }
        }
    }
    if has_text {
        out.push(b';');
        for (i, c) in seq.text.chars().enumerate() {
            if i > 0 {
                out.push(b':');
            }
            push_num(out, u32::from(c));
        }
    }
    out.push(seq.final_byte);
}

/// Whether `text` may be reported as associated text (no control codes).
fn reportable_text(text: &str) -> bool {
    !text.is_empty() && !text.chars().any(char::is_control)
}

/// Protocol encoding of `key` under `flags` (non-zero).
fn encode_kitty(key: &Key<'_>, flags: u8, app_cursor: bool, out: &mut Vec<u8>) {
    use PhysicalKey as K;
    let disambiguate = flags & DISAMBIGUATE != 0;
    let report_events = flags & EVENT_TYPES != 0;
    let report_all = flags & ALL_KEYS != 0;
    let release = key.action == Action::Release;
    let event: u8 = match key.action {
        Action::Press => 1,
        Action::Repeat if report_events => 2,
        Action::Repeat => 1,
        Action::Release if report_events => 3,
        // Releases are only reported with event types.
        Action::Release => return,
    };
    let significant = key.mods & SIGNIFICANT_MODS;
    let seq = |num: u32, final_byte: u8| KittySeq {
        num,
        final_byte,
        shifted: 0,
        base: 0,
        mods: key.kitty_mods(),
        event,
        text: "",
    };

    if let Some(num) = kitty_modifier_key(key.key, key.location) {
        if report_all {
            push_kitty(out, seq(num, b'u'));
        }
        return;
    }
    if let Some(num) = kitty_csi_u_only(key.key) {
        push_kitty(out, seq(num, b'u'));
        return;
    }
    if (disambiguate || report_all)
        && let Some(num) = kitty_keypad_key(key)
    {
        let mut s = seq(num, b'u');
        if flags & ASSOCIATED_TEXT != 0 && report_all && !release && reportable_text(key.text) {
            s.text = key.text;
        }
        push_kitty(out, s);
        return;
    }
    match key.key {
        K::Escape => {
            if disambiguate || report_all || release {
                push_kitty(out, seq(27, b'u'));
            } else {
                encode_legacy(key, app_cursor, out);
            }
        }
        K::Enter | K::Tab | K::Backspace => {
            let num = match key.key {
                K::Enter => 13,
                K::Tab => 9,
                _ => 127,
            };
            if report_all || (disambiguate && significant != 0) {
                push_kitty(out, seq(num, b'u'));
            } else if !release {
                // Unmodified Enter/Tab/Backspace keep their legacy bytes
                // and report no release unless every key is an escape.
                encode_legacy(key, app_cursor, out);
            }
        }
        K::Char(_) | K::Other => encode_kitty_char(key, flags, event, out, app_cursor),
        code => {
            if let Some(f) = functional(code, true) {
                if report_all || significant != 0 || event != 1 {
                    push_kitty(out, seq(f.num, f.final_byte));
                } else {
                    // Unmodified presses keep the legacy form (honouring
                    // application cursor keys), except F3: its legacy
                    // SS3 R collides with a cursor position report, so
                    // the protocol sends CSI 13 ~.
                    let f3_csi = flags & (DISAMBIGUATE | ALL_KEYS) != 0;
                    let legacy_form = if code == K::F(3) && f3_csi {
                        f
                    } else {
                        functional(code, false).unwrap_or(f)
                    };
                    push_legacy_functional(out, legacy_form, 1, app_cursor);
                }
            }
        }
    }
}

/// Protocol encoding of a text-producing key.
fn encode_kitty_char(key: &Key<'_>, flags: u8, event: u8, out: &mut Vec<u8>, app_cursor: bool) {
    let disambiguate = flags & DISAMBIGUATE != 0;
    let report_all = flags & ALL_KEYS != 0;
    let release = key.action == Action::Release;
    let command_mods = key.mods & (ALT | CTRL | SUPER);
    let escape = report_all || release || (disambiguate && command_mods != 0);
    if !escape {
        encode_legacy(key, app_cursor, out);
        return;
    }
    if key.codepoint == 0 {
        if release {
            return;
        }
        if report_all {
            // No key identity (for example multi-codepoint IME text):
            // report the text as key number 0 when associated text is
            // enabled, otherwise send nothing. Raw text bytes are never
            // sent in report-all mode.
            if flags & ASSOCIATED_TEXT != 0 && reportable_text(key.text) {
                push_kitty(
                    out,
                    KittySeq {
                        num: 0,
                        final_byte: b'u',
                        shifted: 0,
                        base: 0,
                        mods: key.kitty_mods(),
                        event,
                        text: key.text,
                    },
                );
            }
            return;
        }
        // No key identity to report: fall back to the text, if any.
        encode_legacy(key, app_cursor, out);
        return;
    }
    let mut seq = KittySeq {
        num: key.codepoint,
        final_byte: b'u',
        shifted: 0,
        base: 0,
        mods: key.kitty_mods(),
        event,
        text: "",
    };
    if flags & ALTERNATE_KEYS != 0 {
        if key.has(SHIFT) && key.shifted != 0 && key.shifted != key.codepoint {
            seq.shifted = key.shifted;
        }
        if key.base != 0 && key.base != key.codepoint {
            seq.base = key.base;
        }
    }
    if flags & ASSOCIATED_TEXT != 0 && !release && reportable_text(key.text) {
        seq.text = key.text;
    }
    push_kitty(out, seq);
}
