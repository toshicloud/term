use super::*;

#[test]
fn graphemes_keep_text_and_terminal_cell_coordinates() {
    let mut g = Scrollback::new(12, 3, 20);
    let text = "e\u{301}界👩\u{200d}💻!";
    for c in text.chars() {
        g.print(c);
    }
    assert_eq!(g.cursor().col, 6);
    assert!(g.history_text().starts_with(text));
    let mut frame = FrameSnapshot::empty(12, 3);
    g.snapshot_viewport(&mut frame);
    assert_eq!(frame.graphemes.len(), 2);
    assert_eq!(frame.graphemes[0].text.as_ref(), "e\u{301}");
    assert_eq!(frame.graphemes[1].text.as_ref(), "👩\u{200d}💻");
    g.set_selection(Some(SelectionRange {
        start_col: 2,
        start_row: 0,
        end_col: 4,
        end_row: 0,
    }));
    assert_eq!(g.copy_selection().as_deref(), Some("界👩\u{200d}💻"));
    let hit = g.search("界👩\u{200d}💻")[0];
    assert_eq!((hit.col, hit.end_col), (1, 5));
}

#[test]
fn wide_erase_overwrite_and_shifts_never_leave_half_a_character() {
    for operation in *b"XP@Ka" {
        let mut g = Scrollback::new(8, 2, 20);
        for c in "界x".chars() {
            g.print(c);
        }
        g.csi(&[1, 2], &[], b'H'); // continuation cell
        if operation == b'a' {
            g.print_ascii(b"a");
        } else {
            g.csi(&[1], &[], operation);
        }
        let mut frame = FrameSnapshot::empty(8, 2);
        g.snapshot_viewport(&mut frame);
        assert!(
            !g.line_text(0).contains('界'),
            "partial overwrite must clear the whole wide glyph"
        );
        for (i, cell) in frame.cells.iter().enumerate() {
            if cell.attrs.contains(Attr::WIDE_CONT) {
                assert!(i > 0 && frame.cells[i - 1].attrs.contains(Attr::WIDE));
            }
            if cell.attrs.contains(Attr::WIDE) {
                assert!(
                    frame
                        .cells
                        .get(i + 1)
                        .is_some_and(|c| c.attrs.contains(Attr::WIDE_CONT))
                );
            }
        }
    }
}

#[test]
fn soft_wrap_copy_and_search_omit_padding_and_keep_hard_newlines() {
    let mut g = Scrollback::new(4, 4, 20);
    for c in "abc界de".chars() {
        g.print(c);
    }
    g.execute(b'\r');
    g.execute(b'\n');
    g.print_ascii(b"hard");
    assert!(g.history_text().starts_with("abc界de\nhard\n"));
    g.set_selection(Some(SelectionRange {
        start_col: 0,
        start_row: 0,
        end_col: 3,
        end_row: 2,
    }));
    assert_eq!(g.copy_selection().as_deref(), Some("abc界de\nhard"));
    let hit = g.search("c界d")[0];
    assert_eq!(
        (hit.abs_row, hit.col, hit.end_row, hit.end_col),
        (0, 2, 1, 3)
    );
}

#[test]
fn scrolling_into_reflow_tail_preserves_logical_text_and_selection() {
    let mut grid = Scrollback::new(8, 3, 20);
    grid.print_ascii(b"abcdefghijklmno");
    grid.set_selection(Some(SelectionRange {
        start_row: 0,
        start_col: 0,
        end_row: 1,
        end_col: 6,
    }));
    grid.csi(&[1, 2], &[], b'H');
    grid.resize(4, 2);
    grid.print_ascii(b"YYYYYYYY");
    assert_eq!(grid.copy_selection().as_deref(), Some("aYYYYYYYYjklmno"));
    assert_eq!(
        grid.history_text().trim_end_matches('\n'),
        "aYYYYYYYYjklmno"
    );
    assert_eq!(grid.line_text(1), "Yjkl");
    grid.csi(&[2, 1], &[], b'H');
    grid.execute(b'\n');
    assert!(
        !grid.history_text().contains("\n\n"),
        "indexing must not insert blank rows before retained text"
    );
}

