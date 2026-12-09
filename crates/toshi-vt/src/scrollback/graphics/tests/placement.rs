use super::*;

#[test]
fn kitty_z_signed_placement_state_invalid_leaves_store() {
    let mut graphics = GraphicsStore::default();
    let (reply, _) = transmit_rgb_t(&mut graphics, "i=200,p=1", 0, 0, false);
    assert_eq!(reply, [ok_reply(200, 1)]);
    let images = graphics.snapshot(0, 10, false, (8, 16));
    assert_eq!(images.len(), 1);
    assert_eq!(images[0].z, 0);
    assert_eq!(images[0].z_band(), crate::ImageZBand::AboveText);
    let data = images[0].data.clone();

    graphics.handle_apc(b"Ga=p,i=200,p=2,z=-1,C=1", 1, 0, false);
    graphics.handle_apc(b"Ga=p,i=200,p=3,z=-1073741825,C=1", 2, 0, false);
    graphics.handle_apc(b"Ga=p,i=200,p=4,z=3,C=1", 3, 0, false);
    let images = graphics.snapshot(0, 10, false, (8, 16));
    assert_eq!(images.len(), 4);
    let by_p = |p| {
        images
            .iter()
            .find(|img| img.placement_id == p)
            .expect("placement")
    };
    assert_eq!(by_p(1).z, 0);
    assert_eq!(by_p(2).z, -1);
    assert_eq!(by_p(2).z_band(), crate::ImageZBand::BelowText);
    assert_eq!(by_p(3).z, -1_073_741_825);
    assert_eq!(by_p(3).z_band(), crate::ImageZBand::BelowBackground);
    assert_eq!(by_p(4).z, 3);
    assert!(Arc::ptr_eq(&by_p(2).data, &data));
    assert_eq!(
        crate::image_z_order(&images)
            .into_iter()
            .map(|i| images[i].placement_id)
            .collect::<Vec<_>>(),
        vec![3, 2, 1, 4]
    );

    let before = graphics.snapshot(0, 10, false, (8, 16)).len();
    for keys in [
        "Ga=p,i=200,z=garbage",
        "Ga=p,i=200,z=",
        "Ga=p,i=200,z=2147483648",
        "Ga=p,i=200,z=-2147483649",
        "Ga=p,i=200,z=1.5",
    ] {
        let (reply, advance) = graphics.handle_apc(keys.as_bytes(), 0, 1, false);
        assert!(
            String::from_utf8_lossy(&reply[0]).contains("EINVAL:invalid z"),
            "{keys}: {}",
            String::from_utf8_lossy(&reply[0])
        );
        assert!(advance.is_none());
    }
    assert_eq!(graphics.snapshot(0, 10, false, (8, 16)).len(), before);
    assert!(Arc::ptr_eq(
        &graphics.snapshot(0, 10, false, (8, 16))[0].data,
        &data
    ));

    let (reply, _) = graphics.handle_apc(
        b"Ga=T,f=24,s=4,v=2,i=201,p=9,z=-5,m=1,C=1;/wAA",
        4,
        1,
        false,
    );
    assert!(reply.is_empty());
    let (reply, _) = graphics.handle_apc(
        b"Ga=T,i=201,z=9,m=0;AP8AAAD///8AAP///wD/////AAAA",
        4,
        1,
        false,
    );
    assert_eq!(reply, [ok_reply(201, 9)]);
    let chunked = graphics
        .snapshot(0, 10, false, (8, 16))
        .into_iter()
        .find(|img| img.id == 201)
        .expect("chunked");
    assert_eq!(
        chunked.z, -5,
        "later-chunk z must not replace first-chunk z"
    );

    let (reply, _) = graphics.handle_apc(b"Ga=T,f=24,s=4,v=2,i=202,z=-2,m=1;/wAA", 0, 2, false);
    assert!(reply.is_empty());
    let (reply, advance) = graphics.handle_apc(b"Ga=T,i=202,z=nope,m=0;AA==", 0, 2, false);
    assert!(String::from_utf8_lossy(&reply[0]).contains("EINVAL:invalid z"));
    assert!(advance.is_none());
    assert!(
        String::from_utf8_lossy(&graphics.handle_apc(b"Ga=p,i=202", 0, 0, false).0[0])
            .contains("ENOENT")
    );
    assert!(
        graphics
            .snapshot(0, 10, false, (8, 16))
            .iter()
            .any(|img| img.id == 200)
    );

    let (reply, _) = transmit_rgb(&mut graphics, 'T', "i=203,z=-2147483648", 0, 0, true);
    assert_eq!(reply, [ok_reply(203, 0)]);
    let alt = graphics.snapshot(0, 5, true, (8, 16));
    assert_eq!(alt.len(), 1);
    assert_eq!(alt[0].z, i32::MIN);
    assert_eq!(alt[0].z_band(), crate::ImageZBand::BelowBackground);
    assert!(
        graphics
            .snapshot(0, 5, false, (8, 16))
            .iter()
            .all(|img| img.id != 203)
    );

    graphics.handle_apc(b"Ga=d,d=i,i=200,p=1", 0, 0, false);
    assert!(
        !graphics
            .snapshot(0, 10, false, (8, 16))
            .iter()
            .any(|img| img.id == 200 && img.placement_id == 1)
    );
}

