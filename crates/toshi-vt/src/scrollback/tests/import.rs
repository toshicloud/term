use super::*;

#[test]
fn t1_import_ordinary_wrapped_and_unicode() {
    let mut g = Scrollback::new(20, 4, 50);
    let cursor = g.cursor();
    let unicode = "e\u{301}界👩\u{200d}💻";
    let lines = vec![
        HistoryLine {
            text: "hello".into(),
            wrapped: false,
        },
        HistoryLine {
            text: "wrapme".into(),
            wrapped: true,
        },
        HistoryLine {
            text: unicode.into(),
            wrapped: false,
        },
    ];
    match g.import_history_tail(20, &lines) {
        HistoryImport::Imported(rep) => {
            assert_eq!(rep.rows_kept, 3);
            assert_eq!(rep.rows_dropped_oldest, 0);
            assert!(!rep.sanitized);
        }
        other => panic!("expected Imported, got {other:?}"),
    }
    assert_eq!(imported_history_lines(&g, 3), lines);
    assert!(screen_is_spaces(&g), "screen must stay blank");
    assert_eq!(g.cursor(), cursor);
}

#[test]
fn t2_import_sanitizes_controls_without_side_effects() {
    let mut g = Scrollback::new(80, 4, 50);
    g.set_title("keep-title");
    g.osc(b"7;file:///tmp/keep-cwd");
    let cwd = g.cwd().to_string();
    let modes = g.input_modes();
    let cursor = g.cursor();
    let hostile = vec![
        HistoryLine {
            text: "\x1b[2J".into(),
            wrapped: false,
        },
        HistoryLine {
            text: "\x1b]0;evil\x07".into(),
            wrapped: false,
        },
        HistoryLine {
            text: "\x1b]52;c;evil\x07".into(),
            wrapped: false,
        },
        HistoryLine {
            text: "\x1b]7;file:///tmp/evil\x07".into(),
            wrapped: false,
        },
        HistoryLine {
            text: "\x1b[?1049h".into(),
            wrapped: false,
        },
        HistoryLine {
            text: "\u{7f}\u{9b}".into(),
            wrapped: false,
        },
    ];
    match g.import_history_tail(80, &hostile) {
        HistoryImport::Imported(rep) => {
            assert!(rep.sanitized);
            assert_eq!(rep.rows_kept, 6);
        }
        other => panic!("expected Imported, got {other:?}"),
    }
    let got = imported_history_lines(&g, 6);
    assert_eq!(got[0].text, "\u{FFFD}[2J");
    assert_eq!(got[1].text, "\u{FFFD}]0;evil\u{FFFD}");
    assert_eq!(got[2].text, "\u{FFFD}]52;c;evil\u{FFFD}");
    assert_eq!(got[3].text, "\u{FFFD}]7;file:///tmp/evil\u{FFFD}");
    assert_eq!(got[4].text, "\u{FFFD}[?1049h");
    assert_eq!(got[5].text, "\u{FFFD}\u{FFFD}");
    assert_eq!(g.title(), "keep-title");
    assert_eq!(g.cwd(), cwd);
    assert!(!g.in_alt());
    assert_eq!(g.input_modes(), modes);
    assert_eq!(g.cursor(), cursor);
    assert!(g.take_replies().is_empty());
    assert!(g.take_host_events().is_empty());
    assert!(g.take_effects().is_empty());
    assert!(screen_is_spaces(&g));
}