#[test]
fn reflow_keeps_colored_padding_out_of_logical_text() {
    let mut grid = Scrollback::new(8, 3, 20);
    grid.csi(&[41], &[], b'm');
    grid.csi(&[2], &[], b'J');
    grid.csi(&[0], &[], b'm');
    grid.print_ascii(b"hi");
    grid.resize(4, 3);
    assert_eq!(grid.history_text().trim_end_matches('\n'), "hi");
    let mut frame = FrameSnapshot::empty(4, 3);
    grid.snapshot_viewport(&mut frame);
    assert_eq!(frame.cell(3, 0).bg, Rgb::from_ansi(1));
    assert_eq!(frame.cell(0, 2).bg, Rgb::from_ansi(1));
}

#[test]
fn reflow_preserves_selection_cursor_and_wrapped_history() {
    let mut g = Scrollback::new(8, 3, 20);
    g.print_ascii(b"abcdefghijklmno");
    g.set_selection(Some(SelectionRange {
        start_col: 0,
        start_row: 0,
        end_col: 6,
        end_row: 1,
    }));
    g.resize(5, 2);
    assert_eq!(g.copy_selection().as_deref(), Some("abcdefghijklmno"));
    assert_eq!((g.cursor.row, g.cursor.col, g.wrap_pending), (1, 4, true));
    assert_eq!(g.history_text().trim_end_matches('\n'), "abcdefghijklmno");
    g.resize(8, 3);
    assert_eq!(g.copy_selection().as_deref(), Some("abcdefghijklmno"));
    assert_eq!((g.cursor.row, g.cursor.col, g.wrap_pending), (1, 7, false));
    g.print_ascii(b"!");
    assert_eq!(g.history_text().trim_end_matches('\n'), "abcdefghijklmno!");
}

#[test]
fn reflow_keeps_an_early_cursor_and_text_below_the_viewport() {
    let mut g = Scrollback::new(8, 3, 20);
    g.print_ascii(b"abcdefghijklmno");
    g.csi(&[1, 2], &[], b'H');
    g.resize(4, 2);
    assert_eq!((g.cursor.row, g.cursor.col), (0, 1));
    assert_eq!(g.history_text().trim_end_matches('\n'), "abcdefghijklmno");
    g.scroll_view(-2);
    let mut frame = FrameSnapshot::empty(4, 2);
    g.snapshot_viewport(&mut frame);
    assert!(!frame.cursor.visible);
    assert_eq!(g.line_text(0), "ijkl");
    g.scroll_to_cursor();
    g.resize(8, 3);
    assert_eq!((g.cursor.row, g.cursor.col), (0, 1));
    g.print_ascii(b"Z");
    assert_eq!(g.history_text().trim_end_matches('\n'), "aZcdefghijklmno");
}

#[test]
fn reflow_wide_clusters_alt_resize_and_retention_limit() {
    let mut g = Scrollback::new(8, 3, 20);
    let text = "e\u{301}界👩\u{200d}💻abc界";
    for c in text.chars() {
        g.print(c);
    }
    for cols in [3, 1, 12, 5] {
        g.resize(cols, 3);
        assert_eq!(g.history_text().trim_end_matches('\n'), text);
    }
    g.csi(&[1049], b"?", b'h');
    g.csi(&[1, 1], &[], b'H');
    g.print_ascii(b"ALTextra");
    g.resize(3, 2);
    assert!(g.line_text(0).starts_with("ALT"));
    assert_eq!(g.line_count(), 2, "alternate screen has no normal history");
    g.csi(&[1049], b"?", b'l');
    assert_eq!(g.history_text().trim_end_matches('\n'), text);
    g.scrollback_limit = 2;
    g.resize(1, 2);
    assert!(g.line_count() <= 4);
    for _ in 0..10 {
        g.print_ascii(b"abcdef");
    }
    assert!(g.line_count() <= 4);
}

