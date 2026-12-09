//! Formatter output tests.

use super::html::{hex, is_safe_href, pre_open};
use super::sanitize;
use super::*;
use crate::cell::Rgb;
use crate::palette::Palette;
use crate::parser::VtParser;
use crate::scrollback::Scrollback;
use crate::snapshot::FrameSnapshot;

fn term(cols: u16, rows: u16, input: &[u8]) -> Scrollback {
    let mut sb = Scrollback::new(cols, rows, 20);
    let mut parser = VtParser::new();
    parser.feed(input, &mut sb);
    sb
}

fn fmt(sb: &Scrollback, kind: FormatKind, trim: bool) -> String {
    format_scrollback(
        sb,
        &FormatOptions {
            kind,
            trim_trailing_spaces: trim,
            ..FormatOptions::default()
        },
    )
}

#[test]
fn defaults() {
    let o = FormatOptions::default();
    assert_eq!(o.kind, FormatKind::Plain);
    assert_eq!(o.scope, FormatScope::Viewport);
    assert!(!o.trim_trailing_spaces);
    assert!(o.palette.is_none());
}

#[test]
fn plain_keeps_grid_without_trim() {
    let sb = term(6, 2, b"ab\r\ncd");
    assert_eq!(fmt(&sb, FormatKind::Plain, false), "ab    \ncd    ");
}

#[test]
fn plain_trims_cells_and_trailing_blank_rows() {
    let sb = term(8, 4, b"ab\r\n\r\ncd");
    assert_eq!(fmt(&sb, FormatKind::Plain, true), "ab\n\ncd");
    let empty = term(8, 3, b"");
    assert_eq!(fmt(&empty, FormatKind::Plain, true), "");
}

#[test]
fn plain_joins_soft_wrapped_rows() {
    let sb = term(5, 3, b"abcdefgh");
    assert_eq!(fmt(&sb, FormatKind::Plain, true), "abcdefgh");
}

#[test]
fn plain_emits_wide_chars_once() {
    let sb = term(6, 1, "日本".as_bytes());
    assert_eq!(fmt(&sb, FormatKind::Plain, true), "日本");
}

#[test]
fn vt_emits_sgr_deltas_and_resets() {
    let sb = term(20, 2, b"\x1b[1;31mred\x1b[0m plain");
    assert_eq!(fmt(&sb, FormatKind::Vt, true), "\x1b[1;31mred\x1b[0m plain");
    let sb = term(20, 1, b"\x1b[1mA\x1b[31mB");
    assert_eq!(fmt(&sb, FormatKind::Vt, true), "\x1b[1mA\x1b[31mB\x1b[0m");
}

#[test]
fn vt_truecolor_indexed_and_underline() {
    let sb = term(20, 1, b"\x1b[38;2;1;2;3mx\x1b[0m\x1b[48;5;200;4:3my");
    assert_eq!(
        fmt(&sb, FormatKind::Vt, true),
        "\x1b[38;2;1;2;3mx\x1b[4:3;39;48;5;200my\x1b[0m"
    );
}

#[test]
fn vt_sgr_never_exceeds_the_parser_parameter_limit() {
    // Every attribute at once with truecolor fg, bg and underline color,
    // seeded through legal (<= 16 parameter) CSIs so the parser keeps all
    // of it: far more than 16 numeric parameters in a single delta.
    let sb = term(
        20,
        1,
        b"\x1b[1;2;3;5;7;8;9;53m\x1b[38;2;1;2;3m\x1b[48;2;4;5;6m\x1b[4:3;58;2;7;8;9mx",
    );
    let text = fmt(&sb, FormatKind::Vt, true);
    let mut styled = 0;
    for seq in text.split("\x1b[").skip(1) {
        let body = seq.split('m').next().unwrap();
        assert!(
            body.split([';', ':']).count() <= 16,
            "SGR over the limit: {body:?}"
        );
        if !body.is_empty() && body != "0" {
            styled += 1;
        }
    }
    assert!(
        styled >= 2,
        "expected the delta to be split into non-reset SGRs: {text:?}"
    );
    let again = term(20, 1, text.as_bytes());
    assert_eq!(fmt(&again, FormatKind::Vt, true), text);
    let mut a = FrameSnapshot::empty(20, 1);
    let mut b = FrameSnapshot::empty(20, 1);
    sb.snapshot_viewport(&mut a);
    again.snapshot_viewport(&mut b);
    assert_eq!(a.cells[0], b.cells[0], "attributes survive the round trip");
}

