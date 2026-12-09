use super::*;

#[test]
fn fit_within_projects_desired_rects_into_the_grid() {
    let r = |x, y, cols, rows| PaneRect { x, y, cols, rows };
    let max = u16::MAX;
    let cases = [
        (
            "fits unchanged",
            r(2, 3, 10, 5),
            (80, 24),
            Some(r(2, 3, 10, 5)),
        ),
        (
            "fills the grid exactly",
            r(0, 0, 80, 24),
            (80, 24),
            Some(r(0, 0, 80, 24)),
        ),
        (
            "origin shifts left, size kept",
            r(75, 3, 10, 5),
            (80, 24),
            Some(r(70, 3, 10, 5)),
        ),
        (
            "origin shifts up, size kept",
            r(2, 22, 10, 5),
            (80, 24),
            Some(r(2, 19, 10, 5)),
        ),
        (
            "oversized clips to the grid",
            r(5, 5, 200, 100),
            (80, 24),
            Some(r(0, 0, 80, 24)),
        ),
        ("one-cell grid", r(7, 9, 3, 4), (1, 1), Some(r(0, 0, 1, 1))),
        ("zero desired cols", r(0, 0, 0, 5), (80, 24), None),
        ("zero desired rows", r(0, 0, 10, 0), (80, 24), None),
        ("zero grid cols", r(0, 0, 10, 5), (0, 24), None),
        ("zero grid rows", r(0, 0, 10, 5), (80, 0), None),
        (
            "max origin in a max grid",
            r(max, max, 1, 1),
            (max, max),
            Some(r(max - 1, max - 1, 1, 1)),
        ),
        (
            "max size in a max grid",
            r(max, max, max, max),
            (max, max),
            Some(r(0, 0, max, max)),
        ),
        (
            "max everything in a small grid",
            r(max, max, max, max),
            (80, 24),
            Some(r(0, 0, 80, 24)),
        ),
    ];
    for (name, desired, (cols, rows), expected) in cases {
        assert_eq!(desired.fit_within(cols, rows), expected, "{name}");
    }

    // The caller keeps the desired rect: a smaller grid moves and clips
    // it, and projecting the same value into the original grid again
    // restores its original placement.
    let desired = r(60, 18, 20, 6);
    assert_eq!(desired.fit_within(40, 12), Some(r(20, 6, 20, 6)));
    assert_eq!(desired.fit_within(15, 4), Some(r(0, 0, 15, 4)));
    assert_eq!(desired.fit_within(80, 24), Some(desired));
}

#[test]
fn layers_project_full_then_visible_with_offset_and_restore() {
    let t = layers(
        Some(split(
            PaneTree::Stack {
                active: 1,
                members: vec![1, 2],
            },
            PaneTree::leaf(3),
        )),
        vec![fp(4, 60, 20, 30, 10), fp(5, 2, 3, 10, 5)],
    );
    assert!(t.validate().is_ok());
    assert_eq!(t.sessions(), vec![1, 2, 3, 4, 5]);
    assert_eq!(t.visible_sessions(), vec![1, 3, 4, 5]);
    assert_eq!(t.first_session(), 1);

    // Full layout: every tiled member, then floats back to front, each
    // fitted into the area and translated by its origin.
    let area = rect(5, 7, 80, 24);
    let full = t.layout(area);
    assert_eq!(ids(&full), vec![1, 2, 3, 4, 5]);
    assert_eq!(laid_rect(&full, 4), rect(55, 21, 30, 10));
    assert_eq!(laid_rect(&full, 5), rect(7, 10, 10, 5));
    let visible = t.layout_visible(area);
    assert_eq!(ids(&visible), vec![1, 3, 4, 5]);
    assert_eq!(laid_rect(&visible, 4), rect(55, 21, 30, 10));

    // A small area shrinks and shifts; the desired rect is untouched, so
    // the original area restores the exact placement.
    let small = t.layout(rect(0, 0, 20, 8));
    assert_eq!(laid_rect(&small, 4), rect(0, 0, 20, 8));
    assert_eq!(laid_rect(&small, 5), rect(2, 3, 10, 5));
    assert_eq!(t.floating_rect(4), Some(rect(60, 20, 30, 10)));
    assert_eq!(t.layout(area), full);

    // Degenerate areas keep membership with zero-sized rects at the origin.
    for area in [rect(3, 4, 0, 24), rect(u16::MAX - 1, 0, 5, 24)] {
        let laid = t.layout(area);
        assert_eq!(ids(&laid), vec![1, 2, 3, 4, 5]);
        for id in [4, 5] {
            assert_eq!(laid_rect(&laid, id), rect(area.x, area.y, 0, 0));
        }
    }

    let floating_only = layers(None, vec![fp(4, 0, 0, 5, 5), fp(5, 1, 1, 5, 5)]);
    assert!(floating_only.validate().is_ok());
    assert_eq!(floating_only.first_session(), 5);
    assert_eq!(floating_only.visible_sessions(), vec![4, 5]);
    assert_eq!(floating_only.neighbor(4, SplitDir::Vertical, true), None);
}

