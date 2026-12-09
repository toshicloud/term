use super::*;

#[test]
fn real_icat_png_accepts_unpadded_base64_and_pixel_offset() {
    let mut graphics = GraphicsStore::default();
    let payload = b"Ga=T,q=2,f=100,s=2,v=2,X=3,i=71;iVBORw0KGgoAAAANSUhEUgAAAAIAAAACCAYAAABytg0kAAAAFklEQVR4nGP4z8DwHwgbGIA0EDD8BwBC1Ah5anaOXwAAAABJRU5ErkJggg";
    graphics.handle_apc(payload, 39, 0, false);
    let images = graphics.snapshot(0, 20, false, (8, 16));
    assert_eq!(images.len(), 1);
    assert_eq!(
        (
            images[0].data.width,
            images[0].data.height,
            images[0].offset_x
        ),
        (2, 2, 3)
    );
    assert_eq!(images[0].data.format, ImageFormat::Png);
}

#[test]
fn chunked_pixels_display_reuse_and_delete_share_image_data() {
    let mut graphics = GraphicsStore::default();
    let (reply, _) = graphics.handle_apc(
        b"Ga=T,f=24,s=2,v=1,i=7,p=1,c=4,r=2,m=1,C=1,X=3,Y=4;/wAA",
        2,
        3,
        false,
    );
    assert!(reply.is_empty());
    let (reply, advance) = graphics.handle_apc(b"Gm=0;AP8A", 2, 3, false);
    assert!(advance.is_none());
    assert_eq!(reply, [b"\x1b_Gi=7,p=1;OK\x1b\\".to_vec()]);
    graphics.handle_apc(b"Ga=p,i=7,p=2,c=2,r=1,C=1", 8, 4, false);
    let images = graphics.snapshot(0, 10, false, (8, 16));
    assert_eq!(images.len(), 2);
    assert_eq!((images[0].offset_x, images[0].offset_y), (3, 4));
    assert_eq!(images[0].cell_extent(8, 16), (5, 3));
    assert!(Arc::ptr_eq(&images[0].data, &images[1].data));
    assert_eq!(images[0].data.bytes.as_ref(), &[255, 0, 0, 0, 255, 0]);
    graphics.handle_apc(b"Ga=d,d=i,i=7,p=1", 0, 0, false);
    assert_eq!(graphics.snapshot(0, 10, false, (8, 16)).len(), 1);
    graphics.handle_apc(b"Ga=d,d=I,i=7", 0, 0, false);
    assert!(graphics.snapshot(0, 10, false, (8, 16)).is_empty());
    assert!(
        String::from_utf8_lossy(&graphics.handle_apc(b"Ga=p,i=7", 0, 0, false).0[0])
            .contains("ENOENT")
    );
}

#[test]
fn kitty_crop_default_transmit_full_source_and_placement_keys() {
    let mut graphics = GraphicsStore::default();
    let (reply, _) = transmit_rgb_t(&mut graphics, "i=101,X=5,Y=6", 10, 2, false);
    assert_eq!(reply, [ok_reply(101, 0)]);
    let images = graphics.snapshot(0, 20, false, (8, 16));
    assert_eq!(images.len(), 1);
    let img = &images[0];
    assert_eq!(
        (img.source_x, img.source_y, img.source_w, img.source_h),
        (0, 0, 0, 0)
    );
    assert_eq!(
        img.source_rect(),
        Some(crate::SourceRect {
            x: 0,
            y: 0,
            w: 4,
            h: 2
        })
    );
    assert_eq!(img.pixel_size(8, 16), (4, 2));
    assert_eq!(
        (img.offset_x, img.offset_y, img.col, img.row),
        (5, 6, 10, 2)
    );
    assert_eq!(img.cell_extent(8, 16), (2, 1));

    let mut graphics = GraphicsStore::default();
    transmit_rgb_t(&mut graphics, "i=1010,c=2,r=1,X=5,Y=6", 10, 2, false);
    let img = &graphics.snapshot(0, 20, false, (8, 16))[0];
    assert_eq!(img.pixel_size(8, 16), (16, 16));
    assert_eq!(img.cell_extent(8, 16), (3, 2));
}

