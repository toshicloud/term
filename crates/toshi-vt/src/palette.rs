//! 16-color + default + cursor palette exchanged between theme and renderer.

use crate::cell::Rgb;

/// Terminal color scheme with a C-compatible layout.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct Palette {
    /// NUL-padded UTF-8 scheme name.
    pub name: [u8; 32],
    /// Default foreground.
    pub fg: Rgb,
    /// Default background.
    pub bg: Rgb,
    /// Cursor color.
    pub cursor: Rgb,
    /// Color of text under the cursor.
    pub cursor_text: Rgb,
    /// Selected text color.
    pub selection_fg: Rgb,
    /// Selection highlight color.
    pub selection_bg: Rgb,
    /// Terminal/renderer chrome (status, painted strip). Native window
    /// chrome uses a derived UI chrome palette, not these fields directly.
    pub chrome_fg: Rgb,
    /// Chrome background.
    pub chrome_bg: Rgb,
    /// Chrome highlight for the active item.
    pub chrome_active: Rgb,
    /// ANSI 0–15 (normal then bright).
    pub ansi: [Rgb; 16],
}

impl Palette {
    /// Scheme name up to the first NUL byte.
    pub fn name_str(&self) -> &str {
        let end = self
            .name
            .iter()
            .position(|&b| b == 0)
            .unwrap_or(self.name.len());
        std::str::from_utf8(&self.name[..end]).unwrap_or("unknown")
    }

    /// Stores `n` as the scheme name, truncated to 31 bytes.
    pub fn set_name(&mut self, n: &str) {
        self.name = [0; 32];
        let b = n.as_bytes();
        let n = b.len().min(31);
        self.name[..n].copy_from_slice(&b[..n]);
    }

    /// Color of an index in the standard xterm 256-color table.
    pub fn ansi256(idx: u8) -> Rgb {
        match idx {
            0..=15 => DEFAULT_ANSI[idx as usize],
            16..=231 => {
                let v = idx - 16;
                let r = v / 36;
                let g = (v / 6) % 6;
                let b = v % 6;
                let q = |c: u8| if c == 0 { 0 } else { 55 + 40 * c };
                Rgb::new(q(r), q(g), q(b))
            }
            232..=255 => {
                let y = 8 + 10 * (idx - 232);
                Rgb::new(y, y, y)
            }
        }
    }

    /// Color of a 256-color index, using this palette's ANSI colors for 0–15.
    pub fn indexed(&self, idx: u8) -> Rgb {
        if idx < 16 {
            self.ansi[idx as usize]
        } else {
            Self::ansi256(idx)
        }
    }

    /// Map a cell color through this palette: default sentinels, then ANSI 0–15.
    pub fn resolve(self, v: Rgb, default: Rgb, sentinel: Rgb) -> Rgb {
        if v == sentinel {
            return default;
        }
        if let Some(i) = v.ansi_index() {
            return self.indexed(i);
        }
        v
    }
}

/// Default ANSI colors 0–15.
pub const DEFAULT_ANSI: [Rgb; 16] = [
    Rgb::new(0x1a, 0x1b, 0x26),
    Rgb::new(0xf7, 0x76, 0x8e),
    Rgb::new(0x9e, 0xce, 0x6a),
    Rgb::new(0xe0, 0xaf, 0x68),
    Rgb::new(0x7a, 0xa2, 0xf7),
    Rgb::new(0xbb, 0x9a, 0xf7),
    Rgb::new(0x7d, 0xcf, 0xff),
    Rgb::new(0xc0, 0xca, 0xf5),
    Rgb::new(0x56, 0x5f, 0x89),
    Rgb::new(0xf7, 0x76, 0x8e),
    Rgb::new(0x9e, 0xce, 0x6a),
    Rgb::new(0xe0, 0xaf, 0x68),
    Rgb::new(0x7a, 0xa2, 0xf7),
    Rgb::new(0xbb, 0x9a, 0xf7),
    Rgb::new(0x7d, 0xcf, 0xff),
    Rgb::new(0xc0, 0xca, 0xf5),
];

impl Default for Palette {
    fn default() -> Self {
        let mut p = Self {
            name: [0; 32],
            fg: Rgb::new(0xc0, 0xca, 0xf5),
            bg: Rgb::new(0x1a, 0x1b, 0x26),
            cursor: Rgb::new(0xc0, 0xca, 0xf5),
            cursor_text: Rgb::new(0x1a, 0x1b, 0x26),
            selection_fg: Rgb::new(0x1a, 0x1b, 0x26),
            selection_bg: Rgb::new(0x7a, 0xa2, 0xf7),
            chrome_fg: Rgb::new(0xa9, 0xb1, 0xd6),
            chrome_bg: Rgb::new(0x16, 0x16, 0x1e),
            chrome_active: Rgb::new(0x7a, 0xa2, 0xf7),
            ansi: DEFAULT_ANSI,
        };
        p.set_name("tokyo-night");
        p
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_maps_ansi_and_defaults_through_the_palette() {
        let pal = Palette::default();
        assert_eq!(
            pal.resolve(Rgb::from_ansi(1), pal.fg, Rgb::DEFAULT_FG),
            pal.ansi[1]
        );
        assert_eq!(
            pal.resolve(Rgb::DEFAULT_FG, pal.fg, Rgb::DEFAULT_FG),
            pal.fg
        );
        assert_eq!(
            pal.resolve(Rgb::new(1, 2, 3), pal.fg, Rgb::DEFAULT_FG),
            Rgb::new(1, 2, 3)
        );
    }
}