#[test]
fn t3_import_rejects_before_mutation() {
    let mut hist = Scrollback::new(20, 4, 50);
    feed_lines(
        &mut hist,
        &(0..8).map(|i| format!("H{i}")).collect::<Vec<_>>(),
    );
    let before_hist = hist.history_text();
    let before_tail = hist.tail_lines(0, 64, 64 * 1024);
    let reject = hist.import_history_tail(
        20,
        &[HistoryLine {
            text: "nope".into(),
            wrapped: false,
        }],
    );
    assert_eq!(
        reject,
        HistoryImport::Rejected(HistoryImportRejection::NotFresh)
    );
    assert_eq!(hist.history_text(), before_hist);
    assert_eq!(hist.tail_lines(0, 64, 64 * 1024), before_tail);

    let mut dirty = Scrollback::new(20, 4, 50);
    dirty.print_ascii(b"x");
    let before_dirty = dirty.history_text();
    let before_dirty_tail = dirty.tail_lines(0, 64, 64 * 1024);
    assert_eq!(
        dirty.import_history_tail(
            20,
            &[HistoryLine {
                text: "nope".into(),
                wrapped: false,
            }],
        ),
        HistoryImport::Rejected(HistoryImportRejection::NotFresh)
    );
    assert_eq!(dirty.history_text(), before_dirty);
    assert_eq!(dirty.tail_lines(0, 64, 64 * 1024), before_dirty_tail);

    let mut g = Scrollback::new(20, 4, 50);
    let before = (g.history_text(), g.tail_lines(0, 64, 64 * 1024));
    assert_eq!(
        g.import_history_tail(10, &[]),
        HistoryImport::Rejected(HistoryImportRejection::WidthMismatch {
            saved_cols: 10,
            grid_cols: 20,
        })
    );
    assert_eq!((g.history_text(), g.tail_lines(0, 64, 64 * 1024)), before);
    assert_eq!(
        g.import_history_tail(0, &[]),
        HistoryImport::Rejected(HistoryImportRejection::WidthOutOfRange { saved_cols: 0 })
    );
    assert_eq!((g.history_text(), g.tail_lines(0, 64, 64 * 1024)), before);
    assert_eq!(
        g.import_history_tail(501, &[]),
        HistoryImport::Rejected(HistoryImportRejection::WidthOutOfRange { saved_cols: 501 })
    );
    assert_eq!((g.history_text(), g.tail_lines(0, 64, 64 * 1024)), before);

    let too_many: Vec<HistoryLine> = (0..501)
        .map(|i| HistoryLine {
            text: format!("r{i}"),
            wrapped: false,
        })
        .collect();
    assert_eq!(
        g.import_history_tail(20, &too_many),
        HistoryImport::Rejected(HistoryImportRejection::TooManyRows {
            rows: 501,
            max: MAX_IMPORT_HISTORY_ROWS,
        })
    );
    assert_eq!((g.history_text(), g.tail_lines(0, 64, 64 * 1024)), before);

    let huge = HistoryLine {
        text: "a".repeat(MAX_IMPORT_HISTORY_BYTES + 1),
        wrapped: false,
    };
    assert_eq!(
        g.import_history_tail(20, &[huge]),
        HistoryImport::Rejected(HistoryImportRejection::TooManyBytes {
            bytes: MAX_IMPORT_HISTORY_BYTES + 1,
            max: MAX_IMPORT_HISTORY_BYTES,
        })
    );
    assert_eq!((g.history_text(), g.tail_lines(0, 64, 64 * 1024)), before);

    let wide = HistoryLine {
        text: "界".into(),
        wrapped: false,
    };
    let mut narrow = Scrollback::new(1, 4, 50);
    let before_n = (narrow.history_text(), narrow.tail_lines(0, 64, 64 * 1024));
    assert_eq!(
        narrow.import_history_tail(1, &[wide]),
        HistoryImport::Rejected(HistoryImportRejection::RowTooWide {
            index: 0,
            width: 2,
            saved_cols: 1,
        })
    );
    assert_eq!(
        (narrow.history_text(), narrow.tail_lines(0, 64, 64 * 1024)),
        before_n
    );

    let mut partial = Scrollback::new(20, 4, 50);
    let before_partial = (partial.history_text(), partial.tail_lines(0, 64, 64 * 1024));
    let mixed = [
        HistoryLine {
            text: "ok".into(),
            wrapped: false,
        },
        HistoryLine {
            text: "\u{301}a".into(),
            wrapped: false,
        },
    ];
    assert_eq!(
        partial.import_history_tail(20, &mixed),
        HistoryImport::Rejected(HistoryImportRejection::UnrepresentableRow { index: 1 })
    );
    assert_eq!(
        (partial.history_text(), partial.tail_lines(0, 64, 64 * 1024)),
        before_partial
    );

    let mut sidecar = Scrollback::new(20, 4, 50);
    sidecar.print(' ');
    sidecar.print('\u{301}');
    let before_sidecar = (sidecar.history_text(), sidecar.tail_lines(0, 64, 64 * 1024));
    assert_eq!(
        sidecar.import_history_tail(
            20,
            &[HistoryLine {
                text: "nope".into(),
                wrapped: false,
            }],
        ),
        HistoryImport::Rejected(HistoryImportRejection::NotFresh)
    );
    assert_eq!(
        (sidecar.history_text(), sidecar.tail_lines(0, 64, 64 * 1024)),
        before_sidecar
    );
}

#[test]
fn t4_import_respects_history_capacity() {
    let mut g = Scrollback::new(8, 2, 3);
    let lines: Vec<HistoryLine> = (0..5)
        .map(|i| HistoryLine {
            text: format!("r{i}"),
            wrapped: false,
        })
        .collect();
    match g.import_history_tail(8, &lines) {
        HistoryImport::Imported(rep) => {
            assert_eq!(rep.rows_kept, 3);
            assert_eq!(rep.rows_dropped_oldest, 2);
        }
        other => panic!("expected Imported, got {other:?}"),
    }
    assert_eq!(imported_history_lines(&g, 3), lines[2..]);

    let mut empty_cap = Scrollback::new(8, 2, 0);
    match empty_cap.import_history_tail(8, &lines) {
        HistoryImport::Imported(rep) => {
            assert_eq!(rep.rows_kept, 0);
            assert_eq!(rep.rows_dropped_oldest, 5);
        }
        other => panic!("expected Imported, got {other:?}"),
    }
    assert!(imported_history_lines(&empty_cap, 8).is_empty());
    assert!(empty_cap.history.is_empty());
}