#[test]
fn kitty_crop_transmit_stores_crop_and_native_pixel_extent() {
    let mut graphics = GraphicsStore::default();
    let (reply, _) = transmit_rgb_t(&mut graphics, "i=102,p=7,x=1,w=2,h=2", 3, 1, false);
    assert_eq!(reply, [ok_reply(102, 7)]);
    let images = graphics.snapshot(0, 10, false, (8, 16));
    assert_eq!(images.len(), 1);
    let img = &images[0];
    assert_eq!(
        (img.source_x, img.source_y, img.source_w, img.source_h),
        (1, 0, 2, 2)
    );
    assert_eq!(
        img.source_rect(),
        Some(crate::SourceRect {
            x: 1,
            y: 0,
            w: 2,
            h: 2
        })
    );
    assert_eq!(img.pixel_size(8, 16), (2, 2));
    assert_eq!(img.cell_extent(8, 16), (1, 1));
}

#[test]
fn kitty_crop_chunked_transmit_keeps_crop_on_first_chunk() {
    let mut graphics = GraphicsStore::default();
    let (reply, _) = graphics.handle_apc(
        b"Ga=T,f=24,s=4,v=2,i=103,p=1,x=1,w=2,h=2,m=1,C=1;/wAA",
        4,
        5,
        false,
    );
    assert!(reply.is_empty());
    let (reply, placed) = graphics.handle_apc(b"Gm=0;AP8AAAD///8AAP///wD/////AAAA", 4, 5, false);
    assert!(placed.is_none());
    assert_eq!(reply, [ok_reply(103, 1)]);
    let images = graphics.snapshot(0, 10, false, (8, 16));
    assert_eq!(images.len(), 1);
    assert_eq!(
        (
            images[0].source_x,
            images[0].source_w,
            images[0].source_h,
            images[0].pixel_size(8, 16)
        ),
        (1, 2, 2, (2, 2))
    );
}

#[test]
fn kitty_crop_place_reuse_shares_data_per_placement_crop() {
    let mut graphics = GraphicsStore::default();
    transmit_rgb(&mut graphics, 't', "i=104", 0, 0, false);
    graphics.handle_apc(b"Ga=p,i=104,p=1,x=0,w=2,h=2,c=2,r=1,C=1", 1, 2, false);
    graphics.handle_apc(b"Ga=p,i=104,p=2,x=2,w=2,h=2,c=2,r=1,C=1", 5, 2, false);
    let images = graphics.snapshot(0, 10, false, (8, 16));
    assert_eq!(images.len(), 2);
    let (a, b) = if images[0].placement_id == 1 {
        (&images[0], &images[1])
    } else {
        (&images[1], &images[0])
    };
    assert!(Arc::ptr_eq(&a.data, &b.data));
    assert_eq!(a.pixel_size(8, 16), (16, 16));
    assert_eq!(b.pixel_size(8, 16), (16, 16));
    assert_eq!((a.source_x, a.source_w), (0, 2));
    assert_eq!((b.source_x, b.source_w), (2, 2));
    graphics.handle_apc(b"Ga=p,i=104,p=1,x=1,w=1,h=1,C=1", 1, 2, false);
    let after = graphics.snapshot(0, 10, false, (8, 16));
    let p1 = after
        .iter()
        .find(|img| img.placement_id == 1)
        .expect("placement 1");
    let p2 = after
        .iter()
        .find(|img| img.placement_id == 2)
        .expect("placement 2");
    assert_eq!(
        p1.source_rect(),
        Some(crate::SourceRect {
            x: 1,
            y: 0,
            w: 1,
            h: 1
        })
    );
    assert_eq!(
        p2.source_rect(),
        Some(crate::SourceRect {
            x: 2,
            y: 0,
            w: 2,
            h: 2
        })
    );
    assert!(Arc::ptr_eq(&p1.data, &p2.data));
}

#[test]
fn kitty_crop_source_clips_when_x_plus_w_exceeds_image() {
    let mut graphics = GraphicsStore::default();
    transmit_rgb_t(&mut graphics, "i=105,x=2,w=3,h=2", 0, 0, false);
    let img = &graphics.snapshot(0, 5, false, (8, 16))[0];
    assert_eq!(
        img.source_rect(),
        Some(crate::SourceRect {
            x: 2,
            y: 0,
            w: 2,
            h: 2
        })
    );
    assert_eq!(img.pixel_size(8, 16), (2, 2));
}