#[test]
fn kitty_keyboard_restores_nested_modes_and_main_screen() {
    let mut g = Scrollback::new(10, 3, 100);
    g.csi(&[1], b"=", b'u');
    g.csi(&[1049], b"?", b'h');
    g.csi(&[3], b">", b'u');
    g.csi(&[1], b">", b'u');
    g.csi(&[], b"<", b'u');
    assert_eq!(
        g.kitty_keyboard(),
        3,
        "nested program must restore its caller"
    );
    g.csi(&[], b"<", b'u');
    assert_eq!(g.kitty_keyboard(), 0, "Neovim pop must restore normal keys");
    g.csi(&[1049], b"?", b'l');
    assert_eq!(g.kitty_keyboard(), 1, "main screen has its own mode");

    g.csi(&[0], b"=", b'u');
    assert_eq!(
        g.kitty_keyboard(),
        0,
        "explicit zero must disable enhancements"
    );
    g.csi(&[3], b">", b'u');
    g.csi(&[8, 2], b"=", b'u');
    assert_eq!(g.kitty_keyboard(), 11);
    g.csi(&[2, 3], b"=", b'u');
    assert_eq!(g.kitty_keyboard(), 9);
    g.csi(&[10], b"<", b'u');
    assert_eq!(g.kitty_keyboard(), 0, "stack underflow resets flags");
    g.csi(&[2048], b"?", b'h');
    assert_eq!(
        g.kitty_keyboard(),
        0,
        "resize reporting is not a keyboard mode"
    );
}

#[test]
fn writes_ascii() {
    let mut g = Scrollback::new(10, 3, 100);
    g.print_ascii(b"hi");
    assert_eq!(g.line_text(0).chars().take(2).collect::<String>(), "hi");
    assert_eq!(g.cursor().col, 2);
}

#[test]
fn newline_and_cr() {
    let mut g = Scrollback::new(10, 4, 100);
    g.print_ascii(b"ab");
    g.execute(b'\n');
    g.execute(b'\r');
    g.print_ascii(b"cd");
    assert_eq!(g.line_text(0).chars().take(2).collect::<String>(), "ab");
    assert_eq!(g.line_text(1).chars().take(2).collect::<String>(), "cd");
}

#[test]
fn cup_and_sgr() {
    let mut g = Scrollback::new(20, 5, 100);
    g.csi(&[3, 4], &[], b'H');
    assert_eq!(g.cursor().row, 2);
    assert_eq!(g.cursor().col, 3);
    g.csi(&[31], &[], b'm');
    g.print('X');
    let mut snap = FrameSnapshot::empty(20, 5);
    g.snapshot_viewport(&mut snap);
    let c = snap.cell(3, 2);
    assert_eq!(c.glyph(), 'X');
    assert_eq!(c.fg, ansi_color(1, false));
    assert_eq!(c.fg, Rgb::from_ansi(1));
}

#[test]
fn private_csi_gt_4m_preserves_pen_ordinary_sgr_still_works() {
    let mut g = Scrollback::new(20, 2, 100);
    g.csi(&[4], &[], b'm');
    g.csi(&[4], b">", b'm');
    g.print('A');
    let mut snap = FrameSnapshot::empty(20, 2);
    g.snapshot_viewport(&mut snap);
    assert!(
        snap.cell(0, 0).attrs.contains(Attr::UNDERLINE),
        "CSI > 4 m must not clear an existing underline pen"
    );

    g.csi(&[0], &[], b'm');
    g.csi(&[4], b">", b'm');
    g.print('B');
    g.snapshot_viewport(&mut snap);
    assert!(
        !snap.cell(1, 0).attrs.contains(Attr::UNDERLINE),
        "CSI > 4 m must not set underline"
    );

    g.csi(&[4], &[], b'm');
    g.print('C');
    g.snapshot_viewport(&mut snap);
    assert!(
        snap.cell(2, 0).attrs.contains(Attr::UNDERLINE),
        "ordinary SGR 4 still underlines"
    );
    g.csi(&[24], &[], b'm');
    g.print('D');
    g.snapshot_viewport(&mut snap);
    assert!(
        !snap.cell(3, 0).attrs.contains(Attr::UNDERLINE),
        "ordinary SGR 24 still clears underline"
    );
}