#[test]
fn float_raise_dock_remove_preserve_ids_order_and_normalize() {
    let r = rect(1, 1, 10, 5);

    // From a plain leaf: the split collapses and the pane floats on top.
    let mut t = PaneTree::leaf(1);
    assert!(t.split_leaf(1, 2, SplitDir::Vertical));
    assert!(t.float_leaf(2, r));
    assert!(matches!(&t, PaneTree::Layers { tiled: Some(tiled), .. }
            if matches!(**tiled, PaneTree::Leaf { session: 1 })));
    assert_eq!(float_ids(&t), vec![2]);
    assert!(t.contains(2) && !t.tiled_contains(2) && t.tiled_contains(1));
    assert_eq!(t.floating_rect(2), Some(r));

    // From a stack member: the two-member stack collapses to a leaf.
    let mut stacked = split(
        PaneTree::Stack {
            active: 1,
            members: vec![1, 2],
        },
        PaneTree::leaf(3),
    );
    assert!(stacked.float_leaf(2, r));
    assert_eq!(stacked.sessions(), vec![1, 3, 2]);
    assert_eq!(stacked.stack_active(1), None);

    // The sole classic leaf becomes a floating-only root.
    let mut sole = PaneTree::leaf(7);
    assert!(sole.float_leaf(7, r));
    assert!(matches!(&sole, PaneTree::Layers { tiled: None, .. }));
    assert_eq!((sole.sessions(), sole.first_session()), (vec![7], 7));

    // Floating the last tiled pane, then re-floating one in place.
    assert!(t.float_leaf(1, rect(5, 5, 20, 10)));
    assert!(matches!(&t, PaneTree::Layers { tiled: None, .. }));
    assert_eq!(float_ids(&t), vec![2, 1]);
    assert!(t.float_leaf(2, rect(0, 0, 4, 4)));
    assert_eq!(float_ids(&t), vec![2, 1], "a rect update does not raise");
    assert_eq!(t.floating_rect(2), Some(rect(0, 0, 4, 4)));
    let before = format!("{t:?}");
    assert!(t.float_leaf(2, rect(0, 0, 4, 4)));
    assert_eq!(
        format!("{t:?}"),
        before,
        "identical request changes nothing"
    );

    // Raise moves only the order; already-top is still true.
    assert!(t.activate(2));
    assert_eq!(float_ids(&t), vec![1, 2]);
    assert!(t.activate(2));
    assert_eq!(float_ids(&t), vec![1, 2]);
    assert_eq!(t.floating_rect(2), Some(rect(0, 0, 4, 4)));

    // Dock with no tiled tree, then beside it; the last dock normalizes.
    assert!(t.dock_leaf(1, None, FocusDir::Right));
    assert!(t.tiled_contains(1));
    assert_eq!(float_ids(&t), vec![2]);
    assert!(t.dock_leaf(2, Some(1), FocusDir::Left));
    assert!(!matches!(t, PaneTree::Layers { .. }));
    assert_eq!(t.sessions(), vec![2, 1], "Left docks before the target");

    // Removal keeps the other floats in order and normalizes.
    let mut t = layers(
        Some(PaneTree::leaf(1)),
        vec![fp(3, 0, 0, 2, 2), fp(4, 0, 0, 2, 2), fp(5, 0, 0, 2, 2)],
    );
    assert!(t.remove_leaf(4));
    assert_eq!(float_ids(&t), vec![3, 5]);
    assert!(t.remove_leaf(1));
    assert!(matches!(&t, PaneTree::Layers { tiled: None, .. }));
    assert!(t.remove_leaf(3));
    assert_eq!(float_ids(&t), vec![5]);
    let before = format!("{t:?}");
    assert!(
        t.remove_leaf(5),
        "the sole float follows the sole-leaf rule"
    );
    assert_eq!(format!("{t:?}"), before);

    let mut t = layers(Some(PaneTree::leaf(1)), vec![fp(2, 0, 0, 2, 2)]);
    assert!(t.remove_leaf(2));
    assert!(matches!(t, PaneTree::Leaf { session: 1 }));
}