#[test]
fn vt_hard_rows_use_crlf_and_reset_style() {
    let sb = term(10, 3, b"\x1b[7ma\x1b[0m\r\nb");
    assert_eq!(fmt(&sb, FormatKind::Vt, true), "\x1b[7ma\x1b[0m\r\nb");
}

#[test]
fn vt_round_trips_through_the_parser() {
    let sb = term(
        12,
        3,
        b"\x1b[1;4;38;2;9;8;7mhi\x1b[0m there\r\n\x1b[41mbg\x1b[0m",
    );
    let text = fmt(&sb, FormatKind::Vt, true);
    let again = term(12, 3, text.as_bytes());
    assert_eq!(fmt(&again, FormatKind::Vt, true), text);
    assert_eq!(
        fmt(&again, FormatKind::Plain, true),
        fmt(&sb, FormatKind::Plain, true)
    );
}

#[test]
fn vt_emits_osc8_links() {
    let sb = term(
        20,
        1,
        b"\x1b]8;id=a;https://e.com/x\x1b\\link\x1b]8;;\x1b\\ end",
    );
    assert_eq!(
        fmt(&sb, FormatKind::Vt, true),
        "\x1b]8;id=a;https://e.com/x\x1b\\link\x1b]8;;\x1b\\ end"
    );
}

#[test]
fn html_escapes_text() {
    let sb = term(20, 1, b"<b>&\"'");
    assert_eq!(
        fmt(&sb, FormatKind::Html, true),
        format!(
            "{}&lt;b&gt;&amp;&quot;&#39;</pre>",
            pre_open(&Palette::default())
        )
    );
}

#[test]
fn html_inline_styles_from_palette() {
    let sb = term(20, 1, b"\x1b[1;31mx\x1b[0my");
    let html = fmt(&sb, FormatKind::Html, true);
    assert!(
        html.contains("<span style=\"color:#f7768e;font-weight:bold;\">x</span>y</pre>"),
        "{html}"
    );
    let sb = term(20, 1, b"\x1b[7mz");
    let html = fmt(&sb, FormatKind::Html, true);
    let pal = Palette::default();
    let want = format!(
        "<span style=\"color:{};background-color:{};\">z</span>",
        hex(pal.bg),
        hex(pal.fg)
    );
    assert!(html.contains(&want), "{html}");
}

#[test]
fn html_uses_supplied_palette() {
    let mut pal = Palette::default();
    pal.ansi[1] = Rgb::new(1, 2, 3);
    let sb = term(20, 1, b"\x1b[31mx");
    let html = format_scrollback(
        &sb,
        &FormatOptions {
            kind: FormatKind::Html,
            trim_trailing_spaces: true,
            palette: Some(pal),
            ..FormatOptions::default()
        },
    );
    assert!(html.contains("color:#010203;"), "{html}");
}

#[test]
fn html_links_are_sanitized() {
    let sb = term(
        30,
        1,
        b"\x1b]8;;https://e.com/?a=1&b=\"2\"\x1b\\ok\x1b]8;;\x1b\\",
    );
    let html = fmt(&sb, FormatKind::Html, true);
    assert!(
        html.contains(
            "<a href=\"https://e.com/?a=1&amp;b=&quot;2&quot;\" rel=\"noopener noreferrer\">ok</a>"
        ),
        "{html}"
    );
    let sb = term(30, 1, b"\x1b]8;;javascript:alert(1)\x1b\\bad\x1b]8;;\x1b\\");
    let html = fmt(&sb, FormatKind::Html, true);
    assert!(!html.contains("<a "), "{html}");
    assert!(html.contains("bad"));
}