#[test]
fn erase_full_width_line_clears_pending_wrap_without_history() {
    let mut g = Scrollback::new(4, 2, 20);
    g.print_ascii(b"aaaabbbb");
    assert!(g.wrap_pending);
    assert_eq!(g.cursor.row, 1);
    assert_eq!(g.history.len(), 0);
    g.csi(&[], &[], b'K');
    assert!(
        !g.wrap_pending,
        "Ghostty eraseLine clears pending_wrap after a valid mode"
    );
    g.print_ascii(b"Z");
    assert_eq!(g.cursor.row, 1, "next glyph stays on the full row");
    assert_eq!(
        g.history.len(),
        0,
        "EL+print must not archive a history row"
    );
    assert_eq!(g.line_text(1).chars().take(4).collect::<String>(), "bbbZ");
}

#[test]
fn placeholder_three_marks_decode_high_image_id() {
    let mut g = Scrollback::new(20, 4, 100);
    g.apc(b"Ga=t,f=24,s=4,v=2,i=33554474,q=2;/wAAAP8AAAD///8AAP///wD/////AAAA");
    g.apc(b"Ga=p,U=1,i=33554474,c=4,r=2,q=2");
    g.csi(&[38, 5, 42], &[], b'm');
    g.print('\u{10EEEE}');
    g.print('\u{0305}');
    g.print('\u{0305}');
    g.print('\u{030E}');
    let mut snap = FrameSnapshot::empty(20, 4);
    g.snapshot_viewport(&mut snap);
    assert_eq!(snap.cell(0, 0).ch, crate::KITTY_PLACEHOLDER as u32);
    assert!(
        snap.images.iter().any(|im| im.id == 33554474),
        "direct print path must decode high image-id byte"
    );
}

#[test]
fn indexed_256_below_16_is_theme_ansi() {
    let mut g = Scrollback::new(8, 2, 100);
    g.csi(&[38, 5, 1], &[], b'm');
    g.print('R');
    let mut snap = FrameSnapshot::empty(8, 2);
    g.snapshot_viewport(&mut snap);
    assert_eq!(snap.cell(0, 0).fg, Rgb::from_ansi(1));
}

#[test]
fn erase_characters_clears_row_tails_without_shifting_or_moving_cursor() {
    for alternate in [false, true] {
        for (params, count) in [(vec![], 1), (vec![0], 1), (vec![5], 5), (vec![99999], 9)] {
            let mut g = Scrollback::new(12, 2, 100);
            if alternate {
                g.csi(&[1049], b"?", b'h');
            }
            g.csi(&[48, 2, 128, 128, 128], b"", b'm');
            g.print_ascii(b"abcdefghijkl");
            g.csi(&[1, 4], b"", b'H');
            g.csi(&[48, 2, 0, 0, 0], b"", b'm');
            let cursor = g.cursor;
            g.csi(&params, b"", b'X');

            let mut frame = FrameSnapshot::empty(12, 2);
            g.snapshot_viewport(&mut frame);
            assert_eq!(frame.cursor, cursor, "ECH must leave the cursor in place");
            for col in 0..12 {
                let cell = frame.cells[col];
                if (3..3 + count).contains(&col) {
                    assert_eq!(cell.glyph(), ' ');
                    assert_eq!(cell.bg, Rgb::BLACK);
                } else {
                    assert_eq!(cell.glyph(), (b'a' + col as u8) as char);
                    assert_eq!(cell.bg, Rgb::new(128, 128, 128));
                }
            }
        }
    }
}

