use super::*;
use crate::{ClipboardPolicy, FrameSnapshot, Palette, Scrollback, VtSink};

#[test]
fn surface_colors_query_override_and_reset_against_the_theme() {
    let mut grid = Scrollback::new(8, 2, 20);
    let theme = Palette {
        fg: Rgb::new(1, 2, 3),
        ..Default::default()
    };
    grid.set_palette(theme);
    grid.osc_terminated(b"10;?", true);
    assert_eq!(
        grid.take_replies(),
        [b"\x1b]10;rgb:0101/0202/0303\x07".to_vec()]
    );
    grid.osc(b"4;1;#123;200;rgb:aa/bb/cc");
    grid.osc(b"10;#456;#789;#abc");
    grid.osc(b"4;200;?");
    assert_eq!(
        grid.take_replies(),
        [b"\x1b]4;200;rgb:aaaa/bbbb/cccc\x1b\\".to_vec()]
    );
    let mut frame = FrameSnapshot::empty(8, 2);
    grid.snapshot_viewport(&mut frame);
    let colors = frame.colors.as_ref().unwrap();
    assert_eq!(colors.palette(theme).fg, Rgb::new(0x44, 0x55, 0x66));
    assert_eq!(
        colors.cell_color(Rgb::from_ansi(200)),
        Rgb::new(0xaa, 0xbb, 0xcc)
    );
    grid.osc(b"104;200");
    grid.osc(b"110");
    grid.osc(b"10;?");
    assert_eq!(
        grid.take_replies(),
        [b"\x1b]10;rgb:0101/0202/0303\x1b\\".to_vec()]
    );
    assert_eq!(
        colors.palette(theme).fg,
        Rgb::new(0x44, 0x55, 0x66),
        "published overrides are immutable"
    );
}

#[test]
fn clipboard_effects_require_policy_and_preserve_query_terminators() {
    let mut grid = Scrollback::new(8, 2, 20);
    grid.osc(b"52;c;?");
    assert!(grid.take_effects().is_empty());
    grid.osc(b"52;c;aGVsbG8=");
    assert!(
        matches!(&grid.take_effects()[0], TerminalEffect::ClipboardWrite { text, .. } if text == "hello")
    );
    grid.set_clipboard_policy(ClipboardPolicy {
        read: true,
        write: false,
    });
    grid.osc(b"52;c;aGVsbG8=");
    assert!(grid.take_effects().is_empty());
    grid.osc_terminated(b"52;c;?", true);
    assert!(matches!(
        &grid.take_effects()[0],
        TerminalEffect::ClipboardRead { bel: true, .. }
    ));
    assert_eq!(
        grid.clipboard_reply("c", "hello", true).unwrap(),
        b"\x1b]52;c;aGVsbG8=\x07"
    );
    grid.set_clipboard_policy(ClipboardPolicy::default());
    assert!(grid.clipboard_reply("c", "secret", false).is_none());
}

#[test]
fn hyperlink_cells_survive_reflow_and_are_cleared_by_overwrite() {
    let mut grid = Scrollback::new(8, 3, 20);
    grid.osc(b"8;id=test;https://example.com/path");
    grid.print_ascii(b"abcdef");
    grid.osc(b"8;;");
    grid.print_ascii(b"!");
    assert!(grid.hyperlink_at(6, 0).is_none());
    grid.resize(4, 3);
    assert_eq!(
        grid.hyperlink_at(1, 1).as_deref(),
        Some("https://example.com/path")
    );
    grid.csi(&[2, 2], &[], b'H');
    grid.print_ascii(b"x");
    assert!(grid.hyperlink_at(1, 1).is_none());
}

