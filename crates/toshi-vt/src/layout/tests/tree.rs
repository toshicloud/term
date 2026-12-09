use super::*;

#[test]
fn remove_nested_leaf_keeps_cousins() {
    let mut t = PaneTree::leaf(1);
    assert!(t.split_leaf(1, 2, SplitDir::Vertical));
    assert!(t.split_leaf(1, 3, SplitDir::Vertical));
    assert_eq!(t.sessions().len(), 3);
    assert!(t.remove_leaf(3));
    let left: Vec<u32> = t.sessions();
    assert_eq!(left.len(), 2);
    assert!(left.contains(&1) && left.contains(&2));
}

#[test]
fn swap_pane_next_and_prev_wrap_in_dfs_order() {
    let mut t = three_pane_tree();
    assert!(t.swap_pane(1, true));
    assert_eq!(t.sessions(), vec![2, 1, 3]);
    assert!(t.swap_pane(3, true), "wraps to the first tile");
    assert_eq!(t.sessions(), vec![3, 1, 2]);
    assert!(t.swap_pane(3, false), "previous wraps to the last tile");
    assert_eq!(t.sessions(), vec![2, 1, 3]);
    assert!(t.validate().is_ok());
}

#[test]
fn swap_pane_refuses_missing_single_and_float() {
    let mut single = PaneTree::leaf(1);
    assert!(!single.swap_pane(1, true));
    let mut t = three_pane_tree();
    assert!(!t.swap_pane(9, true));
    assert_eq!(t.sessions(), vec![1, 2, 3]);
    let mut layered = PaneTree::Layers {
        tiled: Some(Box::new(three_pane_tree())),
        floating: vec![FloatingPane {
            session: 5,
            rect: PaneRect {
                x: 1,
                y: 1,
                cols: 4,
                rows: 4,
            },
        }],
    };
    assert!(!layered.swap_pane(5, true));
    assert!(layered.swap_pane(1, true));
    assert_eq!(layered.sessions(), vec![2, 1, 3, 5]);
}

#[test]
fn swap_pane_moves_a_whole_stack_tile() {
    let mut t = PaneTree::Split {
        dir: SplitDir::Vertical,
        ratio: 0.5,
        first: Box::new(PaneTree::Stack {
            active: 1,
            members: vec![1, 2],
        }),
        second: Box::new(PaneTree::leaf(3)),
    };
    assert!(t.swap_pane(2, true));
    assert_eq!(t.sessions(), vec![3, 1, 2]);
    assert_eq!(t.stack_active(1), Some(1));
    assert!(t.validate().is_ok());
}

#[test]
fn rotate_leaves_cycles_clockwise_and_keeps_shape() {
    let mut t = three_pane_tree();
    assert!(t.rotate_leaves());
    assert_eq!(t.sessions(), vec![3, 1, 2]);
    assert!(t.rotate_leaves());
    assert_eq!(t.sessions(), vec![2, 3, 1]);
    assert!(t.rotate_leaves());
    assert_eq!(t.sessions(), vec![1, 2, 3]);
    assert!(!PaneTree::leaf(1).rotate_leaves());
}

#[test]
fn equalize_sets_ratio_to_leaf_share_and_reports_change() {
    let mut t = three_pane_tree();
    assert!(t.set_leaf_share(1, 0.8));
    assert!(t.equalize());
    match &t {
        PaneTree::Split { ratio, second, .. } => {
            assert!((*ratio - 1.0 / 3.0).abs() < 1e-6);
            match second.as_ref() {
                PaneTree::Split { ratio, .. } => assert!((*ratio - 0.5).abs() < 1e-6),
                other => panic!("expected nested split, got {other:?}"),
            }
        }
        other => panic!("expected split, got {other:?}"),
    }
    assert!(!t.equalize(), "already equal");
    assert!(!PaneTree::leaf(1).equalize());
}

