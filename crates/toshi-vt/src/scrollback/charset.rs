//! G0–G3 / GL charset state and DEC special-graphics mapping.
//!
//! Tables follow Ghostty v1.3.1 `src/terminal/charsets.zig`. Only ASCII and
//! DEC special are designated; unknown catalogs are ignored by the caller.

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub(crate) enum Charset {
    #[default]
    Ascii,
    DecSpecial,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub(crate) enum Slot {
    #[default]
    G0 = 0,
    G1 = 1,
    G2 = 2,
    G3 = 3,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct CharsetState {
    slots: [Charset; 4],
    gl: Slot,
    single_shift: Option<Slot>,
}

impl Default for CharsetState {
    fn default() -> Self {
        Self {
            slots: [Charset::Ascii; 4],
            gl: Slot::G0,
            single_shift: None,
        }
    }
}

impl CharsetState {
    pub(crate) fn designate(&mut self, slot: Slot, set: Charset) {
        self.slots[slot as usize] = set;
    }

    pub(crate) fn invoke_gl(&mut self, slot: Slot, single: bool) {
        if single {
            self.single_shift = Some(slot);
        } else {
            self.gl = slot;
        }
    }

    pub(crate) fn is_plain_ascii(&self) -> bool {
        self.single_shift.is_none() && self.slots[self.gl as usize] == Charset::Ascii
    }

    pub(crate) fn map_char(&mut self, c: char) -> char {
        let slot = self.single_shift.take().unwrap_or(self.gl);
        match self.slots[slot as usize] {
            Charset::Ascii => c,
            Charset::DecSpecial => match u8::try_from(c as u32) {
                Ok(b) => dec_special(b),
                Err(_) => ' ',
            },
        }
    }

    pub(crate) fn map_byte(&mut self, b: u8) -> char {
        self.map_char(b as char)
    }
}

/// Ghostty `dec_special` (identity except 0x60..=0x7E).
fn dec_special(b: u8) -> char {
    match b {
        0x60 => '\u{25C6}',
        0x61 => '\u{2592}',
        0x62 => '\u{2409}',
        0x63 => '\u{240C}',
        0x64 => '\u{240D}',
        0x65 => '\u{240A}',
        0x66 => '\u{00B0}',
        0x67 => '\u{00B1}',
        0x68 => '\u{2424}',
        0x69 => '\u{240B}',
        0x6A => '\u{2518}',
        0x6B => '\u{2510}',
        0x6C => '\u{250C}',
        0x6D => '\u{2514}',
        0x6E => '\u{253C}',
        0x6F => '\u{23BA}',
        0x70 => '\u{23BB}',
        0x71 => '\u{2500}',
        0x72 => '\u{23BC}',
        0x73 => '\u{23BD}',
        0x74 => '\u{251C}',
        0x75 => '\u{2524}',
        0x76 => '\u{2534}',
        0x77 => '\u{252C}',
        0x78 => '\u{2502}',
        0x79 => '\u{2264}',
        0x7A => '\u{2265}',
        0x7B => '\u{03C0}',
        0x7C => '\u{2260}',
        0x7D => '\u{00A3}',
        0x7E => '\u{00B7}',
        _ => b as char,
    }
}
