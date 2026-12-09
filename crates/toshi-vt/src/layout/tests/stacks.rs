use super::*;

#[test]
fn stack_tiles_share_full_geometry_visible_projection_only_active() {
    let mut t = PaneTree::Split {
        dir: SplitDir::Vertical,
        ratio: 0.5,
        first: Box::new(PaneTree::Leaf { session: 1 }),
        second: Box::new(PaneTree::Stack {
            active: 2,
            members: vec![2, 3],
        }),
    };
    assert!(t.validate().is_ok());
    assert_eq!(t.sessions(), vec![1, 2, 3]);
    assert_eq!(t.visible_sessions(), vec![1, 2]);
    let full = t.layout(test_area());
    assert_eq!(full.len(), 3, "every member gets a tile: {full:?}");
    let stack_tile = rect_of(&t, 2);
    assert_eq!(rect_of(&t, 3), stack_tile, "members share one tile");
    assert!(stack_tile.x > rect_of(&t, 1).x, "stack in the second half");
    assert_eq!(
        t.layout_visible(test_area()),
        vec![(1, rect_of(&t, 1)), (2, stack_tile)],
        "visible projection keeps the full-layout rects"
    );
    assert!(t.activate(3), "retained member activates");
    assert_eq!(t.visible_sessions(), vec![1, 3]);
    assert_eq!(
        t.layout_visible(test_area()),
        vec![(1, rect_of(&t, 1)), (3, stack_tile)],
        "the newly active member takes the tile"
    );
}

#[test]
fn stack_activation_and_removal_preserve_member_order() {
    let mut t = PaneTree::Stack {
        active: 1,
        members: vec![1, 2, 3],
    };
    assert_eq!(t.first_session(), 1, "entered at the active member");
    assert!(!t.activate(9), "non-member does not activate");
    assert!(t.activate(2));
    assert_eq!(t.stack_active(3), Some(2));
    assert_eq!(t.first_session(), 2, "navigation targets the active member");

    // Removing a non-active member preserves order and the active member.
    assert!(t.remove_leaf(1));
    assert_eq!(t.sessions(), vec![2, 3]);
    assert_eq!(t.first_session(), 2);

    // Removing the active member activates the following one...
    let mut following = PaneTree::Stack {
        active: 2,
        members: vec![2, 3, 4],
    };
    assert!(following.remove_leaf(2));
    assert_eq!(following.sessions(), vec![3, 4]);
    assert_eq!(following.first_session(), 3, "following becomes active");

    // ...wrapping to the first when the last member was active.
    let mut wrapping = PaneTree::Stack {
        active: 4,
        members: vec![2, 3, 4],
    };
    assert!(wrapping.remove_leaf(4));
    assert_eq!(wrapping.first_session(), 2, "wrap to the first member");
    assert_eq!(wrapping.sessions(), vec![2, 3]);

    // A valid two-member stack collapses to the surviving leaf.
    let mut pair = PaneTree::Stack {
        active: 7,
        members: vec![7, 8],
    };
    assert!(pair.remove_leaf(7));
    assert!(
        matches!(&pair, PaneTree::Leaf { session: 8 }),
        "collapses: {pair:?}"
    );
    assert_eq!(pair.sessions(), vec![8]);
    assert_eq!(pair.stack_active(8), None);
}

