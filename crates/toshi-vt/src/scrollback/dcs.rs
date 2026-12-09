//! DCS request handlers: DECRQSS (`DCS $ q Pt ST`) and XTGETTCAP (`DCS + q hex ST`).

use std::fmt::Write as _;

use crate::{CursorShape, Rgb, Underline};

use crate::scrollback::Scrollback;

/// `(name, value)`; `None` is a boolean capability.
const XTGETTCAP: &[(&str, Option<&str>)] = &[
    ("TN", Some("xterm-trex")),
    ("colors", Some("256")),
    ("RGB", None),
    ("Smulx", Some("\x1b[4:%p1%dm")),
    (
        "Setulc",
        Some("\x1b[58:2::%p1%{65536}%/%d:%p1%{256}%/%{255}%&%d:%p1%{255}%&%d%;m"),
    ),
    ("Sync", Some("\x1b[?2026$p")),
    ("Su", None),
    ("Ms", Some("\x1b]52;%p1%s;%p2%s\x07")),
    ("kitty", None),
];

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// Decodes case-insensitive hex; `None` for odd length or a non-hex digit.
fn hex_decode(hex: &[u8]) -> Option<Vec<u8>> {
    if hex.is_empty() || !hex.len().is_multiple_of(2) {
        return None;
    }
    (0..hex.len())
        .step_by(2)
        .map(|i| Some(hex_nibble(hex[i])? << 4 | hex_nibble(hex[i + 1])?))
        .collect()
}

fn hex_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        let _ = write!(out, "{b:02X}");
    }
    out
}

fn push_color(out: &mut String, base: u8, color: Rgb) {
    if let Some(idx) = color.ansi_index() {
        match (base, idx) {
            (38, 0..=7) => {
                let _ = write!(out, ";{}", 30 + u16::from(idx));
            }
            (38, 8..=15) => {
                let _ = write!(out, ";{}", 90 + u16::from(idx) - 8);
            }
            (48, 0..=7) => {
                let _ = write!(out, ";{}", 40 + u16::from(idx));
            }
            (48, 8..=15) => {
                let _ = write!(out, ";{}", 100 + u16::from(idx) - 8);
            }
            _ => {
                let _ = write!(out, ";{base}:5:{idx}");
            }
        }
    } else {
        let _ = write!(out, ";{base}:2::{}:{}:{}", color.r(), color.g(), color.b());
    }
}

impl Scrollback {
    /// Routes a DCS payload (header bytes included, e.g. `$qm`, `+q544e`).
    pub(super) fn handle_dcs(&mut self, payload: &[u8]) {
        if let Some(pt) = payload.strip_prefix(b"$q") {
            self.decrqss(pt);
        } else if let Some(names) = payload.strip_prefix(b"+q") {
            self.xtgettcap(names);
        }
    }

    fn decrqss(&mut self, pt: &[u8]) {
        let body = match pt {
            b"m" => Some(format!("{}m", self.sgr_report())),
            b"r" => Some(format!(
                "{};{}r",
                u32::from(self.scroll_top) + 1,
                u32::from(self.scroll_bottom) + 1
            )),
            b"s" => Some(format!(
                "{};{}s",
                u32::from(self.scroll_left) + 1,
                u32::from(self.scroll_right) + 1
            )),
            b" q" => Some(format!("{} q", self.cursor_style_code())),
            _ => None,
        };
        let reply = match body {
            Some(body) => format!("\x1bP1$r{body}\x1b\\"),
            None => "\x1bP0$r\x1b\\".to_owned(),
        };
        self.replies.push(reply.into_bytes());
    }

    /// DECSCUSR value for the effective cursor style (1-6).
    fn cursor_style_code(&self) -> u8 {
        let base = match self.cursor.shape {
            CursorShape::Block => 1,
            CursorShape::Underline => 3,
            CursorShape::Bar => 5,
        };
        if self.cursor_blink { base } else { base + 1 }
    }

    /// SGR parameters (without the final `m`) that reproduce the current pen.
    fn sgr_report(&self) -> String {
        let pen = &self.pen;
        let mut out = String::from("0");
        let a = pen.attrs;
        if a.contains(crate::Attr::BOLD) {
            out.push_str(";1");
        }
        if a.contains(crate::Attr::DIM) {
            out.push_str(";2");
        }
        if a.contains(crate::Attr::ITALIC) {
            out.push_str(";3");
        }
        match a.underline() {
            Underline::None => {}
            Underline::Single => out.push_str(";4"),
            Underline::Double => out.push_str(";4:2"),
            Underline::Curly => out.push_str(";4:3"),
            Underline::Dotted => out.push_str(";4:4"),
            Underline::Dashed => out.push_str(";4:5"),
        }
        if a.contains(crate::Attr::BLINK) {
            out.push_str(";5");
        }
        if a.contains(crate::Attr::INVERSE) {
            out.push_str(";7");
        }
        if a.contains(crate::Attr::HIDDEN) {
            out.push_str(";8");
        }
        if a.contains(crate::Attr::STRIKE) {
            out.push_str(";9");
        }
        if a.contains(crate::Attr::OVERLINE) {
            out.push_str(";53");
        }
        if pen.fg != Rgb::DEFAULT_FG {
            push_color(&mut out, 38, pen.fg);
        }
        if pen.bg != Rgb::DEFAULT_BG {
            push_color(&mut out, 48, pen.bg);
        }
        if let Some(color) = pen.underline {
            push_color(&mut out, 58, color);
        }
        out
    }

    fn xtgettcap(&mut self, names: &[u8]) {
        for raw in names.split(|b| *b == b';') {
            // A name with control or non-ASCII bytes is dropped outright so it
            // can never be echoed into a PTY reply.
            if raw.is_empty() || !raw.iter().all(|b| (0x21..=0x7E).contains(b)) {
                continue;
            }
            let shown = String::from_utf8_lossy(raw);
            let Some(name) = hex_decode(raw) else {
                self.replies
                    .push(format!("\x1bP0+r{shown}\x1b\\").into_bytes());
                continue;
            };
            let cap = XTGETTCAP.iter().find(|(n, _)| n.as_bytes() == name);
            let reply = match cap {
                Some((_, Some(value))) => {
                    format!("\x1bP1+r{shown}={}\x1b\\", hex_encode(value.as_bytes()))
                }
                Some((_, None)) => format!("\x1bP1+r{shown}\x1b\\"),
                None => format!("\x1bP0+r{shown}\x1b\\"),
            };
            self.replies.push(reply.into_bytes());
        }
    }
}