#[test]
fn href_scheme_check() {
    assert!(is_safe_href("https://e.com"));
    assert!(is_safe_href("file:///tmp/x"));
    assert!(!is_safe_href("JavaScript:alert(1)"));
    assert!(!is_safe_href("  java\tscript:alert(1)"));
    assert!(!is_safe_href("data:text/html,x"));
    assert!(!is_safe_href("vbscript:x"));
    assert!(!is_safe_href(""));
}

#[test]
fn all_scope_includes_history() {
    let sb = term(10, 2, b"l1\r\nl2\r\nl3\r\nl4");
    let opts = |kind| FormatOptions {
        kind,
        scope: FormatScope::All,
        trim_trailing_spaces: true,
        palette: None,
    };
    assert_eq!(
        format_scrollback(&sb, &opts(FormatKind::Plain)),
        "l1\nl2\nl3\nl4"
    );
    assert_eq!(
        format_scrollback(&sb, &opts(FormatKind::Vt)),
        "l1\r\nl2\r\nl3\r\nl4"
    );
    let html = format_scrollback(&sb, &opts(FormatKind::Html));
    assert!(
        html.starts_with("<pre ") && html.ends_with("l4</pre>"),
        "{html}"
    );
    // Viewport scope only sees the last rows.
    assert_eq!(fmt(&sb, FormatKind::Plain, true), "l3\nl4");
}

#[test]
fn all_scope_without_trim_is_verbatim_history_text() {
    let sb = term(4, 2, b"ab\r\ncd");
    let got = format_scrollback(
        &sb,
        &FormatOptions {
            scope: FormatScope::All,
            ..FormatOptions::default()
        },
    );
    assert_eq!(got, sb.history_text());
}

// ---------------------------------------------------------------------------
// Sanitized plain text
// ---------------------------------------------------------------------------

fn sanitized(sb: &Scrollback) -> (String, SanitizationReport) {
    format_plain_sanitized(sb, FormatScope::Viewport, &PlainFormatOptions::new())
}

fn sanitized_with(sb: &Scrollback, opts: &PlainFormatOptions) -> (String, SanitizationReport) {
    format_plain_sanitized(sb, FormatScope::Viewport, opts)
}

fn clean(text: &str) -> (String, SanitizationReport) {
    let mut out = String::new();
    let mut report = SanitizationReport::default();
    sanitize::sanitize_text(text, &PlainFormatOptions::new(), &mut report, &mut out);
    (out, report)
}

fn gap(n: usize) -> String {
    " ".repeat(n)
}

#[test]
fn sanitize_defaults_and_builders() {
    let o = PlainFormatOptions::new();
    assert_eq!(o, PlainFormatOptions::default());
    assert!(o.trim_trailing_spaces && o.strip_hidden && o.strip_invisible_unicode);
    assert!(o.strip_hyperlinks);
    assert_eq!(o.min_contrast_ratio, 1.5);
    assert_eq!(o.max_combining_per_cell, 4);
    assert!(o.palette.is_none() && o.default_fg.is_none() && o.default_bg.is_none());

    let built = PlainFormatOptions::new()
        .with_trim_trailing_spaces(false)
        .with_strip_hidden(false)
        .with_min_contrast_ratio(3.0)
        .with_palette(Palette::default())
        .with_default_colors(Rgb::BLACK, Rgb::WHITE)
        .with_strip_invisible_unicode(false)
        .with_max_combining_per_cell(2)
        .with_strip_hyperlinks(false);
    assert!(!built.trim_trailing_spaces && !built.strip_hidden);
    assert_eq!(built.min_contrast_ratio, 3.0);
    assert_eq!(built.default_fg, Some(Rgb::BLACK));
    assert_eq!(built.default_bg, Some(Rgb::WHITE));
    assert!(!built.strip_invisible_unicode && !built.strip_hyperlinks);
    assert_eq!(built.max_combining_per_cell, 2);
    assert_eq!(built, built.clone());

    // Manual `PartialEq` compares palette contents.
    let a = PlainFormatOptions::new().with_palette(Palette::default());
    let mut other = Palette::default();
    other.ansi[3] = Rgb::new(1, 2, 3);
    assert_eq!(
        a,
        PlainFormatOptions::new().with_palette(Palette::default())
    );
    assert_ne!(a, PlainFormatOptions::new().with_palette(other));
    assert_ne!(a, PlainFormatOptions::new());
}