#[test]
fn erase_display() {
    let mut g = Scrollback::new(8, 2, 10);
    g.print_ascii(b"xxxxxxxx");
    g.csi(&[1, 1], &[], b'H');
    g.csi(&[2], &[], b'J');
    assert!(g.line_text(0).chars().all(|c| c == ' '));
}

#[test]
fn ed3_clears_primary_history_but_not_decsed_or_alt_screen() {
    let fill = |g: &mut Scrollback| {
        for line in [b"one", b"two", b"six", b"ten"] {
            g.print_ascii(line);
            g.execute(b'\r');
            g.execute(b'\n');
        }
        g.print_ascii(b"top");
    };
    let mut g = Scrollback::new(8, 2, 50);
    fill(&mut g);
    assert!(!g.history.is_empty());
    // DECSED ?3J keeps both history and the visible screen.
    g.csi(&[3], b"?", b'J');
    assert!(!g.history.is_empty());
    assert!(g.line_text(1).starts_with("top"));
    // The alternate screen never clobbers primary scrollback, and ED 3 leaves
    // the visible alternate screen alone.
    g.csi(&[1049], b"?", b'h');
    g.csi(&[1, 1], &[], b'H');
    g.print_ascii(b"alt");
    g.csi(&[3], &[], b'J');
    assert!(g.line_text(0).starts_with("alt"));
    g.csi(&[1049], b"?", b'l');
    assert!(!g.history.is_empty());
    fill(&mut g);
    g.scroll_view(1);
    let cursor = (g.cursor.row, g.cursor.col);
    g.csi(&[3], &[], b'J');
    assert_eq!(g.history.len(), 0);
    assert_eq!(g.scroll_offset(), 0);
    assert_eq!((g.cursor.row, g.cursor.col), cursor);
    // ED 3 only erases saved lines: the visible primary screen survives.
    assert!(g.line_text(0).starts_with("ten"));
    assert!(g.line_text(1).starts_with("top"));
    // ...and a pending wrap is not cancelled.
    g.execute(b'\r');
    g.print_ascii(b"abcdefgh");
    assert!(g.wrap_pending);
    g.csi(&[3], &[], b'J');
    assert!(g.wrap_pending);
}

#[test]
fn zalgo_combining_marks_are_capped_per_cell() {
    let mut g = Scrollback::new(8, 2, 10);
    g.csi(&[2027], b"?", b'h');
    g.print('e');
    for _ in 0..50 {
        g.print('\u{301}');
    }
    g.print('x');
    assert_eq!(g.cursor.col, 2);
    let row = g.screen_row(0).expect("row");
    let cluster = row.clusters.get(&0).expect("cluster");
    assert!(cluster.starts_with('e'));
    assert_eq!(cluster.chars().count(), 17, "1 base + 16 combining marks");
    assert!(cluster.len() <= 64);
    assert_eq!(row.cells[1].glyph(), 'x');
    assert!(!row.clusters.contains_key(&1));

    // 4-byte combining marks hit the byte cap before the code point cap.
    let mut g = Scrollback::new(8, 2, 10);
    g.csi(&[2027], b"?", b'h');
    g.print('e');
    for _ in 0..30 {
        g.print('\u{1D167}');
    }
    g.print('x');
    let row = g.screen_row(0).expect("row");
    let cluster = row.clusters.get(&0).expect("cluster");
    assert_eq!(cluster.len(), 61, "1 + 15 * 4 bytes");
    assert_eq!(row.cells[1].glyph(), 'x');
}

