//! Standalone HTML output with inline styles and sanitized links.

use super::document::FormatDoc;
use super::layout::{Style, cell_char};
use super::options::FormatOptions;
use crate::cell::Attr;
use crate::cell::Rgb;
use crate::cell::Underline;
use crate::palette::Palette;
use std::fmt::Write as _;

// ---------------------------------------------------------------------------
// HTML
// ---------------------------------------------------------------------------

pub(super) fn escape_html(out: &mut String, s: &str) {
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            c => out.push(c),
        }
    }
}

/// Whether `uri` may be used as an `href`. Blocks script-capable schemes,
/// ignoring case, whitespace and control characters browsers strip.
pub(super) fn is_safe_href(uri: &str) -> bool {
    let norm: String = uri
        .chars()
        .filter(|c| !c.is_whitespace() && !c.is_control())
        .flat_map(char::to_lowercase)
        .collect();
    !norm.is_empty()
        && !["javascript:", "data:", "vbscript:"]
            .iter()
            .any(|p| norm.starts_with(p))
}

pub(super) fn hex(c: Rgb) -> String {
    format!("#{:06x}", c.0 & 0x00ff_ffff)
}

fn html_palette(doc: &FormatDoc<'_>, opts: &FormatOptions) -> Palette {
    match (opts.palette, doc.overrides) {
        (Some(p), _) => p,
        (None, Some(o)) => o.palette(Palette::default()),
        (None, None) => Palette::default(),
    }
}

fn css_for(style: &Style, pal: &Palette) -> String {
    let inverse = style.flags & Attr::INVERSE != 0;
    let mut fg = pal.resolve(style.fg, pal.fg, Rgb::DEFAULT_FG);
    let mut bg = pal.resolve(style.bg, pal.bg, Rgb::DEFAULT_BG);
    if inverse {
        std::mem::swap(&mut fg, &mut bg);
    }
    let mut css = String::new();
    if inverse || style.fg != Rgb::DEFAULT_FG {
        let _ = write!(css, "color:{};", hex(fg));
    }
    if inverse || style.bg != Rgb::DEFAULT_BG {
        let _ = write!(css, "background-color:{};", hex(bg));
    }
    if style.flags & Attr::BOLD != 0 {
        css.push_str("font-weight:bold;");
    }
    if style.flags & Attr::ITALIC != 0 {
        css.push_str("font-style:italic;");
    }
    if style.flags & Attr::DIM != 0 {
        css.push_str("opacity:0.6;");
    }
    if style.flags & Attr::HIDDEN != 0 {
        css.push_str("visibility:hidden;");
    }
    let mut lines: Vec<&str> = Vec::new();
    if style.underline != Underline::None {
        lines.push("underline");
    }
    if style.flags & Attr::STRIKE != 0 {
        lines.push("line-through");
    }
    if style.flags & Attr::OVERLINE != 0 {
        lines.push("overline");
    }
    if !lines.is_empty() {
        let _ = write!(css, "text-decoration-line:{};", lines.join(" "));
    }
    match style.underline {
        Underline::Double => css.push_str("text-decoration-style:double;"),
        Underline::Curly => css.push_str("text-decoration-style:wavy;"),
        Underline::Dotted => css.push_str("text-decoration-style:dotted;"),
        Underline::Dashed => css.push_str("text-decoration-style:dashed;"),
        Underline::None | Underline::Single => {}
    }
    if let Some(c) = style.underline_color {
        let _ = write!(
            css,
            "text-decoration-color:{};",
            hex(pal.resolve(c, pal.fg, Rgb::DEFAULT_FG))
        );
    }
    css
}

pub(super) fn pre_open(pal: &Palette) -> String {
    format!(
        "<pre style=\"color:{};background-color:{};\">",
        hex(pal.fg),
        hex(pal.bg)
    )
}

pub(super) fn emit_html(doc: &FormatDoc<'_>, ends: &[usize], opts: &FormatOptions) -> String {
    let pal = html_palette(doc, opts);
    let mut out = pre_open(&pal);
    let mut pen: Option<Style> = None;
    let mut link: Option<usize> = None;
    let mut span_open = false;
    let mut a_open = false;
    let last = ends.len();
    for (i, &end) in ends.iter().enumerate() {
        let row = &doc.rows[i];
        for c in &row.cells[..end] {
            if c.cell.attrs.contains(Attr::WIDE_CONT) {
                continue;
            }
            let style = Style::of(c);
            let style_changed = pen != Some(style);
            let link_changed = c.link != link;
            if style_changed || link_changed {
                if span_open {
                    out.push_str("</span>");
                    span_open = false;
                }
                if link_changed {
                    if a_open {
                        out.push_str("</a>");
                        a_open = false;
                    }
                    if let Some(l) = c.link.and_then(|l| doc.links.get(l))
                        && is_safe_href(&l.uri)
                    {
                        out.push_str("<a href=\"");
                        escape_html(&mut out, &l.uri);
                        out.push_str("\" rel=\"noopener noreferrer\">");
                        a_open = true;
                    }
                    link = c.link;
                }
                let css = css_for(&style, &pal);
                if !css.is_empty() {
                    out.push_str("<span style=\"");
                    out.push_str(&css);
                    out.push_str("\">");
                    span_open = true;
                }
                pen = Some(style);
            }
            match c.text.as_deref() {
                Some(t) => escape_html(&mut out, t),
                None => {
                    let mut buf = [0u8; 4];
                    escape_html(&mut out, cell_char(c).encode_utf8(&mut buf));
                }
            }
        }
        let hard_end = !row.wrapped;
        if hard_end || i + 1 == last {
            if span_open {
                out.push_str("</span>");
                span_open = false;
            }
            if a_open {
                out.push_str("</a>");
                a_open = false;
            }
            pen = None;
            link = None;
        }
        if hard_end && i + 1 < last {
            out.push('\n');
        }
    }
    out.push_str("</pre>");
    out
}
