//! Formatter output tests.

use super::html::{hex, is_safe_href, pre_open};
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
