//! Keyboard encoding: the legacy xterm/VT forms and the Kitty keyboard protocol.

use crate::{InputModes, KeyEvent, KeyLocation, KeyMods, PhysicalKey};

pub(super) const DISAMBIGUATE: u8 = 1;
pub(super) const EVENT_TYPES: u8 = 2;
pub(super) const ALTERNATE_KEYS: u8 = 4;
pub(super) const ALL_KEYS: u8 = 8;
pub(super) const ASSOCIATED_TEXT: u8 = 16;

/// Encode a key event for the application.
///
/// `modes.kitty_keyboard` selects the Kitty keyboard protocol flags; with none set
/// this is the legacy xterm/VT encoding, where `modes.app_cursor` selects
/// application cursor keys. Kitty form:
/// `CSI key[:shifted[:base]] ; modifiers[:event] ; text u`, with functional keys
/// keeping their CSI letter or tilde forms.
///
/// Returns `None` when the event produces no bytes in these modes (a release
/// without event types, a bare modifier key, a key with no encoding).
pub fn encode_key(ev: &KeyEvent, modes: &InputModes) -> Option<Vec<u8>> {
    let bytes = encode_keyboard(ev, modes.kitty_keyboard, modes.app_cursor);
    (!bytes.is_empty()).then_some(bytes)
}

/// Options for [`encode_key_with_options`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct KeyEncodeOptions {
    /// Use the compact dialect of the stable C ABI (`toshi_vt_encode_key`)
    /// instead of [`encode_key`]'s:
    ///
    /// * an unmodified press of an arrow, editing or function key keeps its
    ///   legacy form (honouring application cursor keys) under the Kitty
    ///   protocol, and letter-final sequences omit the `1;1` defaults
    ///   (`CSI A`, `CSI 1;5A`); F3 is `CSI 13 ~` only with disambiguate or
    ///   report-all, otherwise `SS3 R`;
    /// * F13-F20 have the VT220 legacy forms `CSI 25 ~` .. `CSI 34 ~`, and
    ///   F13-F35, Print Screen, Pause and Menu always use `CSI u` under the
    ///   protocol;
    /// * the legacy modifier parameter counts Super (`+8`), a modified
    ///   Shift+Tab is `CSI 1 ; m Z`, and Ctrl+`~` is `0x1e`;
    /// * a key without identity ([`PhysicalKey::Other`], or `Char('\0')`)
    ///   in report-all mode is reported as key `0` only with its associated
    ///   text, and never sends raw text.
    pub compact: bool,
}

/// Encode a key event for the application with `opts`.
///
/// Without [`KeyEncodeOptions::compact`] this is exactly [`encode_key`].
/// Returns `None` when the event produces no bytes.
pub fn encode_key_with_options(
    ev: &KeyEvent,
    modes: &InputModes,
    opts: KeyEncodeOptions,
) -> Option<Vec<u8>> {
    if !opts.compact {
        return encode_key(ev, modes);
    }
    let mut out = Vec::new();
    super::key_compact::encode(ev, modes.kitty_keyboard, modes.app_cursor, &mut out);
    (!out.is_empty()).then_some(out)
}
fn encode_keyboard(ev: &KeyEvent, flags: u8, app_cursor: bool) -> Vec<u8> {
    let all = flags & ALL_KEYS != 0;
    let disambiguate = all || flags & DISAMBIGUATE != 0;
    let events = flags & EVENT_TYPES != 0;
    if !ev.pressed
        && (!events
            || (!all
                && ev.location != KeyLocation::Numpad
                && matches!(
                    ev.key,
                    PhysicalKey::Enter | PhysicalKey::Tab | PhysicalKey::Backspace
                )))
    {
        return Vec::new();
    }
    let modified = ev.mods.ctrl || ev.mods.alt || ev.mods.super_key;
    let text_key = matches!(ev.key, PhysicalKey::Char(_) | PhysicalKey::Other);
    let legacy_text = !all && (!disambiguate || !modified) && text_key;
    let legacy_control = !all
        && ev.location != KeyLocation::Numpad
        && !modified
        && !ev.mods.shift
        && matches!(
            ev.key,
            PhysicalKey::Enter | PhysicalKey::Tab | PhysicalKey::Backspace
        );
    if legacy_text || legacy_control || flags & (DISAMBIGUATE | EVENT_TYPES | ALL_KEYS) == 0 {
        return if ev.pressed {
            encode_legacy(ev, app_cursor)
        } else {
            Vec::new()
        };
    }
    if matches!(
        ev.key,
        PhysicalKey::Shift | PhysicalKey::Control | PhysicalKey::Alt | PhysicalKey::Super
    ) && !all
    {
        return Vec::new();
    }
    let Some((code, suffix)) = kitty_key(ev) else {
        return Vec::new();
    };
    let mut key = code.to_string();
    if suffix == 'u' && flags & ALTERNATE_KEYS != 0 && text_key {
        let shifted = ev
            .shifted_key
            .filter(|c| ev.mods.shift && *c as u32 != code);
        let base = ev.base_key.filter(|c| *c as u32 != code);
        if shifted.is_some() || base.is_some() {
            key.push(':');
            if let Some(c) = shifted {
                key.push_str(&(c as u32).to_string());
            }
            if let Some(c) = base {
                key.push(':');
                key.push_str(&(c as u32).to_string());
            }
        }
    }
    let mods = u16::from(mod_param(ev.mods))
        + u16::from(ev.mods.super_key) * 8
        + u16::from(ev.mods.caps_lock) * 64
        + u16::from(ev.mods.num_lock) * 128;
    let mut out = format!("\x1b[{key};{mods}");
    if events && (!ev.pressed || ev.repeat) {
        out.push_str(if ev.pressed { ":2" } else { ":3" });
    }
    if all
        && flags & ASSOCIATED_TEXT != 0
        && ev.pressed
        && let Some(text) = ev
            .text
            .as_deref()
            .filter(|s| !s.is_empty() && !s.chars().any(char::is_control))
    {
        out.push(';');
        for (i, c) in text.chars().enumerate() {
            if i > 0 {
                out.push(':');
            }
            out.push_str(&(c as u32).to_string());
        }
    }
    out.push(suffix);
    out.into_bytes()
}

