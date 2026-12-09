//! SGR reconstruction for the replayable VT stream.

use super::layout::Style;
use crate::cell::Attr;
use crate::cell::Rgb;
use crate::cell::Underline;

// ---------------------------------------------------------------------------
// VT
// ---------------------------------------------------------------------------

fn color_param(base: u8, c: Rgb) -> String {
    if c.0 >> 24 >= 2 {
        return format!("{}", u16::from(base) + 9);
    }
    match c.ansi_index() {
        Some(i) if i < 8 => format!("{}", u16::from(base) + u16::from(i)),
        Some(i) if i < 16 => format!("{}", u16::from(base) + 60 + u16::from(i - 8)),
        Some(i) => format!("{};5;{i}", u16::from(base) + 8),
        None => format!(
            "{};2;{};{};{}",
            u16::from(base) + 8,
            (c.0 >> 16) & 0xff,
            (c.0 >> 8) & 0xff,
            c.0 & 0xff
        ),
    }
}

fn underline_color_param(c: Rgb) -> String {
    match c.ansi_index() {
        Some(i) => format!("58;5;{i}"),
        None => format!(
            "58;2;{};{};{}",
            (c.0 >> 16) & 0xff,
            (c.0 >> 8) & 0xff,
            c.0 & 0xff
        ),
    }
}

/// Appends the SGR sequence that turns `prev` into `next`.
pub(super) fn write_sgr(out: &mut String, prev: &Style, next: &Style) {
    let reset = prev.flags & !next.flags != 0;
    let base = if reset { &Style::DEFAULT } else { prev };
    let mut params: Vec<String> = Vec::new();
    if reset {
        params.push("0".to_owned());
    }
    let added = next.flags & !base.flags;
    for (bit, code) in [
        (Attr::BOLD, "1"),
        (Attr::DIM, "2"),
        (Attr::ITALIC, "3"),
        (Attr::BLINK, "5"),
        (Attr::INVERSE, "7"),
        (Attr::HIDDEN, "8"),
        (Attr::STRIKE, "9"),
        (Attr::OVERLINE, "53"),
    ] {
        if added & bit != 0 {
            params.push(code.to_owned());
        }
    }
    if next.underline != base.underline {
        params.push(
            match next.underline {
                Underline::None => "24",
                Underline::Single => "4",
                Underline::Double => "4:2",
                Underline::Curly => "4:3",
                Underline::Dotted => "4:4",
                Underline::Dashed => "4:5",
            }
            .to_owned(),
        );
    }
    if next.fg != base.fg {
        params.push(color_param(30, next.fg));
    }
    if next.bg != base.bg {
        params.push(color_param(40, next.bg));
    }
    if next.underline_color != base.underline_color {
        params.push(match next.underline_color {
            Some(c) => underline_color_param(c),
            None => "59".to_owned(),
        });
    }
    // `VtParser` keeps at most 16 parameters per CSI (colon sub-parameters
    // count too), so start a new sequence at an attribute boundary rather than
    // overflow one. Every attribute here is a delta, so chunks compose.
    let mut count = 0;
    let mut open = false;
    for param in &params {
        let n = param.split([';', ':']).count();
        if open && count + n > SGR_MAX_PARAMS {
            out.push('m');
            open = false;
        }
        if !open {
            out.push_str("\x1b[");
            count = 0;
            open = true;
        } else {
            out.push(';');
        }
        out.push_str(param);
        count += n;
    }
    if open {
        out.push('m');
    }
}

/// Parameter budget of one SGR sequence: the `VtParser` limit
/// (`parser::MAX_PARAMS`).
const SGR_MAX_PARAMS: usize = 16;