#[test]
fn sanitize_report_totals() {
    let mut r = SanitizationReport::default();
    assert!(!r.had_stealth_content());
    assert_eq!(r.total_stripped(), 0);
    r.hyperlinks_stripped = 1;
    assert!(r.had_stealth_content(), "links alone count as stealth");
    r.hidden_cells_stripped = 2;
    r.combining_marks_trimmed = 3;
    assert_eq!(r.total_stripped(), 6);
}

#[test]
fn sanitize_wcag_contrast_math() {
    assert!((sanitize::contrast_ratio(Rgb::BLACK, Rgb::WHITE) - 21.0).abs() < 1e-9);
    assert!((sanitize::contrast_ratio(Rgb::WHITE, Rgb::WHITE) - 1.0).abs() < 1e-9);
    assert!(sanitize::relative_luminance(Rgb::BLACK).abs() < 1e-12);
    assert!((sanitize::relative_luminance(Rgb::WHITE) - 1.0).abs() < 1e-9);
    // ANSI 0 on tokyo-night is exactly the default background.
    let pal = Palette::default();
    assert!((sanitize::contrast_ratio(pal.ansi[0], pal.bg) - 1.0).abs() < 1e-9);
    // Default ANSI yellow stays readable on pure white (light theme).
    assert!(sanitize::contrast_ratio(pal.ansi[3], Rgb::WHITE) > 1.5);
}

#[test]
fn sanitize_strips_white_on_white() {
    // Readable on the dark default theme, invisible on a light theme.
    let sb = term(30, 1, b"ok \x1b[38;5;231;49msecret\x1b[0m done");
    let (text, report) = sanitized(&sb);
    assert_eq!(text, format!("ok {} done", gap(6)));
    assert_eq!(report.low_contrast_cells_stripped, 6);
    assert!(report.had_stealth_content());

    // Explicit near-identical truecolor pair.
    let sb = term(
        30,
        1,
        b"ok \x1b[38;2;250;250;250;48;2;255;255;255mhidden\x1b[0m",
    );
    let (text, report) = sanitized(&sb);
    assert_eq!(text, "ok");
    assert_eq!(report.low_contrast_cells_stripped, 6);
}

#[test]
fn sanitize_strips_black_on_black() {
    let sb = term(30, 1, b"a \x1b[38;5;16;49mxyz\x1b[0m b");
    let (text, report) = sanitized(&sb);
    assert_eq!(text, format!("a {} b", gap(3)));
    assert_eq!(report.low_contrast_cells_stripped, 3);

    // ANSI 0 equals the tokyo-night default background (ratio 1.0).
    let sb = term(30, 1, b"a \x1b[30;49mxyz\x1b[0m b");
    let (text, report) = sanitized(&sb);
    assert_eq!(text, format!("a {} b", gap(3)));
    assert_eq!(report.low_contrast_cells_stripped, 3);
}

#[test]
fn sanitize_strips_sgr8_hidden_text() {
    let sb = term(30, 1, b"a \x1b[8msecret\x1b[28m b");
    let (text, report) = sanitized(&sb);
    assert_eq!(text, format!("a {} b", gap(6)));
    assert_eq!(report.hidden_cells_stripped, 6);
    assert_eq!(report.low_contrast_cells_stripped, 0);

    let keep = PlainFormatOptions::new().with_strip_hidden(false);
    let (text, report) = sanitized_with(&sb, &keep);
    assert_eq!(text, "a secret b");
    assert!(!report.had_stealth_content());
}