#[test]
fn variation_selectors_pick_emoji_or_text_width() {
    let cell = |g: &Scrollback, col: usize| g.screen_row(0).map(|r| r.cells[col]);
    // VS16 widens a text-default emoji base.
    let mut g = Scrollback::new(8, 2, 10);
    g.print('\u{2764}');
    assert_eq!(g.cursor.col, 1);
    g.print('\u{FE0F}');
    assert_eq!(g.cursor.col, 2);
    assert!(cell(&g, 0).is_some_and(|c| c.attrs.contains(Attr::WIDE)));
    assert!(cell(&g, 1).is_some_and(|c| c.attrs.contains(Attr::WIDE_CONT)));
    g.print('x');
    assert_eq!(g.line_text(0).trim_end(), "\u{2764}\u{FE0F}x");
    // VS15 narrows a wide emoji base and drops the WIDE/WIDE_CONT pair.
    let mut g = Scrollback::new(8, 2, 10);
    g.print('\u{231A}');
    assert_eq!(g.cursor.col, 2);
    g.print('\u{FE0E}');
    assert_eq!(g.cursor.col, 1);
    assert!(cell(&g, 0).is_some_and(|c| !c.attrs.contains(Attr::WIDE)));
    assert!(cell(&g, 1).is_some_and(|c| !c.attrs.contains(Attr::WIDE_CONT)));
    assert_eq!(
        g.screen_row(0)
            .and_then(|r| r.clusters.get(&0).cloned())
            .as_deref(),
        Some("\u{231A}\u{FE0E}")
    );
    // VS16 on a non-emoji base keeps its width.
    let mut g = Scrollback::new(8, 2, 10);
    g.print('A');
    g.print('\u{FE0F}');
    assert_eq!(g.cursor.col, 1);
}

#[test]
fn standalone_bases_do_not_form_clusters_and_marks_still_join() {
    let mut g = Scrollback::new(16, 2, 10);
    for c in "日本語 ¡Ωж→😀".chars() {
        g.print(c);
    }
    assert!(g.screen_row(0).is_some_and(|r| r.clusters.is_empty()));
    g.print('e');
    g.print('\u{301}');
    g.print('\u{1F44D}');
    g.print('\u{1F3FD}');
    let clusters: Vec<String> = g
        .screen_row(0)
        .map(|r| r.clusters.values().map(|s| s.to_string()).collect())
        .unwrap_or_default();
    assert_eq!(clusters, ["e\u{301}", "\u{1F44D}\u{1F3FD}"]);
}

#[test]
fn print_utf8_run_matches_per_char_print() {
    let text = "日本 e\u{301} \u{2764}\u{FE0F} \u{1F44D}\u{1F3FD} ¡Ω";
    let run = |g: &mut Scrollback| g.print_utf8_run(text);
    let each = |g: &mut Scrollback| {
        for c in text.chars() {
            g.print(c);
        }
    };
    let render = |g: &Scrollback| {
        (
            g.line_text(0),
            g.line_text(1),
            g.cursor.row,
            g.cursor.col,
            g.wrap_pending,
        )
    };
    for dec_special in [false, true] {
        for insert in [false, true] {
            let mut a = Scrollback::new(12, 3, 10);
            let mut b = Scrollback::new(12, 3, 10);
            for g in [&mut a, &mut b] {
                g.print_ascii(b"..");
                g.csi(&[1], &[], b'G');
                if insert {
                    g.csi(&[4], &[], b'h');
                }
                if dec_special {
                    g.esc(b"(", b'0');
                }
            }
            run(&mut a);
            each(&mut b);
            assert_eq!(render(&a), render(&b), "dec {dec_special} irm {insert}");
        }
    }
}

#[test]
fn scrollback_on_lf() {
    let mut g = Scrollback::new(8, 2, 50);
    g.print_ascii(b"one");
    g.execute(b'\n');
    g.execute(b'\r');
    g.print_ascii(b"two");
    g.execute(b'\n');
    g.execute(b'\r');
    g.print_ascii(b"three");
    assert!(g.line_count() > 2);
    g.scroll_view(1);
    assert_eq!(g.scroll_offset(), 1);
}
