//! Snapshot geometry and placement tests.

use super::*;
use std::sync::Arc;

fn image(width: u32, height: u32) -> InlineImage {
    InlineImage {
        id: 1,
        placement_id: 1,
        col: 0,
        row: 0,
        cols: 0,
        rows: 0,
        offset_x: 0,
        offset_y: 0,
        source_x: 0,
        source_y: 0,
        source_w: 0,
        source_h: 0,
        z: 0,
        dest_w: 0,
        dest_h: 0,
        frag_col: 0,
        frag_row: 0,
        run_width: 0,
        data: Arc::new(ImageData {
            format: ImageFormat::Rgb,
            width,
            height,
            bytes: vec![0; (width * height * 3) as usize].into(),
        }),
    }
}

#[test]
fn default_crop_is_the_whole_image() {
    let image = image(4, 2);
    assert_eq!(
        image.source_rect(),
        Some(SourceRect {
            x: 0,
            y: 0,
            w: 4,
            h: 2
        })
    );
    assert_eq!(image.pixel_size(8, 16), (4, 2));
    assert_eq!(image.cell_extent(8, 16), (1, 1));
}

fn placeholder_image(
    img_w: u32,
    img_h: u32,
    req_cols: u16,
    req_rows: u16,
    frag_col: u32,
    frag_row: u32,
    run_width: u32,
) -> InlineImage {
    let mut image = image(img_w, img_h);
    image.cols = req_cols;
    image.rows = req_rows;
    image.frag_col = frag_col;
    image.frag_row = frag_row;
    image.run_width = run_width;
    // Rounded snapshot dest/crop must not drive painter geometry.
    image.dest_w = 1;
    image.dest_h = 1;
    image.source_w = 1;
    image.source_h = 1;
    image.offset_x = 12;
    image.offset_y = 80;
    image
}

#[test]
fn placeholder_paint_rect_uses_painter_cell_not_snapshot_dest() {
    let image = placeholder_image(4, 2, 4, 2, 0, 0, 1);
    assert_eq!(image.pixel_size(17, 34), (1, 1));
    assert_eq!(image.paint_rect(17, 34), (17, 17, 0, 17));
    assert_eq!(image.paint_rect(8, 16), (8, 8, 0, 8));
    let row1 = placeholder_image(4, 2, 4, 2, 0, 1, 1);
    assert_eq!(row1.paint_rect(8, 16), (8, 8, 0, 0));
    let src = row1.paint_src(8, 16).expect("row1");
    assert_eq!((src.0.x, src.0.y, src.0.w, src.0.h), (0, 1, 1, 1));

    // CC review: 1×4, c=4/r=2, run col=1,row=0,width=1 at 8×16.
    let partial = placeholder_image(1, 4, 4, 2, 1, 0, 1);
    assert_eq!(partial.paint_rect(8, 16), (4, 16, 4, 0));
    let src = partial.paint_src(8, 16).expect("partial row0");
    assert_eq!((src.0.x, src.0.y, src.0.w, src.0.h), (0, 0, 1, 2));
    let partial_r1 = placeholder_image(1, 4, 4, 2, 1, 1, 1);
    assert_eq!(partial_r1.paint_rect(8, 16), (4, 16, 4, 0));
    let src = partial_r1.paint_src(8, 16).expect("partial row1");
    assert_eq!((src.0.x, src.0.y, src.0.w, src.0.h), (0, 2, 1, 2));

    // CC review: 40×20 omitted c/r, snapshot 1×1 / painter 8×16.
    let implicit = placeholder_image(40, 20, 0, 0, 0, 0, 1);
    assert_eq!(implicit.paint_rect(8, 16), (8, 10, 0, 6));
    let src = implicit.paint_src(8, 16).expect("implicit");
    assert_eq!((src.0.x, src.0.y, src.0.w, src.0.h), (0, 0, 8, 10));
    let grid = render_placeholder_fragment(
        PlaceholderFragment {
            frag_col: 0,
            frag_row: 0,
            width: 1,
            height: 1,
            req_cols: 0,
            req_rows: 0,
        },
        40,
        20,
        8,
        16,
    )
    .expect("implicit grid");
    assert_eq!((grid.grid_cols, grid.grid_rows), (5, 2));
    let implicit_r1 = placeholder_image(40, 20, 0, 0, 0, 1, 1);
    assert_eq!(implicit_r1.paint_rect(8, 16), (8, 10, 0, 0));
    let src = implicit_r1.paint_src(8, 16).expect("implicit row1");
    assert_eq!((src.0.x, src.0.y, src.0.w, src.0.h), (0, 10, 8, 10));

    assert!(
        placeholder_image(1, 4, 4, 2, 0, 0, 1)
            .paint_src(8, 16)
            .is_none(),
        "pure left padding is omitted"
    );
    assert!(
        placeholder_image(1, 4, 4, 2, 3, 0, 1)
            .paint_src(8, 16)
            .is_none(),
        "pure right padding is omitted"
    );
    assert!(
        placeholder_image(1, 4, 4, 2, 10, 0, 1)
            .paint_src(8, 16)
            .is_none(),
        "out-of-range fragment is omitted"
    );
    assert!(
        placeholder_image(1, 4, 4, 2, 1, 8, 1)
            .paint_src(8, 16)
            .is_none(),
        "out-of-range row is omitted"
    );

    let clip = render_placeholder_fragment(
        PlaceholderFragment {
            frag_col: 1,
            frag_row: 0,
            width: 2,
            height: 1,
            req_cols: 4,
            req_rows: 2,
        },
        1,
        4,
        8,
        16,
    )
    .expect("clipped width-2 run");
    assert_eq!(
        (clip.dest_w, clip.dest_h, clip.offset_x, clip.offset_y),
        (8, 16, 4, 0)
    );
    assert_eq!(
        (clip.source_x, clip.source_y, clip.source_w, clip.source_h),
        (0, 0, 1, 2)
    );
}