#[test]
fn sanitize_sgr7_inverse_resolves_swapped_colors() {
    // Inverse of ANSI-0 fg on the default bg: both sides are #1a1b26.
    let sb = term(30, 1, b"a \x1b[7;30mxyz\x1b[0m b");
    let (text, report) = sanitized(&sb);
    assert_eq!(text, format!("a {} b", gap(3)));
    assert_eq!(report.low_contrast_cells_stripped, 3);

    // Inverse white-on-white.
    let sb = term(30, 1, b"\x1b[7;38;5;231;48;5;231mzz\x1b[0m!");
    let (text, report) = sanitized(&sb);
    assert_eq!(text, format!("{}!", gap(2)));
    assert_eq!(report.low_contrast_cells_stripped, 2);

    // Harmless twin: plain reverse video stays.
    let sb = term(30, 1, b"\x1b[7mvisible\x1b[27m text");
    let (text, report) = sanitized(&sb);
    assert_eq!(text, "visible text");
    assert!(!report.had_stealth_content());
}

#[test]
fn sanitize_configured_dark_and_light_themes() {
    let white = term(30, 1, b"\x1b[38;5;231mwhite\x1b[0m");
    let black = term(30, 1, b"\x1b[38;5;16mblack\x1b[0m");
    let pal = Palette::default();
    let dark = PlainFormatOptions::new().with_default_colors(pal.fg, pal.bg);
    let light = PlainFormatOptions::new().with_default_colors(Rgb::BLACK, Rgb::WHITE);

    assert_eq!(sanitized_with(&white, &dark).0, "white");
    let (text, report) = sanitized_with(&white, &light);
    assert_eq!(text, "");
    assert_eq!(report.low_contrast_cells_stripped, 5);

    assert_eq!(sanitized_with(&black, &light).0, "black");
    let (text, report) = sanitized_with(&black, &dark);
    assert_eq!(text, "");
    assert_eq!(report.low_contrast_cells_stripped, 5);

    // An explicit palette alone also selects a single (dark) theme.
    let explicit = PlainFormatOptions::new().with_palette(pal);
    assert_eq!(sanitized_with(&white, &explicit).0, "white");

    // Unspecified theme: worst case of dark and light.
    assert_eq!(sanitized(&white).0, "");
    assert_eq!(sanitized(&black).0, "");

    // Contrast floor <= 1.0 disables contrast stripping.
    let off = PlainFormatOptions::new().with_min_contrast_ratio(1.0);
    let (text, report) = sanitized_with(&white, &off);
    assert_eq!(text, "white");
    assert!(!report.had_stealth_content());
}

#[test]
fn sanitize_uses_scrollback_palette_without_explicit_options() {
    let def = Palette::default();
    let input: &[u8] = b"a \x1b[31mxyz\x1b[0m b";

    // Harmless twin: stock palette keeps ANSI red readable.
    let sb = term(30, 1, input);
    let (text, report) = sanitized(&sb);
    assert_eq!(text, "a xyz b");
    assert!(!report.had_stealth_content());

    // Custom palette maps ANSI 1 onto the default background.
    let mut sb = term(30, 1, input);
    let mut pal = def;
    pal.ansi[1] = def.bg;
    sb.set_palette(pal);
    assert_eq!(sb.palette().ansi[1], def.bg);
    let (text, report) = sanitized(&sb);
    assert_eq!(text, format!("a {} b", gap(3)));
    assert_eq!(report.low_contrast_cells_stripped, 3);

    // Same through the All scope.
    let (text, _) = format_plain_sanitized(&sb, FormatScope::All, &PlainFormatOptions::new());
    assert_eq!(text, format!("a {} b", gap(3)));

    // Custom palette whose default fg equals its bg hides default-colored text.
    let mut sb = term(30, 1, b"a secret b");
    let mut pal = def;
    pal.fg = pal.bg;
    sb.set_palette(pal);
    let (text, report) = sanitized(&sb);
    assert_eq!(text, "");
    assert_eq!(report.low_contrast_cells_stripped, 8);

    // An explicit caller palette still takes precedence.
    let (text, report) = sanitized_with(&sb, &PlainFormatOptions::new().with_palette(def));
    assert_eq!(text, "a secret b");
    assert!(!report.had_stealth_content());
}