#[test]
fn osc8_id_is_parsed_from_params_and_reported_in_spans() {
    let mut grid = Scrollback::new(20, 3, 20);
    grid.osc(b"8;foo=bar:id=abc;https://example.com/a");
    grid.print_ascii(b"ab");
    grid.osc(b"8;;");
    grid.print_ascii(b"-");
    grid.osc(b"8;;https://example.com/b");
    grid.print_ascii(b"cd");
    grid.osc(b"8;;");
    assert_eq!(
        grid.hyperlink_at(0, 0).as_deref(),
        Some("https://example.com/a")
    );
    let spans = grid.viewport_hyperlinks();
    assert_eq!(spans.len(), 2);
    assert_eq!(
        (spans[0].row, spans[0].start_col, spans[0].end_col),
        (0, 0, 2)
    );
    assert_eq!(spans[0].uri, "https://example.com/a");
    assert_eq!(spans[0].id.as_deref(), Some("abc"));
    assert_eq!(
        (spans[1].row, spans[1].start_col, spans[1].end_col),
        (0, 3, 5)
    );
    assert_eq!(spans[1].id, None);
}

#[test]
fn link_key_round_trips() {
    assert_eq!(
        split_link(&encode_link("https://x/", None)),
        ("https://x/", None)
    );
    assert_eq!(
        split_link(&encode_link("https://x/", Some("i1"))),
        ("https://x/", Some("i1"))
    );
}

#[test]
fn parse_osc_titles_cwd_and_prompt_marks() {
    assert_eq!(
        parse_osc(b"0;both"),
        OscCommand::IconAndTitle("both".into())
    );
    assert_eq!(parse_osc(b"2;win"), OscCommand::WindowTitle("win".into()));
    assert_eq!(
        parse_osc(b"7;file://host/a%20b"),
        OscCommand::WorkingDirectory("/a b".into())
    );
    assert_eq!(
        parse_osc(b"133;A;cl=m"),
        OscCommand::PromptMark("A;cl=m".into())
    );
    assert_eq!(parse_osc(b"0"), OscCommand::Unknown(b"0".to_vec()));
}

#[test]
fn parse_osc_hyperlinks() {
    assert_eq!(
        parse_osc(b"8;foo=bar:id=abc;https://example.com/a"),
        OscCommand::Hyperlink {
            id: Some("abc".into()),
            uri: "https://example.com/a".into()
        }
    );
    assert_eq!(
        parse_osc(b"8;;https://example.com/b"),
        OscCommand::Hyperlink {
            id: None,
            uri: "https://example.com/b".into()
        }
    );
    let close = OscCommand::Hyperlink {
        id: None,
        uri: String::new(),
    };
    assert_eq!(parse_osc(b"8;;"), close);
    assert_eq!(parse_osc(b"8;;bad\x01uri"), close);
    assert_eq!(parse_osc(b"8"), OscCommand::Unknown(b"8".to_vec()));
}

#[test]
fn parse_osc_colors() {
    assert_eq!(
        parse_osc(b"4;1;#123456"),
        OscCommand::SetPaletteColor {
            index: 1,
            color: Rgb::new(0x12, 0x34, 0x56)
        }
    );
    assert_eq!(parse_osc(b"4;200;?"), OscCommand::QueryPaletteColor(200));
    assert_eq!(
        parse_osc(b"4;999;#fff;3;rgb:00/ff/00"),
        OscCommand::SetPaletteColor {
            index: 3,
            color: Rgb::new(0, 255, 0)
        }
    );
    assert_eq!(parse_osc(b"104"), OscCommand::ResetPaletteColor(None));
    assert_eq!(parse_osc(b"104;5"), OscCommand::ResetPaletteColor(Some(5)));
    assert_eq!(
        parse_osc(b"11;rgb:ffff/0000/0000"),
        OscCommand::SetDynamicColor {
            kind: 11,
            color: Rgb::new(255, 0, 0)
        }
    );
    assert_eq!(parse_osc(b"12;?"), OscCommand::QueryDynamicColor(12));
    assert_eq!(parse_osc(b"110"), OscCommand::ResetDynamicColor(10));
    assert_eq!(parse_osc(b"112"), OscCommand::ResetDynamicColor(12));
    assert_eq!(
        parse_osc(b"10;nonsense"),
        OscCommand::Unknown(b"10;nonsense".to_vec())
    );
}