fn kitty_key(ev: &KeyEvent) -> Option<(u32, char)> {
    use PhysicalKey::*;
    if ev.location == KeyLocation::Numpad {
        let code = match ev.key {
            Char(c @ '0'..='9') => 57399 + c as u32 - '0' as u32,
            Char('.') => 57409,
            Char('/') => 57410,
            Char('*') => 57411,
            Char('-') => 57412,
            Char('+') => 57413,
            Enter => 57414,
            Char('=') => 57415,
            Char(',') => 57416,
            ArrowLeft => 57417,
            ArrowRight => 57418,
            ArrowUp => 57419,
            ArrowDown => 57420,
            PageUp => 57421,
            PageDown => 57422,
            Home => 57423,
            End => 57424,
            Insert => 57425,
            Delete => 57426,
            _ => 0,
        };
        if code != 0 {
            return Some((code, 'u'));
        }
    }
    let right = u32::from(ev.location == KeyLocation::Right) * 6;
    Some(match ev.key {
        Char(c) => (c as u32, 'u'),
        Enter => (13, 'u'),
        Tab => (9, 'u'),
        Backspace => (127, 'u'),
        Escape => (27, 'u'),
        ArrowUp => (1, 'A'),
        ArrowDown => (1, 'B'),
        ArrowRight => (1, 'C'),
        ArrowLeft => (1, 'D'),
        Home => (1, 'H'),
        End => (1, 'F'),
        Insert => (2, '~'),
        Delete => (3, '~'),
        PageUp => (5, '~'),
        PageDown => (6, '~'),
        F(1) => (1, 'P'),
        F(2) => (1, 'Q'),
        F(3) => (13, '~'),
        F(4) => (1, 'S'),
        F(n @ 5..=12) => (u32::from(function_number(n)?), '~'),
        F(n @ 13..=35) => (57364 + u32::from(n) - 1, 'u'),
        CapsLock => (57358, 'u'),
        ScrollLock => (57359, 'u'),
        NumLock => (57360, 'u'),
        PrintScreen => (57361, 'u'),
        Pause => (57362, 'u'),
        Menu => (57363, 'u'),
        Shift => (57441 + right, 'u'),
        Control => (57442 + right, 'u'),
        Alt => (57443 + right, 'u'),
        Super => (57444 + right, 'u'),
        Other if ev.text.as_deref().is_some_and(|s| !s.is_empty()) => (0, 'u'),
        _ => return None,
    })
}