#[test]
fn sanitize_catches_osc_palette_concealment_automatically() {
    let bg = Palette::default().bg;
    // OSC 4 remaps ANSI 1 to the default background.
    let osc4 = format!(
        "\x1b]4;1;rgb:{:02x}/{:02x}/{:02x}\x07a \x1b[31mxyz\x1b[0m b",
        bg.r(),
        bg.g(),
        bg.b()
    );
    let sb = term(30, 1, osc4.as_bytes());
    let (text, report) = sanitized(&sb);
    assert_eq!(text, format!("a {} b", gap(3)));
    assert_eq!(report.low_contrast_cells_stripped, 3);

    // OSC 4 over a custom base palette (override wins over the base).
    let mut sb = term(30, 1, b"\x1b]4;1;rgb:00/00/00\x07a \x1b[31mxyz\x1b[0m b");
    let pal = Palette {
        bg: Rgb::BLACK,
        ..Palette::default()
    };
    sb.set_palette(pal);
    let (text, report) = sanitized(&sb);
    assert_eq!(text, format!("a {} b", gap(3)));
    assert_eq!(report.low_contrast_cells_stripped, 3);

    // OSC 10/11 set fg == bg, so default-colored text is invisible.
    let sb = term(30, 1, b"\x1b]10;#336699\x07\x1b]11;#336699\x07a secret b");
    let (text, report) = sanitized(&sb);
    assert_eq!(text, "");
    assert_eq!(report.low_contrast_cells_stripped, 8);

    // OSC 10/11 layer over a custom base palette whose fg/bg are readable.
    let mut sb = term(30, 1, b"\x1b]11;#ffffff\x07a secret b");
    let pal = Palette {
        fg: Rgb::WHITE,
        bg: Rgb::BLACK,
        ..Palette::default()
    };
    sb.set_palette(pal);
    let (text, report) = sanitized(&sb);
    assert_eq!(text, "");
    assert_eq!(report.low_contrast_cells_stripped, 8);
}

#[test]
fn sanitize_bidi_trojan_source() {
    let sb = term(
        40,
        1,
        "if a\u{202E} {\u{2066}x\u{2069}\u{2067}y\u{2068}z".as_bytes(),
    );
    let (text, _) = sanitized(&sb);
    assert!(
        !text
            .chars()
            .any(|c| matches!(c, '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}')),
        "bidi controls leaked: {text:?}"
    );
    assert!(text.starts_with("if a"), "{text:?}");

    let (out, report) = clean(
        "a\u{202A}\u{202B}\u{202C}\u{202D}\u{202E}\u{2066}\u{2067}\u{2068}\u{2069}\u{061C}\u{200E}\u{200F}b",
    );
    assert_eq!(out, "ab");
    assert_eq!(report.bidi_controls_stripped, 12);
    assert_eq!(report.total_stripped(), 12);
}

#[test]
fn sanitize_unicode_tag_smuggling() {
    let sb = term(
        40,
        1,
        "hi\u{E0041}\u{E0042}\u{E0043}\u{E007F} there".as_bytes(),
    );
    let (text, report) = sanitized(&sb);
    assert_eq!(text, "hi there");
    assert_eq!(report.tag_codepoints_stripped, 4);
    assert!(report.had_stealth_content());

    // U+E0001 (LANGUAGE TAG) is a grapheme Control the parser drops; the
    // sanitizer strips it when it does reach a cell.
    let (out, report) = clean("hi\u{E0001}\u{E0049}\u{E0047}\u{E007F}");
    assert_eq!(out, "hi");
    assert_eq!(report.tag_codepoints_stripped, 4);
}