#[test]
fn floating_refusals_leave_the_tree_unchanged() {
    let r = rect(0, 0, 4, 4);
    let malformed = [
        (
            "nested layers",
            layers(
                Some(layers(Some(PaneTree::leaf(1)), vec![fp(2, 0, 0, 2, 2)])),
                vec![fp(3, 0, 0, 2, 2)],
            ),
        ),
        (
            "empty floating",
            layers(Some(PaneTree::leaf(1)), Vec::new()),
        ),
        (
            "duplicate id",
            layers(Some(PaneTree::leaf(1)), vec![fp(1, 0, 0, 2, 2)]),
        ),
        (
            "zero desired cols",
            layers(Some(PaneTree::leaf(1)), vec![fp(2, 0, 0, 0, 2)]),
        ),
        (
            "zero desired rows",
            layers(Some(PaneTree::leaf(1)), vec![fp(2, 0, 0, 2, 0)]),
        ),
    ];
    for (label, mut t) in malformed {
        assert!(t.validate().is_err(), "{label}: must be invalid");
        refuses_unchanged(&mut t, label, |t| t.remove_leaf(1));
        refuses_unchanged(&mut t, label, |t| t.activate(2));
        refuses_unchanged(&mut t, label, |t| t.float_leaf(1, r));
        refuses_unchanged(&mut t, label, |t| t.dock_leaf(2, None, FocusDir::Left));
        refuses_unchanged(&mut t, label, |t| t.split_leaf(1, 9, SplitDir::Vertical));
    }

    let mut t = layers(
        Some(split(PaneTree::leaf(1), PaneTree::leaf(3))),
        vec![fp(2, 0, 0, 2, 2), fp(4, 0, 0, 2, 2)],
    );
    assert!(t.validate().is_ok());
    refuses_unchanged(&mut t, "split a float", |t| {
        t.split_leaf(2, 9, SplitDir::Vertical)
    });
    refuses_unchanged(&mut t, "share of a float", |t| t.set_leaf_share(2, 0.3));
    refuses_unchanged(&mut t, "move to a float", |t| {
        t.move_leaf(1, 2, FocusDir::Left)
    });
    refuses_unchanged(&mut t, "move onto itself", |t| {
        t.move_leaf(1, 1, FocusDir::Left)
    });
    refuses_unchanged(&mut t, "move an absent pane", |t| {
        t.move_leaf(99, 1, FocusDir::Left)
    });
    refuses_unchanged(&mut t, "dock a tiled pane", |t| {
        t.dock_leaf(1, Some(3), FocusDir::Left)
    });
    refuses_unchanged(&mut t, "dock to nothing beside tiles", |t| {
        t.dock_leaf(2, None, FocusDir::Left)
    });
    refuses_unchanged(&mut t, "dock onto a float", |t| {
        t.dock_leaf(2, Some(4), FocusDir::Left)
    });
    refuses_unchanged(&mut t, "float with zero size", |t| {
        t.float_leaf(1, rect(0, 0, 0, 5))
    });
    refuses_unchanged(&mut t, "float an absent pane", |t| t.float_leaf(99, r));
    refuses_unchanged(&mut t, "split onto a floating id", |t| {
        t.split_leaf(1, 2, SplitDir::Vertical)
    });
}