#[test]
fn stack_member_split_move_and_navigation() {
    let mut t = PaneTree::Split {
        dir: SplitDir::Vertical,
        ratio: 0.5,
        first: Box::new(PaneTree::Leaf { session: 9 }),
        second: Box::new(PaneTree::Stack {
            active: 1,
            members: vec![1, 2],
        }),
    };
    assert_eq!(
        t.neighbor(9, SplitDir::Vertical, true),
        Some(1),
        "navigation enters a stack at its active member"
    );
    assert!(t.activate(2));
    assert_eq!(t.neighbor(9, SplitDir::Vertical, true), Some(2));
    assert_eq!(t.neighbor(2, SplitDir::Vertical, false), Some(9));

    // Splitting a member splits the whole stack tile; the stack survives.
    let tile_before = rect_of(&t, 1);
    assert!(t.split_leaf(2, 10, SplitDir::Horizontal));
    assert_eq!(sorted_sessions(&t), vec![1, 2, 9, 10]);
    assert_eq!(t.stack_active(1), Some(2), "active member survives");
    assert_eq!(rect_of(&t, 1), rect_of(&t, 2), "members still share a tile");
    assert_eq!(t.visible_sessions(), vec![9, 2, 10]);
    let top = rect_of(&t, 1);
    let bottom = rect_of(&t, 10);
    assert_eq!(top.x, tile_before.x);
    assert_eq!(top.cols, tile_before.cols);
    assert_eq!(top.y, tile_before.y);
    assert_eq!(bottom.x, tile_before.x);
    assert_eq!(bottom.cols, tile_before.cols);
    assert_eq!(bottom.y, top.y + top.rows + 1, "new pane beside the tile");
    assert_eq!(bottom.y + bottom.rows, tile_before.y + tile_before.rows);

    // Moving a member releases it from the stack and places it beside the
    // target's tile; the remaining members keep the stack tile.
    let mut t = PaneTree::Split {
        dir: SplitDir::Vertical,
        ratio: 0.5,
        first: Box::new(PaneTree::Stack {
            active: 1,
            members: vec![1, 2, 3],
        }),
        second: Box::new(PaneTree::Leaf { session: 4 }),
    };
    let stack_tile = rect_of(&t, 2);
    let target_tile = rect_of(&t, 4);
    assert!(t.move_leaf(3, 4, FocusDir::Down));
    assert_eq!(sorted_sessions(&t), vec![1, 2, 3, 4]);
    assert_eq!(
        t.stack_active(1),
        Some(1),
        "remaining members keep the stack"
    );
    assert_eq!(t.stack_active(3), None, "the moved pane is unstacked");
    assert_eq!(
        rect_of(&t, 1),
        stack_tile,
        "remaining members keep the tile"
    );
    assert_eq!(rect_of(&t, 2), stack_tile);
    assert_eq!(t.visible_sessions(), vec![1, 4, 3]);
    let moved = rect_of(&t, 3);
    let target = rect_of(&t, 4);
    assert_eq!(moved.x, target.x);
    assert_eq!(moved.cols, target.cols);
    assert_eq!(target.y, target_tile.y);
    assert!(moved.y > target.y, "moved pane lands below its target");
    assert!(
        target_tile.contains(moved.x, moved.y),
        "inside the target tile"
    );
    assert!(target_tile.contains(moved.x + moved.cols - 1, moved.y + moved.rows - 1));
}