#[test]
fn relative_placements_resolve_nested_offsets_and_follow_parent() {
    let mut graphics = GraphicsStore::default();
    transmit_rgb(&mut graphics, 't', "i=301", 0, 0, false);
    graphics.handle_apc(b"Ga=p,i=301,p=1,c=1,r=1", 2, 3, false);
    let (reply, advance) =
        graphics.handle_apc(b"Ga=p,i=301,p=2,P=301,Q=1,H=3,V=1,c=1,r=1", 0, 0, false);
    assert_eq!(reply, [ok_reply(301, 2)]);
    assert!(
        advance.is_none(),
        "relative placements never move the cursor"
    );
    graphics.handle_apc(b"Ga=p,i=301,p=3,P=301,Q=2,H=-1,V=2,c=1,r=1", 0, 0, false);
    assert_eq!(
        positions(&graphics),
        [(301, 1, 2, 3), (301, 2, 5, 4), (301, 3, 4, 6)]
    );
    // Re-placing the parent moves every descendant with it.
    graphics.handle_apc(b"Ga=p,i=301,p=1,c=1,r=1", 10, 0, false);
    assert_eq!(
        positions(&graphics),
        [(301, 1, 10, 0), (301, 2, 13, 1), (301, 3, 12, 3)]
    );
    // a=T with a parent on another image.
    let (reply, advance) = transmit_rgb_t(
        &mut graphics,
        "i=302,p=7,P=301,Q=3,H=1,V=1,c=1,r=1",
        0,
        0,
        false,
    );
    assert_eq!(reply, [ok_reply(302, 7)]);
    assert!(advance.is_none());
    assert!(positions(&graphics).contains(&(302, 7, 13, 4)));
}

#[test]
fn relative_placement_cycles_self_parent_and_missing_parent_rejected() {
    let mut graphics = GraphicsStore::default();
    transmit_rgb(&mut graphics, 't', "i=311", 0, 0, false);
    graphics.handle_apc(b"Ga=p,i=311,p=1", 1, 1, false);
    graphics.handle_apc(b"Ga=p,i=311,p=2,P=311,Q=1,H=1", 0, 0, false);
    graphics.handle_apc(b"Ga=p,i=311,p=3,P=311,Q=2,H=1", 0, 0, false);
    let before = positions(&graphics);
    let (reply, _) = graphics.handle_apc(b"Ga=p,i=311,p=1,P=311,Q=3", 0, 0, false);
    assert!(reply_text(&reply).contains("EINVAL:parent placement cycle"));
    let (reply, _) = graphics.handle_apc(b"Ga=p,i=311,p=4,P=311,Q=4", 0, 0, false);
    assert!(reply_text(&reply).contains("EINVAL:placement cannot be its own parent"));
    let (reply, _) = graphics.handle_apc(b"Ga=p,i=311,p=5,P=999,Q=1", 0, 0, false);
    assert!(reply_text(&reply).contains("ENOPARENT"));
    let (reply, _) = graphics.handle_apc(b"Ga=p,i=311,p=6,P=311,Q=1,H=x", 0, 0, false);
    assert!(reply_text(&reply).contains("EINVAL:invalid parent offset"));
    assert_eq!(positions(&graphics), before);

    // Depth cap: 16 links accepted, the 17th rejected.
    let mut graphics = GraphicsStore::default();
    transmit_rgb(&mut graphics, 't', "i=312", 0, 0, false);
    graphics.handle_apc(b"Ga=p,i=312,p=1", 0, 0, false);
    for p in 2..=17 {
        let keys = format!("Ga=p,i=312,p={p},P=312,Q={},H=1", p - 1);
        let (reply, _) = graphics.handle_apc(keys.as_bytes(), 0, 0, false);
        assert_eq!(reply, [ok_reply(312, p)]);
    }
    let (reply, _) = graphics.handle_apc(b"Ga=p,i=312,p=18,P=312,Q=17,H=1", 0, 0, false);
    assert!(reply_text(&reply).contains("EINVAL:parent chain too deep"));
    assert!(positions(&graphics).contains(&(312, 17, 16, 0)));
}

#[test]
fn deleting_parent_cascades_to_relative_children() {
    let mut graphics = GraphicsStore::default();
    transmit_rgb(&mut graphics, 't', "i=321", 0, 0, false);
    transmit_rgb(&mut graphics, 't', "i=322", 0, 0, false);
    graphics.handle_apc(b"Ga=p,i=321,p=1", 0, 0, false);
    graphics.handle_apc(b"Ga=p,i=321,p=2,P=321,Q=1,V=1", 0, 0, false);
    graphics.handle_apc(b"Ga=p,i=322,p=1,P=321,Q=2,V=1", 0, 0, false);
    graphics.handle_apc(b"Ga=p,i=322,p=2", 5, 5, false);
    assert_eq!(positions(&graphics).len(), 4);
    graphics.handle_apc(b"Ga=d,d=I,i=321,p=1", 0, 0, false);
    assert_eq!(positions(&graphics), [(322, 2, 5, 5)]);
    assert!(!graphics.data.contains_key(&321));
    assert!(graphics.data.contains_key(&322));
}