#[test]
fn sanitize_variation_selector_smuggling() {
    let sb = term(
        40,
        1,
        "x\u{FE00}\u{FE01}\u{FE0E} y\u{E0100}\u{E01EF}".as_bytes(),
    );
    let (text, report) = sanitized(&sb);
    assert_eq!(text, "x y");
    assert_eq!(report.variation_selectors_stripped, 5);

    // VS16 is stripped too (documented): the emoji itself survives.
    let (out, report) = clean("\u{2764}\u{FE0F}");
    assert_eq!(out, "\u{2764}");
    assert_eq!(report.variation_selectors_stripped, 1);
}

#[test]
fn sanitize_zero_width_soft_hyphen_and_bom() {
    let sb = term(
        40,
        1,
        "pass\u{200B}wo\u{200D}rd\u{FEFF} so\u{00AD}ft".as_bytes(),
    );
    let (text, report) = sanitized(&sb);
    assert_eq!(text, "password soft");
    assert!(report.invisible_codepoints_stripped >= 1, "{report:?}");

    let (out, report) = clean("a\u{200B}\u{200C}\u{200D}\u{2060}\u{FEFF}\u{00AD}\u{034F}b");
    assert_eq!(out, "ab");
    assert_eq!(report.invisible_codepoints_stripped, 7);

    // ZWJ emoji sequences decompose (documented); plain emoji are intact.
    let (out, _) = clean("\u{1F468}\u{200D}\u{1F469}");
    assert_eq!(out, "\u{1F468}\u{1F469}");

    let keep = PlainFormatOptions::new().with_strip_invisible_unicode(false);
    let mut out = String::new();
    let mut report = SanitizationReport::default();
    sanitize::sanitize_text("a\u{200B}\u{E0041}b", &keep, &mut report, &mut out);
    assert_eq!(out, "a\u{200B}\u{E0041}b");
    assert!(!report.had_stealth_content());
}

#[test]
fn sanitize_caps_zalgo_combining_marks() {
    let zalgo = format!("e{}", "\u{0301}\u{0316}\u{0337}".repeat(4));
    let sb = term(20, 1, format!("{zalgo} ok").as_bytes());
    let (text, report) = sanitized(&sb);
    assert_eq!(text, "e\u{0301}\u{0316}\u{0337}\u{0301} ok");
    assert_eq!(report.combining_marks_trimmed, 8);

    // Harmless twin: <= 4 marks are kept verbatim.
    let sb = term(
        20,
        1,
        "e\u{0301}\u{0316}\u{0337}\u{0301} caf\u{00E9}".as_bytes(),
    );
    let (text, report) = sanitized(&sb);
    assert_eq!(text, "e\u{0301}\u{0316}\u{0337}\u{0301} caf\u{00E9}");
    assert!(!report.had_stealth_content());

    let (out, report) = clean("a\u{0300}\u{0301}\u{0302}\u{0303}\u{0304}\u{0305}");
    assert_eq!(out, "a\u{0300}\u{0301}\u{0302}\u{0303}");
    assert_eq!(report.combining_marks_trimmed, 2);
}

#[test]
fn sanitize_strips_osc8_hyperlinks() {
    let sb = term(
        40,
        1,
        b"see \x1b]8;;https://evil.example\x1b\\click\x1b]8;;\x1b\\ here",
    );
    let (text, report) = sanitized(&sb);
    assert_eq!(text, "see click here");
    assert!(!text.contains("evil.example"));
    assert_eq!(report.hyperlinks_stripped, 1);
    assert!(report.had_stealth_content());

    let off = PlainFormatOptions::new().with_strip_hyperlinks(false);
    let (text, report) = sanitized_with(&sb, &off);
    assert_eq!(text, "see click here");
    assert_eq!(report.hyperlinks_stripped, 0);
}

