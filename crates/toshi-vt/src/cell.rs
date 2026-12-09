//! Compact, copyable terminal cell. 16 bytes so rows memcpy cheaply.

use std::fmt;

/// Packed sRGB color (`0x00RRGGBB`). High byte `0x01` is ANSI 0–15 and is
/// remapped at render from the active theme. `DEFAULT_FG` / `DEFAULT_BG`
/// are sentinels for the theme default pair.
#[repr(transparent)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub struct Rgb(pub u32);

impl Rgb {
    /// Direct RGB black.
    pub const BLACK: Self = Self(0x000000);
    /// Direct RGB white.
    pub const WHITE: Self = Self(0xFFFFFF);
    /// Sentinel for the theme's default foreground color.
    pub const DEFAULT_FG: Self = Self(0x02000000);
    /// Sentinel for the theme's default background color.
    pub const DEFAULT_BG: Self = Self(0x03000000);
    const ANSI_TAG: u32 = 0x0100_0000;

    /// Packs 8-bit channels into a direct RGB color.
    #[inline]
    pub const fn new(r: u8, g: u8, b: u8) -> Self {
        Self(((r as u32) << 16) | ((g as u32) << 8) | (b as u32))
    }

    /// ANSI 0–15. Renderers resolve this through [`crate::Palette::indexed`].
    #[inline]
    pub const fn from_ansi(idx: u8) -> Self {
        Self(Self::ANSI_TAG | idx as u32)
    }

    /// Returns the ANSI palette index if this is a tagged ANSI color.
    #[inline]
    pub const fn ansi_index(self) -> Option<u8> {
        if self.0 & 0xFF00_0000 == Self::ANSI_TAG {
            Some((self.0 & 0xFF) as u8)
        } else {
            None
        }
    }

    /// Ghostty `graphics_unicode.colorToId`: default/none → 0, palette →
    /// index, direct RGB → `0xRRGGBB`. Used as Kitty image/placement id.
    #[inline]
    pub const fn color_to_id(self) -> u32 {
        if self.0 == Self::DEFAULT_FG.0 || self.0 == Self::DEFAULT_BG.0 {
            0
        } else if self.0 & 0xFF00_0000 == Self::ANSI_TAG {
            self.0 & 0xFF
        } else {
            self.0 & 0x00FF_FFFF
        }
    }

    /// Red channel of the packed value.
    #[inline]
    pub const fn r(self) -> u8 {
        ((self.0 >> 16) & 0xFF) as u8
    }
    /// Green channel of the packed value.
    #[inline]
    pub const fn g(self) -> u8 {
        ((self.0 >> 8) & 0xFF) as u8
    }
    /// Blue channel of the packed value.
    #[inline]
    pub const fn b(self) -> u8 {
        (self.0 & 0xFF) as u8
    }

    /// Returns the color as opaque RGBA bytes.
    #[inline]
    pub const fn to_rgba(self) -> [u8; 4] {
        [self.r(), self.g(), self.b(), 0xFF]
    }

    /// Returns the color as opaque RGBA floats in `0..=1`.
    #[inline]
    pub const fn to_f32_rgba(self) -> [f32; 4] {
        [
            self.r() as f32 / 255.0,
            self.g() as f32 / 255.0,
            self.b() as f32 / 255.0,
            1.0,
        ]
    }
}

bitflags_attr! {}

/// Underline style (Ghostty `sgr.Attribute.Underline`). `UNDERLINE` stays
/// the any-underline flag so existing `contains(UNDERLINE)` callers still work.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
#[non_exhaustive]
pub enum Underline {
    /// No underline.
    #[default]
    None = 0,
    /// Single straight underline.
    Single = 1,
    /// Double underline.
    Double = 2,
    /// Curly (wavy) underline.
    Curly = 3,
    /// Dotted underline.
    Dotted = 4,
    /// Dashed underline.
    Dashed = 5,
}

/// Cell attribute flags packed in 32 bits. Bits 0–13 keep their original
/// meanings; bits 14–16 hold the underline style; bit 17 is overline;
/// bit 18 is DEC protected text (`PROTECTED`).
/// `Cell` stays 16 bytes — this uses the previous 2-byte padding.
#[repr(transparent)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub struct Attr(pub u32);

impl Attr {
    /// Bold text.
    pub const BOLD: u32 = 1 << 0;
    /// Dim (faint) text.
    pub const DIM: u32 = 1 << 1;
    /// Italic text.
    pub const ITALIC: u32 = 1 << 2;
    /// Underlined text; the style is stored separately in the underline bits.
    pub const UNDERLINE: u32 = 1 << 3;
    /// Blinking text.
    pub const BLINK: u32 = 1 << 4;
    /// Foreground and background swapped.
    pub const INVERSE: u32 = 1 << 5;
    /// Concealed text.
    pub const HIDDEN: u32 = 1 << 6;
    /// Struck-through text.
    pub const STRIKE: u32 = 1 << 7;
    /// Lead cell of a double-width character.
    pub const WIDE: u32 = 1 << 8;
    /// Continuation cell of a double-width character.
    pub const WIDE_CONT: u32 = 1 << 9;
    /// Foreground is a truecolor value.
    pub const TRUECOLOR_FG: u32 = 1 << 10;
    /// Background is a truecolor value.
    pub const TRUECOLOR_BG: u32 = 1 << 11;
    /// Cell belongs to agent output.
    pub const AGENT: u32 = 1 << 12;
    /// Cell belongs to an agent command proposal.
    pub const PROPOSAL: u32 = 1 << 13;
    /// DEC protected text (DECSCA). Independent of SGR; selective erase skips it.
    pub const PROTECTED: u32 = 1 << 18;
    /// Overlined text.
    pub const OVERLINE: u32 = 1 << 17;