#[test]
fn malformed_stacks_refuse_mutations_unchanged() {
    // A singleton stack is malformed. Removing its only member used to
    // remove it, then index `members[index % members.len()]` at zero.
    let mut singleton = PaneTree::Split {
        dir: SplitDir::Vertical,
        ratio: 0.5,
        first: Box::new(PaneTree::Stack {
            active: 1,
            members: vec![1],
        }),
        second: Box::new(PaneTree::Leaf { session: 5 }),
    };
    assert!(singleton.validate().is_err());
    refuses_unchanged(&mut singleton, "singleton remove_leaf", |t| {
        t.remove_leaf(1)
    });
    refuses_unchanged(&mut singleton, "singleton activate", |t| t.activate(1));
    refuses_unchanged(&mut singleton, "singleton split_leaf", |t| {
        t.split_leaf(1, 9, SplitDir::Horizontal)
    });
    refuses_unchanged(&mut singleton, "singleton set_leaf_share", |t| {
        t.set_leaf_share(1, 0.3)
    });
    refuses_unchanged(&mut singleton, "singleton move_leaf", |t| {
        t.move_leaf(1, 5, FocusDir::Right)
    });
    // Read-only projections still work on the malformed tree.
    assert_eq!(singleton.sessions(), vec![1, 5]);
    assert_eq!(singleton.layout(test_area()).len(), 2);

    // No members at all.
    let mut empty = PaneTree::Split {
        dir: SplitDir::Vertical,
        ratio: 0.5,
        first: Box::new(PaneTree::Stack {
            active: 1,
            members: Vec::new(),
        }),
        second: Box::new(PaneTree::Leaf { session: 5 }),
    };
    refuses_unchanged(&mut empty, "empty-stack activate", |t| t.activate(1));
    refuses_unchanged(&mut empty, "empty-stack remove_leaf", |t| t.remove_leaf(1));
    refuses_unchanged(&mut empty, "empty-stack split_leaf", |t| {
        t.split_leaf(5, 9, SplitDir::Horizontal)
    });
    refuses_unchanged(&mut empty, "empty-stack set_leaf_share", |t| {
        t.set_leaf_share(5, 0.3)
    });
    refuses_unchanged(&mut empty, "empty-stack move_leaf", |t| {
        t.move_leaf(5, 1, FocusDir::Left)
    });

    // An active member outside the stack.
    let mut stray = PaneTree::Split {
        dir: SplitDir::Vertical,
        ratio: 0.5,
        first: Box::new(PaneTree::Stack {
            active: 9,
            members: vec![1, 2],
        }),
        second: Box::new(PaneTree::Leaf { session: 5 }),
    };
    refuses_unchanged(&mut stray, "stray-active activate", |t| t.activate(1));
    refuses_unchanged(&mut stray, "stray-active remove_leaf", |t| t.remove_leaf(2));
    refuses_unchanged(&mut stray, "stray-active split_leaf", |t| {
        t.split_leaf(1, 9, SplitDir::Horizontal)
    });
    refuses_unchanged(&mut stray, "stray-active set_leaf_share", |t| {
        t.set_leaf_share(1, 0.3)
    });
    refuses_unchanged(&mut stray, "stray-active move_leaf", |t| {
        t.move_leaf(1, 5, FocusDir::Right)
    });

    // The same pane twice inside one stack.
    let mut duplicate_member = PaneTree::Split {
        dir: SplitDir::Vertical,
        ratio: 0.5,
        first: Box::new(PaneTree::Stack {
            active: 1,
            members: vec![1, 1],
        }),
        second: Box::new(PaneTree::Leaf { session: 5 }),
    };
    refuses_unchanged(&mut duplicate_member, "duplicate-member activate", |t| {
        t.activate(1)
    });
    refuses_unchanged(&mut duplicate_member, "duplicate-member remove_leaf", |t| {
        t.remove_leaf(1)
    });
    refuses_unchanged(&mut duplicate_member, "duplicate-member split_leaf", |t| {
        t.split_leaf(1, 9, SplitDir::Horizontal)
    });
    refuses_unchanged(&mut duplicate_member, "duplicate-member move_leaf", |t| {
        t.move_leaf(1, 5, FocusDir::Right)
    });

    // The same pane twice across the tree.
    let mut duplicate_tree = PaneTree::Split {
        dir: SplitDir::Vertical,
        ratio: 0.5,
        first: Box::new(PaneTree::Stack {
            active: 1,
            members: vec![1, 2],
        }),
        second: Box::new(PaneTree::Leaf { session: 2 }),
    };
    refuses_unchanged(&mut duplicate_tree, "duplicate-tree activate", |t| {
        t.activate(1)
    });
    refuses_unchanged(&mut duplicate_tree, "duplicate-tree remove_leaf", |t| {
        t.remove_leaf(2)
    });
    refuses_unchanged(&mut duplicate_tree, "duplicate-tree split_leaf", |t| {
        t.split_leaf(1, 9, SplitDir::Horizontal)
    });
    refuses_unchanged(&mut duplicate_tree, "duplicate-tree set_leaf_share", |t| {
        t.set_leaf_share(1, 0.3)
    });
    refuses_unchanged(&mut duplicate_tree, "duplicate-tree move_leaf", |t| {
        t.move_leaf(1, 2, FocusDir::Left)
    });
}

#[test]
fn split_insertion_refuses_duplicate_pane_ids_unchanged() {
    let mut t = PaneTree::leaf(1);
    assert!(t.split_leaf(1, 2, SplitDir::Vertical));
    refuses_unchanged(&mut t, "split onto existing sibling", |t| {
        t.split_leaf(1, 2, SplitDir::Vertical)
    });
    refuses_unchanged(&mut t, "split onto itself", |t| {
        t.split_leaf(1, 1, SplitDir::Vertical)
    });

    let mut stacked = PaneTree::Split {
        dir: SplitDir::Vertical,
        ratio: 0.5,
        first: Box::new(PaneTree::Stack {
            active: 1,
            members: vec![1, 2],
        }),
        second: Box::new(PaneTree::Leaf { session: 3 }),
    };
    refuses_unchanged(&mut stacked, "split onto a stack member", |t| {
        t.split_leaf(1, 2, SplitDir::Horizontal)
    });
    refuses_unchanged(&mut stacked, "split onto a sibling", |t| {
        t.split_leaf(1, 3, SplitDir::Horizontal)
    });
    assert!(
        stacked.split_leaf(2, 4, SplitDir::Horizontal),
        "a fresh id still splits the stack tile"
    );
    assert_eq!(sorted_sessions(&stacked), vec![1, 2, 3, 4]);
    assert_eq!(stacked.stack_active(1), Some(1), "stack survives the split");
    assert_eq!(rect_of(&stacked, 1), rect_of(&stacked, 2));
}
