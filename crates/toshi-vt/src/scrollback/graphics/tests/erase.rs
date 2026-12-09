use super::*;

/// F4: huge `a=f` dimensions are rejected against the root bounds first
/// instead of overflowing the byte count.
#[test]
fn frame_with_overflowing_dimensions_is_einval() {
    let mut graphics = GraphicsStore::default();
    animated_root(&mut graphics, 551);
    let bytes = graphics.bytes;
    let blue = STANDARD.encode([0, 0, 255, 255]);
    for keys in [
        "s=4294967295,v=4294967295",
        "s=4294967295,v=1",
        "w=4294967295,h=4294967295",
        "s=1,v=1,x=4294967295",
        "s=1,v=1,y=4294967295",
    ] {
        let frame = format!("Ga=f,i=551,f=32,{keys};{blue}");
        let (reply, _) = graphics.handle_apc(frame.as_bytes(), 0, 0, false);
        assert!(
            reply_text(&reply).contains("EINVAL:invalid frame rectangle"),
            "{keys}"
        );
    }
    assert_eq!(graphics.bytes, bytes);
    assert!(!graphics.animations.contains_key(&551));
}

/// F7: erasing a parent placement cascades to its relative children.
#[test]
fn erase_rect_cascades_to_relative_children() {
    let mut graphics = GraphicsStore::default();
    transmit_rgb(&mut graphics, 't', "i=561", 0, 0, false);
    transmit_rgb(&mut graphics, 't', "i=562", 0, 0, false);
    graphics.handle_apc(b"Ga=p,i=561,p=1,c=1,r=1", 0, 0, false);
    graphics.handle_apc(b"Ga=p,i=561,p=2,P=561,Q=1,V=10,c=1,r=1", 0, 0, false);
    graphics.handle_apc(b"Ga=p,i=562,p=1,P=561,Q=2,H=5,c=1,r=1", 0, 0, false);
    graphics.handle_apc(b"Ga=p,i=562,p=2,c=1,r=1", 0, 20, false);
    assert_eq!(positions(&graphics).len(), 4);
    graphics.erase_rect(false, 0, 0, 0, 0, (8, 16));
    assert_eq!(positions(&graphics), [(562, 2, 0, 20)]);
    assert!(graphics.data.contains_key(&561));
}

/// F7: a `Q=0` child follows the parent placement it was bound to out of
/// an erase instead of re-binding to another placement of that image.
#[test]
fn erase_rect_does_not_rebind_q0_child_to_surviving_placement() {
    let mut graphics = GraphicsStore::default();
    transmit_rgb(&mut graphics, 't', "i=1", 0, 0, false);
    transmit_rgb(&mut graphics, 't', "i=2", 0, 0, false);
    graphics.handle_apc(b"Ga=p,i=1,p=1,c=1,r=1", 0, 0, false);
    graphics.handle_apc(b"Ga=p,i=1,p=2,c=1,r=1", 0, 5, false);
    graphics.handle_apc(b"Ga=p,i=2,p=1,P=1,Q=0,V=1,c=1,r=1", 0, 0, false);
    assert_eq!(
        positions(&graphics),
        [(1, 1, 0, 0), (1, 2, 0, 5), (2, 1, 0, 1)]
    );
    assert!(graphics.erase_rect(false, 0, 0, 0, 0, (8, 16)));
    assert_eq!(positions(&graphics), [(1, 2, 0, 5)]);
}

/// F8: erase tests a relative child at its resolved position, not the
/// stale origin stored before its parent moved.
#[test]
fn erase_rect_hits_relative_children_at_their_resolved_row() {
    let mut graphics = GraphicsStore::default();
    transmit_rgb(&mut graphics, 't', "i=1", 0, 0, false);
    transmit_rgb(&mut graphics, 't', "i=2", 0, 0, false);
    graphics.handle_apc(b"Ga=p,i=1,p=1,c=1,r=1", 0, 0, false);
    graphics.handle_apc(b"Ga=p,i=2,p=1,P=1,Q=1,V=1,c=1,r=1", 0, 0, false);
    graphics.handle_apc(b"Ga=p,i=1,p=1,c=1,r=1", 0, 5, false);
    assert_eq!(positions(&graphics), [(1, 1, 0, 5), (2, 1, 0, 6)]);
    assert!(!graphics.erase_rect(false, 1, 0, 1, 9, (8, 16)));
    assert_eq!(positions(&graphics).len(), 2);
    assert!(graphics.erase_rect(false, 6, 0, 6, 9, (8, 16)));
    assert_eq!(positions(&graphics), [(1, 1, 0, 5)]);
}

/// G5: a rejected relative `a=T` keeps the old image data and every
/// existing placement.
#[test]
fn rejected_relative_transmit_leaves_image_and_placements_intact() {
    let mut graphics = GraphicsStore::default();
    transmit_rgb_t(&mut graphics, "i=571,p=1,c=1,r=1", 2, 3, false);
    transmit_rgb(&mut graphics, 't', "i=572", 0, 0, false);
    graphics.handle_apc(b"Ga=p,i=572,p=1,P=571,Q=1,V=1,c=1,r=1", 0, 0, false);
    let before = positions(&graphics);
    assert_eq!(before.len(), 2);
    let data = graphics.data.get(&571).cloned();
    let bytes = graphics.bytes;
    let green = STANDARD.encode([0, 255, 0, 255]);
    for keys in [
        // Missing parent.
        "p=2,P=999",
        // Parent is a placement of the image being replaced.
        "p=2,P=571,Q=1",
        // Parent descends from the image being replaced.
        "p=2,P=572,Q=1",
    ] {
        let payload = format!("Ga=T,f=32,s=1,v=1,i=571,{keys};{green}");
        let (reply, _) = graphics.handle_apc(payload.as_bytes(), 0, 0, false);
        assert!(reply_text(&reply).contains("ENOPARENT"), "{keys}");
        assert_eq!(positions(&graphics), before, "{keys}");
        assert!(
            graphics
                .data
                .get(&571)
                .zip(data.as_ref())
                .is_some_and(|(now, old)| Arc::ptr_eq(now, old)),
            "{keys}"
        );
        assert_eq!(graphics.bytes, bytes, "{keys}");
    }
    // A cycle through the replacement is rejected the same way.
    let payload = format!("Ga=T,f=32,s=1,v=1,i=571,p=1,P=571,Q=1;{green}");
    let (reply, _) = graphics.handle_apc(payload.as_bytes(), 0, 0, false);
    assert!(reply_text(&reply).contains("EINVAL:placement cannot be its own parent"));
    assert_eq!(positions(&graphics), before);
}