    const UL_SHIFT: u32 = 14;
    const UL_MASK: u32 = 0b111 << 14;

    /// Attribute set with no bits set.
    #[inline]
    pub const fn empty() -> Self {
        Self(0)
    }
    /// Whether any of the bits in `bit` are set.
    #[inline]
    pub const fn contains(self, bit: u32) -> bool {
        self.0 & bit != 0
    }
    /// Sets `bit`; setting the underline bit without a style selects a single underline.
    #[inline]
    pub fn insert(&mut self, bit: u32) {
        self.0 |= bit;
        if bit & Self::UNDERLINE != 0 && (self.0 & Self::UL_MASK) == 0 {
            self.0 |= (Underline::Single as u32) << Self::UL_SHIFT;
        }
    }
    /// Clears `bit`; clearing the underline bit also clears the underline style.
    #[inline]
    pub fn remove(&mut self, bit: u32) {
        self.0 &= !bit;
        if bit & Self::UNDERLINE != 0 {
            self.0 &= !Self::UL_MASK;
        }
    }

    /// Underline style of this attribute set.
    #[inline]
    pub const fn underline(self) -> Underline {
        if self.0 & Self::UNDERLINE == 0 {
            return Underline::None;
        }
        match (self.0 & Self::UL_MASK) >> Self::UL_SHIFT {
            2 => Underline::Double,
            3 => Underline::Curly,
            4 => Underline::Dotted,
            5 => Underline::Dashed,
            _ => Underline::Single,
        }
    }

    /// Sets the underline style, updating the underline bit to match.
    #[inline]
    pub fn set_underline(&mut self, style: Underline) {
        self.0 &= !Self::UL_MASK;
        match style {
            Underline::None => self.0 &= !Self::UNDERLINE,
            other => {
                self.0 |= Self::UNDERLINE;
                self.0 |= (other as u32) << Self::UL_SHIFT;
            }
        }
    }
}

/// One terminal cell. Layout is 16 bytes and `Copy` so the I/O thread can
/// publish a viewport snapshot with a single memcpy.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Cell {
    /// Unicode scalar value shown in the cell.
    pub ch: u32,
    /// Foreground color.
    pub fg: Rgb,
    /// Background color.
    pub bg: Rgb,
    /// Text attributes.
    pub attrs: Attr,
}

impl Cell {
    /// A space with default colors and no attributes.
    pub const EMPTY: Self = Self {
        ch: b' ' as u32,
        fg: Rgb::DEFAULT_FG,
        bg: Rgb::DEFAULT_BG,
        attrs: Attr(0),
    };

    /// A space with the given colors and no attributes.
    #[inline]
    pub const fn blank(fg: Rgb, bg: Rgb) -> Self {
        Self {
            ch: b' ' as u32,
            fg,
            bg,
            attrs: Attr(0),
        }
    }

    /// The cell's character, or a space if `ch` is not a valid scalar value.
    #[inline]
    pub fn glyph(self) -> char {
        char::from_u32(self.ch).unwrap_or(' ')
    }

    /// Whether the cell is a space with no attributes.
    #[inline]
    pub fn is_blank(self) -> bool {
        self.ch == b' ' as u32 && self.attrs.0 == 0
    }
}

impl Default for Cell {
    fn default() -> Self {
        Self::EMPTY
    }
}

/// Shape used to draw the cursor.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
#[non_exhaustive]
pub enum CursorShape {
    /// Filled block cursor.
    #[default]
    Block = 0,
    /// Vertical bar cursor.
    Bar = 1,
    /// Underline cursor.
    Underline = 2,
}

/// Position and appearance of the cursor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CursorState {
    /// Zero-based column.
    pub col: u16,
    /// Zero-based row.
    pub row: u16,
    /// Whether the cursor should be drawn.
    pub visible: bool,
    /// Cursor shape.
    pub shape: CursorShape,
}

impl Default for CursorState {
    fn default() -> Self {
        Self {
            col: 0,
            row: 0,
            visible: true,
            shape: CursorShape::Block,
        }
    }
}

const _: () = assert!(size_of::<Cell>() == 16);

impl fmt::Display for Cell {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.glyph())
    }
}

/// Dummy to keep a tidy place if we later swap in the `bitflags` crate.
macro_rules! bitflags_attr {
    () => {};
}
use bitflags_attr;

#[cfg(test)]
mod color_to_id_tests {
    use super::Rgb;

    #[test]
    fn color_to_id_matches_ghostty_graphics_unicode() {
        assert_eq!(Rgb::DEFAULT_FG.color_to_id(), 0);
        assert_eq!(Rgb::DEFAULT_BG.color_to_id(), 0);
        assert_eq!(Rgb::from_ansi(0).color_to_id(), 0);
        assert_eq!(Rgb::from_ansi(21).color_to_id(), 21);
        assert_eq!(Rgb::from_ansi(255).color_to_id(), 255);
        assert_eq!(Rgb::new(1, 2, 3).color_to_id(), (1 << 16) | (2 << 8) | 3);
        assert_eq!(Rgb::new(200, 80, 70).color_to_id(), 0xC8_50_46);
    }
}
