use super::*;

mod floating;
mod mixed;
mod stacks;
mod tree;

#[test]
fn vertical_split_two_leaves() {
    let mut t = PaneTree::leaf(1);
    assert!(t.split_leaf(1, 2, SplitDir::Vertical));
    let laid = t.layout(PaneRect {
        x: 0,
        y: 0,
        cols: 80,
        rows: 24,
    });
    assert_eq!(laid.len(), 2);
    assert_eq!(laid[0].0, 1);
    assert_eq!(laid[1].0, 2);
    assert!(laid[0].1.cols + laid[1].1.cols < 80);
    assert_eq!(t.neighbor(1, SplitDir::Vertical, true), Some(2));
    assert!(t.remove_leaf(2));
    assert_eq!(t.sessions(), vec![1]);
}

fn three_pane_tree() -> PaneTree {
    // 1 | (2 / 3)
    let mut t = PaneTree::leaf(1);
    assert!(t.split_leaf(1, 2, SplitDir::Vertical));
    assert!(t.split_leaf(2, 3, SplitDir::Horizontal));
    t
}

fn test_area() -> PaneRect {
    PaneRect {
        x: 0,
        y: 0,
        cols: 80,
        rows: 24,
    }
}

fn rect_of(t: &PaneTree, id: u32) -> PaneRect {
    t.layout(test_area())
        .into_iter()
        .find(|(leaf, _)| *leaf == id)
        .map(|(_, rect)| rect)
        .unwrap_or_else(|| panic!("leaf {id} was not laid out: {:?}", t.sessions()))
}

fn sorted_sessions(t: &PaneTree) -> Vec<u32> {
    let mut ids = t.sessions();
    ids.sort_unstable();
    ids
}

/// Run a mutating op against a (possibly malformed) tree and require
/// refusal with the exact prior tree still in place.
fn refuses_unchanged(t: &mut PaneTree, label: &str, mutate: impl FnOnce(&mut PaneTree) -> bool) {
    let before = format!("{t:?}");
    assert!(!mutate(&mut *t), "{label}: mutation must refuse");
    assert_eq!(
        format!("{t:?}"),
        before,
        "{label}: tree must stay unchanged"
    );
}

fn rect(x: u16, y: u16, cols: u16, rows: u16) -> PaneRect {
    PaneRect { x, y, cols, rows }
}

fn fp(session: u32, x: u16, y: u16, cols: u16, rows: u16) -> FloatingPane {
    FloatingPane {
        session,
        rect: rect(x, y, cols, rows),
    }
}

fn layers(tiled: Option<PaneTree>, floating: Vec<FloatingPane>) -> PaneTree {
    PaneTree::Layers {
        tiled: tiled.map(Box::new),
        floating,
    }
}

fn split(first: PaneTree, second: PaneTree) -> PaneTree {
    PaneTree::Split {
        dir: SplitDir::Vertical,
        ratio: 0.5,
        first: Box::new(first),
        second: Box::new(second),
    }
}

fn float_ids(t: &PaneTree) -> Vec<u32> {
    match t {
        PaneTree::Layers { floating, .. } => floating.iter().map(|f| f.session).collect(),
        _ => Vec::new(),
    }
}

fn ids(laid: &[(u32, PaneRect)]) -> Vec<u32> {
    laid.iter().map(|(id, _)| *id).collect()
}

fn laid_rect(laid: &[(u32, PaneRect)], id: u32) -> PaneRect {
    laid.iter().find(|(leaf, _)| *leaf == id).unwrap().1
}