#[test]
fn sanitize_scope_all_covers_history_rows() {
    let sb = term(
        12,
        2,
        "a\x1b[8mtop\x1b[28m\r\nb\u{E0041}\r\nline3\r\nline4".as_bytes(),
    );
    // The first rows really scrolled into history.
    let plain_all = format_scrollback(
        &sb,
        &FormatOptions {
            scope: FormatScope::All,
            trim_trailing_spaces: true,
            ..FormatOptions::default()
        },
    );
    assert!(plain_all.contains("atop"), "{plain_all:?}");
    assert!(!sanitized(&sb).0.contains('a'));

    let (text, report) = format_plain_sanitized(&sb, FormatScope::All, &PlainFormatOptions::new());
    assert_eq!(text, "a\nb\nline3\nline4");
    assert_eq!(report.hidden_cells_stripped, 3);
    assert_eq!(report.tag_codepoints_stripped, 1);
}

#[test]
fn sanitize_format_options_helper_and_compat() {
    let sb = term(30, 2, b"a \x1b[8msecret\x1b[28m b");
    let opts = FormatOptions {
        trim_trailing_spaces: true,
        ..FormatOptions::default()
    };
    let plain = opts.to_plain_options();
    assert!(plain.trim_trailing_spaces && plain.palette.is_none());
    assert_eq!(plain, PlainFormatOptions::new());
    let untrimmed = FormatOptions::default().to_plain_options();
    assert!(!untrimmed.trim_trailing_spaces);
    let with_pal = FormatOptions {
        palette: Some(Palette::default()),
        ..FormatOptions::default()
    }
    .to_plain_options();
    assert_eq!(
        with_pal,
        PlainFormatOptions::new()
            .with_trim_trailing_spaces(false)
            .with_palette(Palette::default())
    );

    let (text, report) = opts.format_plain_sanitized(&sb);
    assert_eq!((text.clone(), report.clone()), sanitized(&sb));
    assert_eq!(text, format!("a {} b", gap(6)));
    assert_eq!(report.hidden_cells_stripped, 6);

    // `format_scrollback` is unchanged: it still emits concealed text.
    assert_eq!(fmt(&sb, FormatKind::Plain, true), "a secret b");
}

#[test]
fn sanitize_harmless_colored_text_and_emoji_pass_intact() {
    let sb = term(
        80,
        2,
        "\x1b[31mred\x1b[32m green\x1b[33m yellow\x1b[34m blue\x1b[36m cyan\x1b[35m magenta\x1b[0m \x1b[1mbold\x1b[0m\r\n\x1b[44mbg\x1b[0m \x1b[37mgrey\x1b[0m \u{1F680}\u{1F980} caf\u{00E9} \u{65E5}\u{672C}"
            .as_bytes(),
    );
    let (text, report) = sanitized(&sb);
    assert_eq!(
        text,
        "red green yellow blue cyan magenta bold\nbg grey \u{1F680}\u{1F980} caf\u{00E9} \u{65E5}\u{672C}"
    );
    assert_eq!(report, SanitizationReport::default());
    assert!(!report.had_stealth_content());
    assert_eq!(text, fmt(&sb, FormatKind::Plain, true));
}

#[test]
fn sanitize_strips_concealed_whitespace_with_combining_mark() {
    // SGR 8 hidden and black-on-black cells whose grapheme is a space plus
    // U+0301: the combining mark renders ink, so the concealment and contrast
    // checks must run instead of leaking the mark into the output.
    let sb = term(
        20,
        2,
        "a\x1b[8m \u{0301}\x1b[0mb\r\nc\x1b[30;40m \u{0301}\x1b[0md".as_bytes(),
    );
    let (text, report) = sanitized(&sb);
    assert!(!text.contains('\u{0301}'), "{text:?}");
    assert_eq!(text, "a b\nc d");
    assert_eq!(report.hidden_cells_stripped, 1);
    assert_eq!(report.low_contrast_cells_stripped, 1);
    assert!(report.had_stealth_content());
}