/// Legacy xterm/VT encoding of a pressed key.
fn encode_legacy(ev: &KeyEvent, app_cursor: bool) -> Vec<u8> {
    if !ev.pressed {
        return Vec::new();
    }
    match ev.key {
        PhysicalKey::Enter => alt_prefix(vec![b'\r'], ev.mods.alt),
        PhysicalKey::Backspace => {
            alt_prefix(vec![if ev.mods.ctrl { 0x08 } else { 0x7F }], ev.mods.alt)
        }
        PhysicalKey::Tab => {
            if ev.mods.shift {
                alt_prefix(b"\x1b[Z".to_vec(), ev.mods.alt)
            } else {
                alt_prefix(vec![b'\t'], ev.mods.alt)
            }
        }
        PhysicalKey::Escape => alt_prefix(vec![0x1B], ev.mods.alt),
        PhysicalKey::Delete => tilde(3, ev.mods),
        PhysicalKey::Insert => tilde(2, ev.mods),
        PhysicalKey::Home => arrow(b'H', ev.mods, app_cursor),
        PhysicalKey::End => arrow(b'F', ev.mods, app_cursor),
        PhysicalKey::PageUp => tilde(5, ev.mods),
        PhysicalKey::PageDown => tilde(6, ev.mods),
        PhysicalKey::ArrowUp => arrow(b'A', ev.mods, app_cursor),
        PhysicalKey::ArrowDown => arrow(b'B', ev.mods, app_cursor),
        PhysicalKey::ArrowRight => arrow(b'C', ev.mods, app_cursor),
        PhysicalKey::ArrowLeft => arrow(b'D', ev.mods, app_cursor),
        PhysicalKey::F(n @ 1..=4) => arrow(b'P' + n - 1, ev.mods, true),
        PhysicalKey::F(n) => function_number(n)
            .map(|n| tilde(n, ev.mods))
            .unwrap_or_default(),
        PhysicalKey::Char(c) => encode_char(c, ev.mods, ev.text.as_deref()),
        PhysicalKey::Other => ev
            .text
            .as_deref()
            .map(|t| t.as_bytes().to_vec())
            .unwrap_or_default(),
        _ => Vec::new(),
    }
}

fn arrow(letter: u8, mods: KeyMods, app_cursor: bool) -> Vec<u8> {
    let m = mod_param(mods);
    if m == 1 {
        if app_cursor {
            return vec![0x1B, b'O', letter];
        }
        return vec![0x1B, b'[', letter];
    }
    format!("\x1b[1;{m}{}", letter as char).into_bytes()
}

fn mod_param(mods: KeyMods) -> u8 {
    let mut m = 1u8;
    if mods.shift {
        m += 1;
    }
    if mods.alt {
        m += 2;
    }
    if mods.ctrl {
        m += 4;
    }
    m
}

pub(super) fn function_number(n: u8) -> Option<u8> {
    Some(match n {
        5 => 15,
        6 => 17,
        7 => 18,
        8 => 19,
        9 => 20,
        10 => 21,
        11 => 23,
        12 => 24,
        _ => return None,
    })
}

fn tilde(n: u8, mods: KeyMods) -> Vec<u8> {
    let m = mod_param(mods);
    if m == 1 {
        format!("\x1b[{n}~")
    } else {
        format!("\x1b[{n};{m}~")
    }
    .into_bytes()
}

fn alt_prefix(mut bytes: Vec<u8>, alt: bool) -> Vec<u8> {
    if alt {
        bytes.insert(0, 0x1b);
    }
    bytes
}

fn encode_char(c: char, mods: KeyMods, text: Option<&str>) -> Vec<u8> {
    if mods.ctrl {
        let lower = c.to_ascii_lowercase();
        let control = match lower {
            'a'..='z' => Some(lower as u8 - b'a' + 1),
            ' ' | '@' | '2' => Some(0),
            '[' | '3' => Some(27),
            '\\' | '4' => Some(28),
            ']' | '5' => Some(29),
            '^' | '6' => Some(30),
            '_' | '/' | '7' => Some(31),
            '?' | '8' => Some(127),
            _ => None,
        };
        if let Some(c) = control {
            return alt_prefix(vec![c], mods.alt);
        }
    }
    if mods.alt {
        let mut out = vec![0x1B];
        if let Some(t) = text {
            out.extend_from_slice(t.as_bytes());
        } else {
            let mut buf = [0u8; 4];
            out.extend_from_slice(c.encode_utf8(&mut buf).as_bytes());
        }
        return out;
    }
    if let Some(t) = text {
        return t.as_bytes().to_vec();
    }
    let mut buf = [0u8; 4];
    c.encode_utf8(&mut buf).as_bytes().to_vec()
}