#[test]
fn kitty_crop_outside_source_no_whole_image_fallback() {
    let mut graphics = GraphicsStore::default();
    let (reply, placed) = transmit_rgb_t(&mut graphics, "i=106,x=4,w=1,h=1", 0, 0, false);
    assert_eq!(reply, [ok_reply(106, 0)]);
    assert!(placed.is_none(), "empty crop must not advance the cursor");
    assert!(graphics.snapshot(0, 10, false, (8, 16)).is_empty());
    let (reply, placed) = graphics.handle_apc(b"Ga=p,i=106,p=2,x=1,w=2,h=2", 0, 0, false);
    assert_eq!(reply, [ok_reply(106, 2)]);
    let placed = placed.expect("valid reuse advances");
    assert_eq!((placed.data.width, placed.data.height), (4, 2));
    assert_eq!(
        placed.source_rect(),
        Some(crate::SourceRect {
            x: 1,
            y: 0,
            w: 2,
            h: 2
        })
    );
    assert_eq!(placed.pixel_size(8, 16), (2, 2));
    assert_eq!(placed.cell_extent(8, 16), (1, 1));

    let mut graphics = GraphicsStore::default();
    let (reply, placed) = transmit_rgb_t(&mut graphics, "i=107,y=2,h=1", 1, 0, false);
    assert_eq!(reply, [ok_reply(107, 0)]);
    assert!(placed.is_none());
    assert!(graphics.snapshot(0, 10, false, (8, 16)).is_empty());
}

#[test]
fn kitty_crop_xy_with_one_axis_cell_count_uses_cropped_aspect() {
    let mut graphics = GraphicsStore::default();
    transmit_rgb_t(&mut graphics, "i=108,x=1,w=2,h=2,X=3,Y=4,c=4", 0, 0, false);
    let img = &graphics.snapshot(0, 5, false, (8, 16))[0];
    assert_eq!((img.offset_x, img.offset_y), (3, 4));
    assert_eq!(img.pixel_size(8, 16), (32, 32));

    let mut graphics = GraphicsStore::default();
    transmit_rgb_t(&mut graphics, "i=109,x=1,w=2,h=2,X=1,Y=2,r=2", 0, 0, false);
    let img = &graphics.snapshot(0, 5, false, (8, 16))[0];
    assert_eq!((img.offset_x, img.offset_y), (1, 2));
    assert_eq!(img.pixel_size(8, 16), (32, 32));
}

#[test]
fn kitty_crop_delete_selectors_with_cropped_placements() {
    let mut graphics = GraphicsStore::default();
    transmit_rgb_t(&mut graphics, "i=110,p=1,x=1,w=2,h=2", 2, 3, false);
    graphics.handle_apc(b"Ga=p,i=110,p=2,x=0,w=1,h=1,C=1", 8, 3, false);
    assert_eq!(graphics.snapshot(0, 10, false, (8, 16)).len(), 2);
    graphics.handle_apc(b"Ga=d,d=i,i=110,p=1", 0, 0, false);
    assert_eq!(graphics.snapshot(0, 10, false, (8, 16)).len(), 1);
    graphics.handle_apc(b"Ga=d,d=I,i=110", 0, 0, false);
    assert!(graphics.snapshot(0, 10, false, (8, 16)).is_empty());
    assert!(
        String::from_utf8_lossy(&graphics.handle_apc(b"Ga=p,i=110", 0, 0, false).0[0])
            .contains("ENOENT")
    );
}

#[test]
fn kitty_crop_unrelated_selectors_still_enotsup() {
    let mut graphics = GraphicsStore::default();
    for (payload, id, placement) in [
        (b"Ga=t,o=x,i=1" as &[u8], 1u32, 0u32),
        (b"Ga=t,t=f,i=2", 2, 0),
        (b"Ga=t,U=2,i=4", 4, 0),
    ] {
        let (reply, _) = graphics.handle_apc(payload, 0, 0, false);
        assert_eq!(reply, [enotsup_reply(id, placement)]);
    }
}