#[test]
fn move_leaf_places_source_on_each_side() {
    for (side, left, up) in [
        (FocusDir::Left, Some(true), None),
        (FocusDir::Right, Some(false), None),
        (FocusDir::Up, None, Some(true)),
        (FocusDir::Down, None, Some(false)),
    ] {
        let mut t = PaneTree::leaf(1);
        assert!(t.split_leaf(1, 2, SplitDir::Vertical));
        assert!(t.split_leaf(2, 3, SplitDir::Horizontal));
        assert!(t.move_leaf(3, 1, side), "{side:?} move succeeds");
        let source = rect_of(&t, 3);
        let target = rect_of(&t, 1);
        if let Some(left) = left {
            assert_eq!(source.x < target.x, left, "{side:?}");
        }
        if let Some(up) = up {
            assert_eq!(source.y < target.y, up, "{side:?}");
        }
        assert_eq!(sorted_sessions(&t), vec![1, 2, 3], "{side:?}");
    }
}

#[test]
fn move_leaf_collapses_only_the_vacated_parent() {
    let mut t = PaneTree::leaf(1);
    assert!(t.split_leaf(1, 2, SplitDir::Vertical));
    assert!(t.split_leaf(2, 3, SplitDir::Horizontal));
    assert!(t.split_leaf(3, 4, SplitDir::Vertical));
    let cousin_before = rect_of(&t, 2);
    assert!(t.move_leaf(3, 1, FocusDir::Left));
    assert_eq!(sorted_sessions(&t), vec![1, 2, 3, 4]);
    assert_eq!(rect_of(&t, 2), cousin_before, "cousin keeps its rect");
    let source = rect_of(&t, 3);
    let target = rect_of(&t, 1);
    assert!(source.x < target.x, "source placed left of target");
    assert_eq!(source.y, target.y);
    assert_eq!(source.rows, target.rows);
    assert!(source.cols.abs_diff(target.cols) <= 1, "50/50 split");

    let mut adjacent = PaneTree::leaf(1);
    assert!(adjacent.split_leaf(1, 2, SplitDir::Vertical));
    assert!(adjacent.set_leaf_share(1, 0.7));
    assert!(adjacent.move_leaf(1, 2, FocusDir::Left));
    let laid = adjacent.layout(test_area());
    assert_eq!(laid.len(), 2);
    assert_eq!(laid[0].0, 1);
    assert_eq!(laid[1].0, 2);
    assert!(laid[0].1.cols.abs_diff(laid[1].1.cols) <= 1, "{laid:?}");
}

#[test]
fn move_leaf_refusals_leave_the_tree_unchanged() {
    let mut t = PaneTree::leaf(1);
    assert!(t.split_leaf(1, 2, SplitDir::Vertical));
    assert!(t.split_leaf(2, 3, SplitDir::Horizontal));
    let before = format!("{t:?}");
    for (source, target, side) in [
        (1, 1, FocusDir::Left),
        (9, 1, FocusDir::Left),
        (1, 9, FocusDir::Right),
    ] {
        assert!(!t.move_leaf(source, target, side), "{source}->{target}");
        assert_eq!(format!("{t:?}"), before, "{source}->{target} unchanged");
    }

    let mut duplicated = PaneTree::Split {
        dir: SplitDir::Vertical,
        ratio: 0.5,
        first: Box::new(PaneTree::Leaf { session: 1 }),
        second: Box::new(PaneTree::Split {
            dir: SplitDir::Horizontal,
            ratio: 0.5,
            first: Box::new(PaneTree::Leaf { session: 1 }),
            second: Box::new(PaneTree::Leaf { session: 2 }),
        }),
    };
    let duplicate_before = format!("{duplicated:?}");
    assert!(!duplicated.move_leaf(2, 1, FocusDir::Left));
    assert!(!duplicated.move_leaf(1, 2, FocusDir::Down));
    assert_eq!(format!("{duplicated:?}"), duplicate_before);

    assert!(t.move_leaf(3, 1, FocusDir::Left), "valid move still works");
    assert_ne!(format!("{t:?}"), before);
    assert_eq!(sorted_sessions(&t), vec![1, 2, 3]);
}