#[test]
fn zero_extent_means_remainder_after_origin() {
    let mut image = image(8, 6);
    image.source_x = 3;
    image.source_y = 2;
    assert_eq!(
        image.source_rect(),
        Some(SourceRect {
            x: 3,
            y: 2,
            w: 5,
            h: 4
        })
    );
    assert_eq!(image.pixel_size(8, 16), (5, 4));
}

#[test]
fn intersection_clips_and_empty_stays_empty() {
    let mut image = image(4, 2);
    image.source_x = 3;
    image.source_y = 0;
    image.source_w = 8;
    image.source_h = 2;
    assert_eq!(
        image.source_rect(),
        Some(SourceRect {
            x: 3,
            y: 0,
            w: 1,
            h: 2
        })
    );

    image.source_x = 4;
    image.source_w = 0;
    assert_eq!(image.source_rect(), None);
    assert_eq!(image.pixel_size(8, 16), (0, 0));
    assert_eq!(image.cell_extent(8, 16), (0, 0));

    image.source_x = 0;
    image.source_y = 10;
    image.source_w = 2;
    image.source_h = 2;
    assert_eq!(image.source_rect(), None);
    assert_eq!(SourceRect::resolve(4, 2, u32::MAX, 0, u32::MAX, 1), None);
}

#[test]
fn placement_size_uses_cropped_aspect() {
    let mut image = image(8, 4);
    image.source_x = 4;
    image.source_w = 2;
    image.source_h = 4;
    image.cols = 3;
    // dest width 3*8=24; aspect 4/2 ⇒ height ceil(24*2)=48
    assert_eq!(image.pixel_size(8, 16), (24, 48));
    image.cols = 0;
    image.rows = 2;
    // dest height 2*16=32; aspect 2/4 ⇒ width ceil(32*0.5)=16
    assert_eq!(image.pixel_size(8, 16), (16, 32));
}

#[test]
fn crop_does_not_mutate_shared_payload() {
    let mut a = image(4, 2);
    let mut b = a.clone();
    a.source_x = 2;
    a.source_w = 2;
    a.source_h = 2;
    b.source_x = 0;
    b.source_w = 1;
    b.source_h = 1;
    assert!(Arc::ptr_eq(&a.data, &b.data));
    assert_eq!(
        a.source_rect(),
        Some(SourceRect {
            x: 2,
            y: 0,
            w: 2,
            h: 2
        })
    );
    assert_eq!(
        b.source_rect(),
        Some(SourceRect {
            x: 0,
            y: 0,
            w: 1,
            h: 1
        })
    );
}

#[test]
fn sample_and_uv_stay_inside_the_crop() {
    let src = SourceRect {
        x: 1,
        y: 0,
        w: 2,
        h: 2,
    };
    assert_eq!(src.sample(0, 0, 2, 2), (1, 0));
    assert_eq!(src.sample(1, 1, 2, 2), (2, 1));
    assert_eq!(src.uv(0.0, 0.0, 2.0, 2.0, 2.0, 2.0), [1.0, 0.0, 3.0, 2.0]);
}