#[test]
fn kitty_crop_normal_and_alternate_screen_isolation() {
    let mut graphics = GraphicsStore::default();
    transmit_rgb_t(&mut graphics, "i=111,x=0,w=2,h=1", 1, 0, false);
    transmit_rgb_t(&mut graphics, "i=112,x=0,w=2,h=1", 2, 0, true);
    assert_eq!(graphics.snapshot(0, 5, false, (8, 16)).len(), 1);
    assert_eq!(graphics.snapshot(0, 5, true, (8, 16)).len(), 1);
    assert_ne!(
        graphics.snapshot(0, 5, false, (8, 16))[0].id,
        graphics.snapshot(0, 5, true, (8, 16))[0].id
    );
    graphics.clear_alt();
    assert!(graphics.snapshot(0, 5, true, (8, 16)).is_empty());
    assert_eq!(graphics.snapshot(0, 5, false, (8, 16)).len(), 1);
}

#[test]
fn kitty_crop_discard_history_and_snapshot_top_clip_cropped_extent() {
    let mut graphics = GraphicsStore::default();
    transmit_rgb_t(&mut graphics, "i=113,x=1,w=2,h=2,c=1,r=1", 0, 0, false);
    assert_eq!(graphics.snapshot(0, 5, false, (8, 16)).len(), 1);
    graphics.discard_history_row((8, 16));
    assert!(graphics.snapshot(0, 5, false, (8, 16)).is_empty());

    let mut graphics = GraphicsStore::default();
    transmit_rgb_t(&mut graphics, "i=114,x=0,w=2,h=2,c=1,r=1", 0, 6, false);
    assert!(graphics.snapshot(0, 5, false, (8, 16)).is_empty());
    assert_eq!(graphics.snapshot(6, 10, false, (8, 16)).len(), 1);
}

#[test]
fn kitty_crop_invalid_numbers_are_einval_and_leave_store_intact() {
    let mut graphics = GraphicsStore::default();
    let (reply, advance) = transmit_rgb_t(&mut graphics, "i=120,p=1,x=1,w=2,h=2", 0, 0, false);
    assert_eq!(reply, [ok_reply(120, 1)]);
    assert!(
        advance
            .as_ref()
            .and_then(InlineImage::source_rect)
            .is_some()
    );
    let before = graphics.snapshot(0, 10, false, (8, 16));
    assert_eq!(before.len(), 1);
    let data = before[0].data.clone();

    for keys in [
        "Ga=p,i=120,x=4294967296",
        "Ga=p,i=120,x=garbage",
        "Ga=p,i=120,w=-1",
        "Ga=p,i=120,x=",
        "Ga=T,f=24,s=4,v=2,i=120,x=nope;",
    ] {
        let (reply, advance) = graphics.handle_apc(keys.as_bytes(), 3, 1, false);
        assert!(
            String::from_utf8_lossy(&reply[0]).contains("EINVAL:invalid source rectangle"),
            "{keys}: {}",
            String::from_utf8_lossy(&reply[0])
        );
        assert!(advance.is_none());
    }

    let (reply, advance) = graphics.handle_apc(b"Ga=p,i=120,q=2,x=garbage", 3, 1, false);
    assert!(reply.is_empty());
    assert!(advance.is_none());
    let (reply, advance) = graphics.handle_apc(
        format!("Ga=T,f=24,s=4,v=2,x=garbage;{RGB_4X2_B64}").as_bytes(),
        0,
        0,
        false,
    );
    assert!(reply.is_empty());
    assert!(advance.is_none());

    let after = graphics.snapshot(0, 10, false, (8, 16));
    assert_eq!(after.len(), 1);
    assert!(Arc::ptr_eq(&after[0].data, &data));
    assert_eq!(
        after[0].source_rect(),
        Some(crate::SourceRect {
            x: 1,
            y: 0,
            w: 2,
            h: 2
        })
    );

    let (reply, _) = transmit_rgb_t(&mut graphics, "i=130", 0, 1, false);
    assert_eq!(reply, [ok_reply(130, 0)]);
    let (reply, _) = transmit_rgb_t(&mut graphics, "i=131,x=0", 0, 1, false);
    assert_eq!(reply, [ok_reply(131, 0)]);
    let (reply, placed) = transmit_rgb_t(&mut graphics, "i=132,x=4294967295", 0, 1, false);
    assert_eq!(reply, [ok_reply(132, 0)]);
    assert!(placed.is_none());

    let (reply, _) = graphics.handle_apc(
        format!("Ga=T,f=24,s=4,v=2,i=121,x=1,w=2,h=2,m=1;{RGB_4X2_B64}").as_bytes(),
        0,
        0,
        false,
    );
    assert!(reply.is_empty());
    let (reply, _) = graphics.handle_apc(b"Ga=T,i=121,x=4294967296,m=0;AA==", 0, 0, false);
    assert!(String::from_utf8_lossy(&reply[0]).contains("EINVAL:invalid source rectangle"));
    assert!(
        String::from_utf8_lossy(&graphics.handle_apc(b"Ga=p,i=121", 0, 0, false).0[0])
            .contains("ENOENT")
    );
}

