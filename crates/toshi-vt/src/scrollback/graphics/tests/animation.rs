use super::*;

#[test]
fn animation_frames_advance_loop_and_compose() {
    let mut graphics = GraphicsStore::default();
    animated_root(&mut graphics, 401);
    let root = shown(&graphics);
    // Frame 2: frame 1 as base, blue pixel at x=1.
    let blue = STANDARD.encode([0, 0, 255, 255]);
    let frame = format!("Ga=f,i=401,f=32,s=1,v=1,x=1,c=1,z=100;{blue}");
    let (reply, _) = graphics.handle_apc(frame.as_bytes(), 0, 0, false);
    assert_eq!(reply, [ok_reply(401, 0)]);
    // Frame 3: zlib RGB data in two chunks over a transparent background.
    #[cfg(feature = "graphics")]
    {
        let packed = STANDARD.encode(zlib(&[255, 255, 255, 0, 0, 0]));
        let split = packed.len() / 8 * 4;
        let (head, tail) = packed.split_at(split);
        let first = format!("Ga=f,i=401,f=24,s=2,v=1,z=50,o=z,m=1;{head}");
        assert!(
            graphics
                .handle_apc(first.as_bytes(), 0, 0, false)
                .0
                .is_empty()
        );
        let rest = format!("Gm=0;{tail}");
        assert_eq!(
            graphics.handle_apc(rest.as_bytes(), 0, 0, false).0,
            [ok_reply(401, 0)]
        );
    }
    #[cfg(not(feature = "graphics"))]
    {
        // Without `graphics` there is no zlib decoder; send the same
        // frame uncompressed so the rest of this test can compose it.
        let direct = STANDARD.encode([255, 255, 255, 0, 0, 0]);
        let frame = format!("Ga=f,i=401,f=24,s=2,v=1,z=50;{direct}");
        assert_eq!(
            graphics.handle_apc(frame.as_bytes(), 0, 0, false).0,
            [ok_reply(401, 0)]
        );
    }
    graphics.handle_apc(b"Ga=a,i=401,r=1,z=10", 0, 0, false);
    assert!(!graphics.advance_animations(10), "stopped animations hold");
    graphics.handle_apc(b"Ga=a,i=401,s=3,v=1", 0, 0, false);

    assert!(!graphics.advance_animations(5));
    assert_eq!(shown(&graphics), root);
    assert!(graphics.advance_animations(5));
    assert_eq!(shown(&graphics), [255, 0, 0, 255, 0, 0, 255, 255]);
    assert!(!graphics.advance_animations(99));
    assert!(graphics.advance_animations(1));
    assert_eq!(shown(&graphics), [255, 255, 255, 255, 0, 0, 0, 255]);
    assert!(graphics.advance_animations(50), "infinite loop wraps");
    assert_eq!(shown(&graphics), root);
    // Whole cycles are skipped arithmetically: 160 ms per cycle.
    assert!(!graphics.advance_animations(160 * 1000));
    assert_eq!(shown(&graphics), root);

    // v=2 plays once and stops on the last frame.
    graphics.handle_apc(b"Ga=a,i=401,s=1", 0, 0, false);
    graphics.handle_apc(b"Ga=a,i=401,s=3,v=2,c=1", 0, 0, false);
    assert!(graphics.advance_animations(10 + 100));
    assert!(!graphics.advance_animations(10_000));
    assert_eq!(shown(&graphics), [255, 255, 255, 255, 0, 0, 0, 255]);

    // a=a c= picks the current frame; a=c composes frame 3 onto frame 2.
    graphics.handle_apc(b"Ga=a,i=401,c=2", 0, 0, false);
    assert_eq!(shown(&graphics), [255, 0, 0, 255, 0, 0, 255, 255]);
    let (reply, _) = graphics.handle_apc(b"Ga=c,i=401,r=3,c=2,w=1,h=1,C=1", 0, 0, false);
    assert_eq!(reply, [ok_reply(401, 0)]);
    assert_eq!(shown(&graphics), [255, 255, 255, 255, 0, 0, 255, 255]);
    let (reply, _) = graphics.handle_apc(b"Ga=c,i=401,r=3,c=2,x=1,w=2,h=1", 0, 0, false);
    assert!(reply_text(&reply).contains("EINVAL:compose rectangle out of bounds"));
    let (reply, _) = graphics.handle_apc(b"Ga=c,i=401,r=2,c=2,w=1,h=1", 0, 0, false);
    assert!(reply_text(&reply).contains("EINVAL:compose rectangles overlap"));
    let (reply, _) = graphics.handle_apc(b"Ga=c,i=401,r=9,c=2", 0, 0, false);
    assert!(reply_text(&reply).contains("ENOENT:frame not found"));
    let (reply, _) = graphics.handle_apc(b"Ga=a,i=401,s=7", 0, 0, false);
    assert!(reply_text(&reply).contains("EINVAL:invalid animation state"));

    // Frame rectangle outside the canvas is rejected.
    let frame = format!("Ga=f,i=401,f=32,s=1,v=1,x=2;{blue}");
    let (reply, _) = graphics.handle_apc(frame.as_bytes(), 0, 0, false);
    assert!(reply_text(&reply).contains("EINVAL:invalid frame rectangle"));

    // Bytes: root (8) + two 8-byte canvases; deleting frees all of it.
    assert_eq!(graphics.bytes, 24);
    graphics.handle_apc(b"Ga=d,d=I,i=401", 0, 0, false);
    assert_eq!(graphics.bytes, 0);
    assert!(graphics.animations.is_empty());
}

#[test]
fn animation_frame_count_and_byte_budget_are_capped() {
    let mut graphics = GraphicsStore::default();
    graphics.set_policy(GraphicsPolicy {
        max_animation_frames: 2,
        ..GraphicsPolicy::default()
    });
    assert_eq!(graphics.policy().max_animation_frames, 2);
    animated_root(&mut graphics, 411);
    let blue = STANDARD.encode([0, 0, 255, 255]);
    let frame = format!("Ga=f,i=411,f=32,s=1,v=1;{blue}");
    let (reply, _) = graphics.handle_apc(frame.as_bytes(), 0, 0, false);
    assert_eq!(reply, [ok_reply(411, 0)]);
    let (reply, _) = graphics.handle_apc(frame.as_bytes(), 0, 0, false);
    assert!(reply_text(&reply).contains("ENOSPC:animation frame limit"));
    // Editing an existing frame (r=2) is still allowed at the cap.
    let edit = format!("Ga=f,i=411,f=32,s=1,v=1,r=2,x=1;{blue}");
    let (reply, _) = graphics.handle_apc(edit.as_bytes(), 0, 0, false);
    assert_eq!(reply, [ok_reply(411, 0)]);

    let mut graphics = GraphicsStore::default();
    graphics.set_policy(GraphicsPolicy {
        max_bytes: 12,
        ..GraphicsPolicy::default()
    });
    animated_root(&mut graphics, 412);
    let (reply, _) = graphics.handle_apc(
        format!("Ga=f,i=412,f=32,s=1,v=1;{blue}").as_bytes(),
        0,
        0,
        false,
    );
    assert!(reply_text(&reply).contains("ENOSPC"));
    assert_eq!(graphics.bytes, 8);
    let (reply, _) = graphics.handle_apc(
        format!("Ga=f,i=999,f=32,s=1,v=1;{blue}").as_bytes(),
        0,
        0,
        false,
    );
    assert!(reply_text(&reply).contains("ENOENT:image not found"));
}
