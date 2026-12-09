use super::*;

#[test]
fn tiled_stack_member_split_and_move_beside_floats() {
    let mut t = layers(
        Some(split(
            PaneTree::Stack {
                active: 1,
                members: vec![1, 2],
            },
            PaneTree::leaf(3),
        )),
        vec![fp(5, 1, 1, 6, 3), fp(6, 2, 2, 6, 3)],
    );
    let floats = |t: &PaneTree| (float_ids(t), t.floating_rect(5), t.floating_rect(6));
    let kept = floats(&t);

    assert!(t.split_leaf(2, 7, SplitDir::Horizontal));
    assert_eq!(rect_of(&t, 1), rect_of(&t, 2), "the whole stack tile split");
    assert!(t.tiled_contains(7));
    assert_eq!(floats(&t), kept);

    assert!(t.move_leaf(2, 3, FocusDir::Right));
    assert_eq!(t.stack_active(2), None, "the member left its stack");
    assert_eq!(floats(&t), kept);

    assert!(t.move_leaf(5, 3, FocusDir::Left));
    assert!(t.tiled_contains(5));
    assert_eq!(float_ids(&t), vec![6]);

    assert!(t.move_leaf(6, 1, FocusDir::Down));
    assert!(!matches!(t, PaneTree::Layers { .. }));
    assert_eq!(sorted_sessions(&t), vec![1, 2, 3, 5, 6, 7]);
    assert!(t.validate().is_ok());
}