#[test]
fn parse_osc_clipboard() {
    assert_eq!(
        parse_osc(b"52;c;aGVsbG8="),
        OscCommand::ClipboardWrite {
            selection: "c".into(),
            data_b64: "aGVsbG8=".into()
        }
    );
    assert_eq!(
        parse_osc(b"52;;?"),
        OscCommand::ClipboardQuery {
            selection: "c".into()
        }
    );
    assert_eq!(
        parse_osc(b"52;xyz;?"),
        OscCommand::Unknown(b"52;xyz;?".to_vec())
    );
}

#[test]
fn parse_osc_notifications_and_progress() {
    assert_eq!(
        parse_osc(b"9;hello"),
        OscCommand::Notification {
            title: None,
            body: "hello".into()
        }
    );
    assert_eq!(
        parse_osc(b"777;notify;Build;done"),
        OscCommand::Notification {
            title: Some("Build".into()),
            body: "done".into()
        }
    );
    assert_eq!(
        parse_osc(b"777;notify;;only body"),
        OscCommand::Notification {
            title: Some("Trex".into()),
            body: "only body".into()
        }
    );
    assert_eq!(
        parse_osc(b"777;hello"),
        OscCommand::Notification {
            title: Some("Trex".into()),
            body: "hello".into()
        }
    );
    assert_eq!(
        parse_osc(b"777;Build;done"),
        OscCommand::Notification {
            title: Some("Build".into()),
            body: "done".into()
        }
    );
    assert_eq!(
        parse_osc(b"9;4;1;42"),
        OscCommand::Progress {
            state: ProgressState::Normal,
            value: Some(42)
        }
    );
    assert_eq!(
        parse_osc(b"9;4;1"),
        OscCommand::Progress {
            state: ProgressState::Normal,
            value: Some(0)
        }
    );
    assert_eq!(
        parse_osc(b"9;4;2;250"),
        OscCommand::Progress {
            state: ProgressState::Error,
            value: Some(100)
        }
    );
    assert_eq!(
        parse_osc(b"9;4"),
        OscCommand::Progress {
            state: ProgressState::Clear,
            value: None
        }
    );
    assert_eq!(
        parse_osc(b"9;4;3"),
        OscCommand::Progress {
            state: ProgressState::Indeterminate,
            value: None
        }
    );
    assert_eq!(
        parse_osc(b"9;4;9;1"),
        OscCommand::Unknown(b"9;4;9;1".to_vec())
    );
}

#[test]
fn parse_osc_rejects_non_utf8_and_unknown_commands() {
    assert_eq!(
        parse_osc(b"2;\xff"),
        OscCommand::Unknown(b"2;\xff".to_vec())
    );
    assert_eq!(parse_osc(b"999;x"), OscCommand::Unknown(b"999;x".to_vec()));
    assert_eq!(parse_osc(b""), OscCommand::Unknown(Vec::new()));
}

#[test]
fn grid_and_parser_agree_on_hyperlinks_and_selection_rules() {
    // The grid and `parse_osc` share one hyperlink / OSC 52 validator.
    let mut grid = Scrollback::new(8, 2, 20);
    grid.osc(b"8;id=x;https://example.com/");
    grid.print_ascii(b"a");
    assert_eq!(
        grid.hyperlink_at(0, 0).as_deref(),
        Some("https://example.com/")
    );
    grid.osc(b"8;;bad\x01uri");
    grid.print_ascii(b"b");
    assert!(grid.hyperlink_at(1, 0).is_none());
    grid.osc(b"52;xyz;aGVsbG8=");
    assert!(grid.take_effects().is_empty());
}
