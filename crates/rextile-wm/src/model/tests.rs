use super::*;

fn fixture(name: &str) -> View {
    let path = format!("{}/../../fixtures/{name}.json", env!("CARGO_MANIFEST_DIR"));
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

#[test]
fn from_view_reads_each_tab_and_its_blocks() {
    let session = Session::from_view(&fixture("view-tabs"), &Programs::new());

    assert_eq!(session.label, "fix-tabs");
    assert_eq!(
        session.active_window.as_deref(),
        Some("window:01a28707-7b38-766c-8831-f7146b7b30be")
    );
    let blocks: Vec<_> = session.windows.iter().map(|w| w.blocks.len()).collect();
    assert_eq!(blocks, [2, 1]);
}

#[test]
fn from_view_lists_blocks_in_layout_order() {
    // (h 0.3 A (v 0.5 (h 0.75 B C) D))
    let session = Session::from_view(&fixture("view-deep"), &Programs::new());
    let view = fixture("view-deep");
    let layout = view.windows[0].layers[0].layout.as_ref().unwrap();

    let mut leaves = Vec::new();
    fn walk(node: &Node, leaves: &mut Vec<String>) {
        match (&node.block_id, &node.split) {
            (Some(id), _) => leaves.push(id.clone()),
            (None, Some(split)) => {
                walk(&split.before, leaves);
                walk(&split.after, leaves);
            }
            (None, None) => {}
        }
    }
    walk(layout, &mut leaves);

    assert_eq!(leaves.len(), 4);
    assert_eq!(session.windows[0].blocks, leaves);
}

#[test]
fn from_view_keeps_the_split_tree() {
    // (h 0.3 A (v 0.5 (h 0.75 B C) D))
    let session = Session::from_view(&fixture("view-deep"), &Programs::new());
    let window = &session.windows[0];
    let [a, b, c, d] = [0, 1, 2, 3].map(|i| Tree::Leaf(window.blocks[i].clone()));
    let split = |direction, ratio, before, after| {
        Tree::Split(Box::new(Split {
            direction,
            ratio,
            before,
            after,
        }))
    };
    let expected = split(
        Direction::Horizontal,
        0.3,
        a,
        split(
            Direction::Vertical,
            0.5,
            split(Direction::Horizontal, 0.75, b, c),
            d,
        ),
    );
    assert_eq!(window.tree, Some(expected));
}

#[test]
fn from_view_prunes_other_block_kinds_from_the_tree() {
    let mut view = fixture("view-right");
    view.windows[0].layers[0].blocks[0].ui = Some(vec!["web".into()]);
    let session = Session::from_view(&view, &Programs::new());
    let kept = session.windows[0].blocks[0].clone();
    assert_eq!(session.windows[0].tree, Some(Tree::Leaf(kept)));
}

/// `view-floats` has, over a tiled A: B and C side by side, D minimized, and E in front.
#[test]
fn from_view_floats_the_blocks_of_other_layers() {
    let session = Session::from_view(&fixture("view-floats"), &Programs::new());
    let window = &session.windows[0];
    let [a, b, c, d, e] = &window.blocks[..] else {
        panic!("{:?}", window.blocks);
    };

    assert_eq!(window.tree, Some(Tree::Leaf(a.clone())));
    let layers = &fixture("view-floats").windows[0].layers;
    let float = |layer: usize, block: &String, area: [f64; 4]| Float {
        block: block.clone(),
        area: area.into(),
        layer: layers[layer].layer_id.clone(),
    };
    assert_eq!(
        window.floats,
        [
            float(1, b, [0.1, 0.2, 0.25, 0.5]),
            float(1, c, [0.35, 0.2, 0.25, 0.5]),
            float(3, e, [0.3, 0.3, 0.6, 0.6]),
        ]
    );
    assert_eq!(window.minimized, [float(2, d, [0.5, 0.5, 0.5, 0.5])]);
    assert_eq!(window.drawn().collect::<Vec<_>>(), [a, b, c, e]);
}

#[test]
fn from_view_floats_no_other_block_kinds() {
    let mut view = fixture("view-floats");
    let blocks = &mut view.windows[0].layers[1].blocks;
    blocks[0].ui = Some(vec!["web".into()]);
    let (skipped, kept) = (blocks[0].block_id.clone(), blocks[1].block_id.clone());

    let window = &Session::from_view(&view, &Programs::new()).windows[0];
    assert!(!window.blocks.contains(&skipped));
    // Not grown into the other's space, unlike a tiled one.
    assert_eq!(window.floats[0].block, kept);
    assert_eq!(window.floats[0].area, [0.35, 0.2, 0.25, 0.5].into());
}

/// A block says how to draw it; one from a Rex that doesn't say goes by its creator.
#[hegel::test]
fn a_block_drawn_as_a_terminal_is_kept(tc: hegel::TestCase) {
    use hegel::generators::{optional, sampled_from, vecs};
    const VIEWER: &str = "com.superlogical.viewer";

    let creator = tc.draw(sampled_from(vec![TERMINAL_CREATOR, VIEWER]));
    let ui = tc.draw(optional(vecs(sampled_from(vec!["web", "terminal"]))));
    let block: BlockInfo = serde_json::from_value(serde_json::json!({
        "block_id": "block:1", "creator_name": creator, "ui": ui,
    }))
    .unwrap();

    let expected = match &ui {
        Some(ui) => ui.contains(&"terminal"),
        None => creator == TERMINAL_CREATOR,
    };
    assert_eq!(block.is_terminal(), expected);
}

#[test]
fn from_view_skips_other_block_kinds() {
    let mut view = fixture("view-right");
    view.windows[0].layers[0].blocks[0].ui = Some(vec!["web".into()]);
    let skipped = view.windows[0].layers[0].blocks[0].block_id.clone();

    let session = Session::from_view(&view, &Programs::new());
    assert!(!session.windows[0].blocks.contains(&skipped));
    assert_eq!(session.windows[0].blocks.len(), 1);
}

/// A program shows its type of block, whatever the kind of interface.
#[test]
fn from_view_keeps_a_block_a_program_shows() {
    const CANVAS: &str = "com.example.canvas.page";
    let mut view = fixture("view-right");
    let block = &mut view.windows[0].layers[0].blocks[0];
    block.ui = Some(vec!["web".into()]);
    block.flavor = CANVAS.into();
    let id = block.block_id.clone();

    let programs = Programs::from([(CANVAS.into(), "my-canvas".into())]);
    let session = Session::from_view(&view, &programs);
    assert_eq!(session.windows[0].blocks.len(), 2);
    assert_eq!(session.programs, BTreeMap::from([(id, "my-canvas".into())]));
}

/// A session runs on a host when every terminal block of it does; each block on another
/// host is kept with that host.
#[hegel::test]
fn a_session_runs_on_the_host_all_its_blocks_run_on(tc: hegel::TestCase) {
    use hegel::generators::sampled_from;
    const ATTIC: &str = "host:01a293f3-4180-7fe9-b3b1-44ebb34e044f";
    const STUDIO: &str = "host:01a293f3-4180-7fe9-b3b1-44ebb34e0450";

    let mut view = fixture("view-tabs");
    let blocks = view
        .windows
        .iter_mut()
        .flat_map(|w| &mut w.layers)
        .flat_map(|l| &mut l.blocks);
    let mut hosts = Vec::new();
    for block in blocks {
        block.host = tc
            .draw(sampled_from(vec![None, Some(ATTIC), Some(STUDIO)]))
            .map(Into::into);
        hosts.push((block.block_id.clone(), block.host.clone()));
    }

    let session = Session::from_view(&view, &Programs::new());
    let first = hosts[0].1.clone();
    let one = hosts.iter().all(|(_, host)| *host == first);
    let expected = if one { first.as_deref() } else { None };
    assert_eq!(session.runs_on(), expected, "{hosts:?}");
    for (block, host) in &hosts {
        assert_eq!(session.relayed.get(block), host.as_ref(), "{hosts:?}");
    }
}

#[test]
fn labels_name_a_block_its_tab_and_session() {
    let view = fixture("view-tabs");
    let labels = Labels::of(&view, "block:01a28707-7b37-7046-8dee-39ee0beee149");
    assert_eq!(
        labels,
        Some(Labels {
            session: "fix-tabs".into(),
            tab: "Window 6b7b30be".into(),
            block: "shell".into(),
        })
    );
    assert_eq!(Labels::of(&view, "block:nope"), None);
}

#[test]
fn workspace_names_from_id_tails() {
    let name = workspace(
        "session:01a28707-5e6d-7b0b-b098-e56e3016540f",
        "window:01a28707-7b38-766c-8831-f7146b7b30be",
    );
    assert_eq!(name, "rex-3016540f-6b7b30be");
    assert!(is_workspace(&name));
}

#[test]
fn the_users_workspaces_are_not_rex_windows() {
    for name in [
        "",
        "1",
        "rex",
        "rex-notes",
        "rex-3016540f",
        "rex-3016540f-6b7b30be-x",
    ] {
        assert!(!is_workspace(name), "{name}");
    }
}

fn draw_area(tc: &hegel::TestCase, sizes: std::ops::RangeInclusive<i32>) -> Area {
    use hegel::generators::integers;
    let share = |low, high| {
        let drawn = tc.draw(integers::<i32>().min_value(low).max_value(high));
        f64::from(drawn) / 1000.0
    };
    let (low, high) = (*sizes.start(), *sizes.end());
    Area {
        x: share(-1000, 1000),
        y: share(-1000, 1000),
        width: share(low, high),
        height: share(low, high),
    }
}

/// Rex refuses one that isn't, even by a rounding error.
#[hegel::test]
fn a_fitted_area_is_inside_the_tab(tc: hegel::TestCase) {
    let area = draw_area(&tc, 1..=2000);
    let fitted = area.fitted();
    assert!(
        fitted.x >= 0.0 && fitted.x + fitted.width <= 1.0,
        "{fitted:?}"
    );
    assert!(
        fitted.y >= 0.0 && fitted.y + fitted.height <= 1.0,
        "{fitted:?}"
    );
    assert_eq!(fitted.fitted(), fitted);
}

/// Whole areas go exactly where they were dragged; one with others keeps its part of them.
#[hegel::test]
fn a_layer_follows_its_part(tc: hegel::TestCase) {
    let [was, now, other] = std::array::from_fn(|_| draw_area(&tc, 1..=1000));
    assert_eq!(was.follow(was, now), now);

    let whole = was.with(other);
    let moved = whole.follow(was, now);
    let part = |of: Area, area: Area| {
        [
            (area.x - of.x) / of.width,
            (area.y - of.y) / of.height,
            area.width / of.width,
            area.height / of.height,
        ]
    };
    for (before, after) in part(whole, was).into_iter().zip(part(moved, now)) {
        assert!((before - after).abs() < 1e-6, "{moved:?}");
    }
}

/// A block's class reads back as that block, and is a valid GTK application id: dot-separated
/// elements of letters, digits, `_` and `-`, none starting with a digit.
#[hegel::test]
fn class_round_trips(tc: hegel::TestCase) {
    let uuid = tc.draw(
        hegel::generators::from_regex(
            "[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}",
        )
        .fullmatch(true),
    );
    let block = format!("{BLOCK_PREFIX}{uuid}");

    let class = block_class(&block);
    assert_eq!(class_block(&class), Some(block));
    for element in class.split('.') {
        assert!(
            !element.is_empty() && !element.starts_with(|c: char| c.is_ascii_digit()),
            "{class}"
        );
        assert!(
            element
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-'),
            "{class}"
        );
    }
}

#[test]
fn class_block_ignores_other_windows() {
    assert_eq!(class_block("com.mitchellh.ghostty"), None);
    assert_eq!(class_block("dev.rextile.b"), None);
    assert_eq!(class_block(PROMPT_CLASS), None);
}