#[cfg(feature = "graphics")]
#[test]
fn zlib_payload_decodes_like_direct_data_including_chunks() {
    let mut graphics = GraphicsStore::default();
    let raw = rgb_4x2();
    let packed = STANDARD.encode(zlib(&raw));
    let payload = format!("Ga=T,f=24,s=4,v=2,o=z,i=201;{packed}");
    let (reply, _) = graphics.handle_apc(payload.as_bytes(), 0, 0, false);
    assert_eq!(reply, [ok_reply(201, 0)]);
    let images = graphics.snapshot(0, 5, false, (8, 16));
    assert_eq!(images[0].data.bytes.as_ref(), raw.as_slice());
    assert_eq!(images[0].data.format, ImageFormat::Rgb);

    let split = packed.len() / 8 * 4;
    let (first, rest) = packed.split_at(split);
    let head = format!("Ga=t,f=24,s=4,v=2,o=z,i=202,m=1;{first}");
    assert!(
        graphics
            .handle_apc(head.as_bytes(), 0, 0, false)
            .0
            .is_empty()
    );
    let tail = format!("Gm=0;{rest}");
    let (reply, _) = graphics.handle_apc(tail.as_bytes(), 0, 0, false);
    assert_eq!(reply, [ok_reply(202, 0)]);
    assert_eq!(graphics.data.get(&202).map(|d| d.bytes.to_vec()), Some(raw));
}

#[cfg(feature = "graphics")]
#[test]
fn zlib_bomb_is_enospc_and_store_stays_empty() {
    let mut graphics = GraphicsStore::default();
    graphics.set_policy(GraphicsPolicy {
        max_bytes: 64 * 1024,
        ..GraphicsPolicy::default()
    });
    let bomb = zlib(&vec![0u8; 4 * 1024 * 1024]);
    assert!(bomb.len() < 32 * 1024);
    let payload = format!(
        "Ga=t,f=32,s=1024,v=1024,o=z,i=203;{}",
        STANDARD.encode(&bomb)
    );
    let (reply, _) = graphics.handle_apc(payload.as_bytes(), 0, 0, false);
    assert!(
        reply_text(&reply).contains("ENOSPC"),
        "{}",
        reply_text(&reply)
    );
    assert!(graphics.data.is_empty());
    assert_eq!(graphics.bytes, 0);
}

#[cfg(feature = "graphics")]
#[test]
fn zlib_corrupt_stream_is_einval_and_unknown_compression_enotsup() {
    let mut graphics = GraphicsStore::default();
    let payload = format!(
        "Ga=t,f=24,s=4,v=2,o=z,i=204;{}",
        STANDARD.encode(b"definitely not zlib")
    );
    let (reply, _) = graphics.handle_apc(payload.as_bytes(), 0, 0, false);
    assert!(reply_text(&reply).contains("EINVAL:invalid zlib data"));
    let payload = format!("Ga=t,f=24,s=4,v=2,o=x,i=205;{RGB_4X2_B64}");
    let (reply, _) = graphics.handle_apc(payload.as_bytes(), 0, 0, false);
    assert_eq!(reply, [enotsup_reply(205, 0)]);
    assert!(graphics.data.is_empty());
}
