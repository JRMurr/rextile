use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use super::*;
use crate::changes::{changes, tests::follow};
use crate::model::{Area, Direction, PROMPT_CLASS, block_class, class_block};
use crate::testing::{FakeWm, PATIENCE, draw_parts, draw_tree, read_parts, scratch};

const TREE: &str = include_str!("../../../../fixtures/sway-tree.json");
const WORKSPACES: &str = include_str!("../../../../fixtures/sway-workspaces.json");
const EVENTS_SEEN: &str = include_str!("../../../../fixtures/sway-events.jsonl");

const SHOWN: &str = "rex-00000001-00000002";
const HIDDEN: &str = "rex-00000003-00000004";

fn placed(windows: &[Placed]) -> Vec<(&str, Option<&str>)> {
    let mut placed: Vec<_> = windows
        .iter()
        .map(|w| (w.class.as_str(), w.hidden.as_deref()))
        .collect();
    placed.sort();
    placed
}

#[test]
fn reads_windows_with_the_tab_they_sit_in() {
    let tree: Node = serde_json::from_str(TREE).unwrap();
    assert_eq!(
        placed(&tree.windows()),
        [
            ("dev.rextile.ba", Some(HIDDEN)),
            ("dev.rextile.bc", Some(SHOWN)),
            ("firefox", None),
        ]
    );
    assert_eq!(tree.focused().unwrap().class, "dev.rextile.bc");
}

/// An X11 window has a class instead of an app ID, and a workspace can have the focus.
#[test]
fn reads_x11_and_floating_windows() {
    let tree: Node = serde_json::from_value(json!({
        "id": 1, "type": "root", "nodes": [{
            "id": 2, "type": "workspace", "name": SHOWN, "focused": true, "nodes": [],
            "floating_nodes": [{
                "id": 3, "type": "floating_con", "pid": 42, "app_id": null,
                "window_properties": {"class": "Steam"},
            }],
        }],
    }))
    .unwrap();
    assert_eq!(placed(&tree.windows()), [("Steam", Some(SHOWN))]);
    assert!(tree.focused().is_none());
}

#[test]
fn reads_the_tabs_on_screen() {
    let workspaces = serde_json::from_str(WORKSPACES).unwrap();
    assert_eq!(shown(workspaces), BTreeSet::from([SHOWN.to_string()]));
}

/// The events of windows opening, floating, moving, closing, and workspaces switching.
#[test]
fn reads_events() {
    let seen: Vec<Event> = EVENTS_SEEN
        .lines()
        .map(|line| {
            let kind = if line.contains(r#""container""#) {
                wire::WINDOW_EVENT
            } else {
                wire::WORKSPACE_EVENT
            };
            event(kind, line)
        })
        .filter(|e| *e != Event::Other)
        .collect();

    let opened = |address: &str, class: &str| Event::WindowOpened {
        address: address.into(),
        class: class.into(),
    };
    let focused = |class: &str| Event::WindowFocused {
        class: class.into(),
    };
    let shown = |tab: &str| Event::TabShown(Some(tab.into()));
    assert_eq!(
        seen,
        [
            opened("6", "firefox"),
            focused("firefox"),
            shown(SHOWN),
            opened("8", "dev.rextile.ba"),
            focused("dev.rextile.ba"),
            opened("9", "dev.rextile.bb"),
            focused("dev.rextile.bb"),
            // Made to float.
            Event::WindowMoved {
                address: "9".into()
            },
            Event::WindowMoved {
                address: "8".into()
            },
            Event::WindowClosed {
                address: "9".into()
            },
            opened("11", "dev.rextile.bc"),
            focused("dev.rextile.bc"),
            Event::TabShown(None),
            focused("firefox"),
            shown(SHOWN),
            focused("dev.rextile.bc"),
        ]
    );
    assert_eq!(event(wire::WINDOW_EVENT, "garbage"), Event::Other);
}

/// The daemon waits for much else, and drops the wait for an event whenever that comes first.
#[hegel::test]
fn reads_events_that_arrive_in_parts(tc: hegel::TestCase) {
    use hegel::generators::{integers, vecs};

    let windows: Vec<u32> = tc.draw(vecs(integers()).max_size(5));
    let payloads: Vec<String> = windows
        .iter()
        .map(|n| {
            let app = format!("dev.rextile.b{n}");
            let window = json!({"id": n, "type": "con", "name": "é", "pid": 1, "app_id": app});
            json!({"change": "focus", "container": window}).to_string()
        })
        .collect();
    let raw: Vec<u8> = payloads
        .iter()
        .flat_map(|payload| wire::encode(wire::WINDOW_EVENT, payload).unwrap())
        .collect();

    let parts = draw_parts(&tc, &raw);
    let sent = payloads.iter().map(|p| event(wire::WINDOW_EVENT, p));
    let sent: Vec<Event> = sent.collect();
    assert_eq!(
        read_parts(parts, |from| Events(Reader::new(from))).unwrap(),
        sent
    );
}

/// The sway whose socket answers; one left behind by a crash doesn't.
#[test]
fn finds_the_running_sway() {
    use std::os::unix::net::UnixListener;

    let runtime = scratch("sway-running");
    let live = runtime.join("sway-ipc.1000.1.sock");
    let _listener = UnixListener::bind(&live).unwrap();
    drop(UnixListener::bind(runtime.join("sway-ipc.1000.2.sock")).unwrap());
    let _other = UnixListener::bind(runtime.join("wayland-1")).unwrap();

    assert_eq!(Sway::running(&runtime).unwrap().socket, live);

    std::fs::remove_file(&live).unwrap();
    assert!(Sway::running(&runtime).is_none());
}

/// Every call, against a real sway.
#[tokio::test]
#[ignore = "needs a sway of its own; the sway-client check starts one"]
async fn drives_sway() {
    const PANE: &str = "dev.rextile.bprobe";
    let runtime = std::env::var("XDG_RUNTIME_DIR").unwrap();
    let sway = Sway::running(Path::new(&runtime)).unwrap();
    let mut events = sway.events().await.unwrap();
    let mut until = async |wanted: &dyn Fn(&Event) -> bool| {
        let waiting = async {
            loop {
                let event = events.next().await.unwrap().expect("sway is still there");
                if wanted(&event) {
                    return event;
                }
            }
        };
        tokio::time::timeout(PATIENCE, waiting).await.unwrap()
    };

    assert!(sway.focused().await.unwrap().is_none());
    assert!(sway.windows().await.unwrap().is_empty());
    assert!(sway.shown_tabs().await.unwrap().is_empty());

    sway.run(&format!("workspace {SHOWN}")).await.unwrap();
    until(&|e| *e == Event::TabShown(Some(SHOWN.into()))).await;
    assert_eq!(
        sway.shown_tabs().await.unwrap(),
        BTreeSet::from([SHOWN.to_string()])
    );

    sway.run(&format!("exec foot --app-id {PANE} sleep 60"))
        .await
        .unwrap();
    until(&|e| matches!(e, Event::WindowOpened { class, .. } if class == PANE)).await;
    until(&|e| matches!(e, Event::WindowFocused { class } if class == PANE)).await;
    assert_eq!(sway.focused().await.unwrap().unwrap().class, PANE);
    let windows = sway.windows().await.unwrap();
    assert_eq!(placed(&windows), [(PANE, Some(SHOWN))]);

    let window = &windows[0].address;
    let moved = format!("[con_id={window}] move container to workspace {HIDDEN}; workspace main");
    sway.run(&moved).await.unwrap();
    until(&|e| matches!(e, Event::WindowMoved { address } if address == window)).await;
    until(&|e| *e == Event::TabShown(None)).await;
    assert_eq!(
        placed(&sway.windows().await.unwrap()),
        [(PANE, Some(HIDDEN))]
    );
    assert!(sway.shown_tabs().await.unwrap().is_empty());

    // One failure among several commands is a failure.
    let refused = sway.run("nop; [con_id=999999] kill").await.unwrap_err();
    assert!(
        refused.to_string().contains("No matching node"),
        "{refused}"
    );

    sway.run(&format!("[con_id={window}] kill")).await.unwrap();
    until(&|e| matches!(e, Event::WindowClosed { address } if address == window)).await;
    assert!(sway.windows().await.unwrap().is_empty());
}

/// Any command survives sway's reading of it and the shell's, and gives sway nothing to replace
/// or to end it at.
#[hegel::test]
fn exec_passes_any_command_on(tc: hegel::TestCase) {
    use hegel::generators::text;

    let word: String = tc.draw(text());
    let word = word.replace('\0', "");
    let quoted = format!("'{}'", word.replace('\'', r"'\''"));
    let command = exec(&format!("printf %s {quoted}"));

    let shell = command.strip_prefix("exec ").unwrap();
    assert!(!shell.contains([';', ',']), "{shell}");
    assert_eq!(shell.matches('$').count(), 1, "{shell}");

    let ran = std::process::Command::new("sh")
        .args(["-c", shell])
        .output()
        .unwrap();
    assert_eq!(ran.stdout, word.as_bytes(), "{shell}");
}

/// Hiding a tab never leads to another tab, nor moves the user to another output.
#[hegel::test]
fn beneath_a_tab_is_the_users_own(tc: hegel::TestCase) {
    use hegel::generators::{booleans, sampled_from, vecs};

    let names = vec!["1", "2", "mail", SHOWN, HIDDEN];
    let mut held: Vec<&str> = tc.draw(vecs(sampled_from(names.clone())));
    held.sort();
    held.dedup();
    let screen = Screen(
        held.iter()
            .map(|name| Workspace {
                name: name.to_string(),
                output: tc.draw(sampled_from(vec!["left", "right"])).into(),
                visible: false,
                focused: false,
            })
            .collect(),
    );
    let replaced = tc
        .draw(booleans())
        .then(|| tc.draw(sampled_from(vec!["1", "2", "mail"])).to_string());

    let beneath = screen.beneath("left", replaced.clone());
    assert!(!is_workspace(&beneath));
    let on_left = |name: &str| screen.named(name).is_none_or(|w| w.output == "left");
    assert!(on_left(&beneath), "{beneath}");
    if let Some(replaced) = replaced.filter(|name| on_left(name)) {
        assert_eq!(beneath, replaced);
    }
}

/// Tabs on two outputs, against a real sway.
#[tokio::test]
#[ignore = "needs a sway of its own; the sway-client check starts one"]
async fn shows_tabs() {
    const PANE: &str = "dev.rextile.bshown";
    const LATE: &str = "dev.rextile.blate";
    // Names sway would read its own way.
    const MINE: &str = r#"my "own" $mod, 1; 2"#;

    let runtime = std::env::var("XDG_RUNTIME_DIR").unwrap();
    let sway = Sway::running(Path::new(&runtime)).unwrap();
    let foot = |class: &str| format!("foot --app-id '{class}' sleep 60");
    let opened = async |class: &str| {
        let opening = async {
            loop {
                let windows = sway.windows().await.unwrap();
                if let Some(window) = windows.into_iter().find(|w| w.class == class) {
                    return window;
                }
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
        };
        tokio::time::timeout(PATIENCE, opening).await.expect(class)
    };
    /// The visible workspace of each output, and whether it has the focus.
    async fn visible(sway: &Sway) -> Vec<(String, bool)> {
        let mut workspaces = sway.workspaces().await.unwrap();
        workspaces.retain(|w| w.visible);
        workspaces.sort_by(|a, b| a.output.cmp(&b.output));
        workspaces
            .into_iter()
            .map(|w| (w.name, w.focused))
            .collect()
    }
    let on = |name: &str, focused: bool| (name.to_string(), focused);

    sway.run("set $mod Mod4").await.unwrap();
    sway.run(&switch(MINE)).await.unwrap();
    assert_eq!(visible(&sway).await, [on(MINE, true)]);

    // An empty workspace, which sway forgets, comes back too.
    sway.show(SHOWN).await.unwrap();
    sway.show(SHOWN).await.unwrap();
    sway.spawn(&foot(PANE), PANE, SHOWN, Manner::Tiled)
        .await
        .unwrap();
    assert_eq!(opened(PANE).await.hidden.as_deref(), Some(SHOWN));
    assert_eq!(visible(&sway).await, [on(SHOWN, true)]);
    sway.hide(SHOWN).await.unwrap();
    sway.hide(SHOWN).await.unwrap();
    assert_eq!(visible(&sway).await, [on(MINE, true)]);

    // A window for a hidden tab opens there, and leaves the screen be.
    sway.spawn(&foot(LATE), LATE, HIDDEN, Manner::Tiled)
        .await
        .unwrap();
    let late = opened(LATE).await;
    assert_eq!(late.hidden.as_deref(), Some(HIDDEN));
    assert_eq!(visible(&sway).await, [on(MINE, true)]);
    sway.move_to(&late.address, SHOWN).await.unwrap();
    assert_eq!(opened(LATE).await.hidden.as_deref(), Some(SHOWN));
    assert_eq!(visible(&sway).await, [on(MINE, true)]);

    // A hidden tab shows on the focused output, wherever it was before.
    sway.run("create_output").await.unwrap();
    sway.run("focus output HEADLESS-2; workspace side")
        .await
        .unwrap();
    assert_eq!(visible(&sway).await, [on(MINE, false), on("side", true)]);
    sway.show(SHOWN).await.unwrap();
    assert_eq!(visible(&sway).await, [on(MINE, false), on(SHOWN, true)]);

    // Shown on the other output, it is focused there, and hidden without moving focus.
    sway.run("focus output HEADLESS-1").await.unwrap();
    sway.show(SHOWN).await.unwrap();
    assert_eq!(visible(&sway).await, [on(MINE, false), on(SHOWN, true)]);
    sway.run("focus output HEADLESS-1").await.unwrap();
    sway.hide(SHOWN).await.unwrap();
    assert_eq!(visible(&sway).await, [on(MINE, true), on("side", false)]);

    // The user's variables stay out of what runs.
    let proof = Path::new(&runtime).join("proof");
    let said = "a;b, $mod \\ \"q\"";
    sway.exec(&format!("printf %s '{said}' > {}", proof.display()))
        .await
        .unwrap();
    crate::testing::eventually("the command to run", || {
        std::fs::read_to_string(&proof).is_ok_and(|text| text == said)
    })
    .await;

    // A question's window floats over what is on screen, focused, each time it opens.
    for _ in 0..2 {
        sway.popup(&foot(PROMPT_CLASS), PROMPT_CLASS).await.unwrap();
        let prompt = opened(PROMPT_CLASS).await;
        assert_eq!(prompt.hidden, None);
        assert_eq!(sway.focused().await.unwrap().unwrap().class, PROMPT_CLASS);
        let tree: serde_json::Value = sway.ask(Kind::GetTree, "").await.unwrap();
        assert!(floats(&tree, PROMPT_CLASS), "{tree}");
        sway.close(&prompt.address).await.unwrap();
        while sway
            .windows()
            .await
            .unwrap()
            .iter()
            .any(|w| w.class == PROMPT_CLASS)
        {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    }

    for class in [PANE, LATE] {
        sway.close(&opened(class).await.address).await.unwrap();
    }
}

/// Windows float where asked and in the order asked, in a hidden tab too, and go back in the
/// layout.
#[tokio::test]
#[ignore = "needs a sway of its own; the sway-client check starts one"]
async fn floats_windows_in_order() {
    const TAB: &str = "rex-0000000c-0000000d";
    const OTHER: &str = "rex-0000000e-0000000f";
    let runtime = std::env::var("XDG_RUNTIME_DIR").unwrap();
    let sway = Sway::running(Path::new(&runtime)).unwrap();
    let blocks = ["tiled", "low", "high"].map(|name| format!("block:{name}"));
    open_panes(&sway, &blocks, TAB).await;
    let mut addresses = BTreeMap::new();
    for window in sway.windows().await.unwrap() {
        addresses.insert(window.class, window.address);
    }
    let [_, low, high] = blocks
        .each_ref()
        .map(|block| addresses[&block_class(block)].clone());

    // More than once: a frame from before it floats can cost a window its size.
    for shown in [TAB, OTHER].repeat(5) {
        sway.run(&switch(shown)).await.unwrap();
        let areas = [
            (&low, Area::from([0.1, 0.2, 0.5, 0.5])),
            (&high, Area::from([0.3, 0.3, 0.6, 0.6])),
        ];
        for (address, area) in &areas {
            sway.float(address, TAB, *area).await.unwrap();
        }
        for order in [[&low, &high], [&high, &low]] {
            let order = order.map(String::clone);
            sway.stack(TAB, &order).await.unwrap();

            let screen = sway.tree().await.unwrap();
            let workspace = screen.workspace(TAB).unwrap();
            let floating = workspace.floating_nodes.iter();
            let stacked: Vec<String> = floating.map(|node| node.id.to_string()).collect();
            assert_eq!(stacked, order, "back to front");
            // A window takes its new size once its program has drawn it.
            let placing = async {
                let [(low, under), (high, over)] = areas;
                while !(floats_in(&sway, low, TAB, under).await
                    && floats_in(&sway, high, TAB, over).await)
                {
                    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
                }
            };
            let placed = tokio::time::timeout(PATIENCE, placing).await;
            assert!(placed.is_ok(), "{:?}", sway.tree().await.unwrap());
            let visible = sway.shown_tabs().await.unwrap();
            assert_eq!(visible, BTreeSet::from([shown.to_string()]));
        }

        for address in [&low, &high] {
            sway.tile(address).await.unwrap();
        }
        let screen = sway.tree().await.unwrap();
        let tiled = layout::tiled(screen.workspace(TAB).unwrap());
        assert_eq!(tiled, BTreeSet::from(blocks.clone()));
    }

    for address in addresses.values() {
        sway.close(address).await.unwrap();
    }
}

/// A window opens as asked, whatever the last one of its class was.
#[tokio::test]
#[ignore = "needs a sway of its own; the sway-client check starts one"]
async fn opens_windows_tiled_or_floating() {
    const TAB: &str = "rex-00000010-00000011";
    const PANE: &str = "dev.rextile.bmanner";
    let runtime = std::env::var("XDG_RUNTIME_DIR").unwrap();
    let sway = Sway::running(Path::new(&runtime)).unwrap();
    let find = async || {
        let windows = sway.windows().await.unwrap();
        windows.into_iter().find(|w| w.class == PANE)
    };
    let pause = || tokio::time::sleep(std::time::Duration::from_millis(20));

    let manners = [
        Manner::Tiled,
        Manner::Floating,
        Manner::Floating,
        Manner::Tiled,
    ];
    for manner in manners {
        let foot = format!("foot --app-id {PANE} sleep 60");
        sway.spawn(&foot, PANE, TAB, manner).await.unwrap();
        let opening = async {
            loop {
                if let Some(window) = find().await {
                    return window;
                }
                pause().await;
            }
        };
        let window = tokio::time::timeout(PATIENCE, opening)
            .await
            .expect("it opens");
        assert_eq!(window.hidden.as_deref(), Some(TAB));
        let tree: serde_json::Value = sway.ask(Kind::GetTree, "").await.unwrap();
        assert_eq!(
            floats(&tree, PANE),
            manner == Manner::Floating,
            "{manner:?}"
        );

        sway.close(&window.address).await.unwrap();
        while find().await.is_some() {
            pause().await;
        }
    }
}

/// Whether a window floats in `area` of the tab, title bar included.
async fn floats_in(sway: &Sway, address: &str, tab: &str, area: Area) -> bool {
    let screen = sway.tree().await.unwrap();
    let workspace = screen.workspace(tab).unwrap();
    let mut nodes = workspace.floating_nodes.iter();
    let Some(node) = nodes.find(|n| n.id.to_string() == address) else {
        return false;
    };
    let (at, of) = (&node.rect, &workspace.rect);
    let title = node.deco_rect.height;
    let is = [
        (at.x - of.x) / of.width,
        (at.y - title - of.y) / of.height,
        at.width / of.width,
        (at.height + title) / of.height,
    ];
    let wanted = [area.x, area.y, area.width, area.height];
    is.iter().zip(wanted).all(|(is, w)| (is - w).abs() < 0.01)
}

/// Whether the window of `class` floats, in sway's tree.
fn floats(node: &serde_json::Value, class: &str) -> bool {
    if node["app_id"] == class {
        return node["type"] == "floating_con";
    }
    let within = |nodes: &str| node[nodes].as_array().into_iter().flatten();
    within("nodes")
        .chain(within("floating_nodes"))
        .any(|node| floats(node, class))
}

/// The panes' boxes as `tree` divides the screen, or `None` if one is too small for sway.
fn boxes(tree: &Tree, area: [f64; 4], out: &mut BTreeMap<String, [f64; 4]>) -> Option<()> {
    let [x, y, width, height] = area;
    let split = match tree {
        Tree::Leaf(block) => {
            out.insert(block.clone(), area);
            return (width >= 102.0 && height >= 62.0).then_some(());
        }
        Tree::Split(split) => split,
    };
    let (before, after) = match split.direction {
        Direction::Horizontal => {
            let cut = width * split.ratio;
            ([x, y, cut, height], [x + cut, y, width - cut, height])
        }
        Direction::Vertical => {
            let cut = height * split.ratio;
            ([x, y, width, cut], [x, y + cut, width, height - cut])
        }
    };
    boxes(&split.before, before, out)?;
    boxes(&split.after, after, out)
}

/// Open the panes there aren't yet: by the first case of a test, and kept for the others.
async fn open_panes(sway: &Sway, blocks: &[String], tab: &str) {
    let open = async |class: &str| {
        let windows = sway.windows().await.unwrap();
        windows.iter().any(|w| w.class == class)
    };
    for block in blocks {
        let class = block_class(block);
        if open(&class).await {
            continue;
        }
        // Else foot takes only a whole number of rows when it floats.
        let foot = format!("foot -o resize-by-cells=no --app-id {class} sleep 600");
        sway.spawn(&foot, &class, tab, Manner::Tiled).await.unwrap();
        while !open(&class).await {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    }
}

/// Only these blocks' panes in the shown tab, side by side; gives the class of the focused one.
async fn bring(sway: &Sway, blocks: &[String], tab: &str) -> String {
    let mut focused = None;
    for window in sway.windows().await.unwrap() {
        let block = class_block(&window.class).unwrap();
        if !blocks.contains(&block) {
            let away = format!(
                "[con_id={}] move container to workspace away",
                window.address
            );
            sway.run(&away).await.unwrap();
            continue;
        }
        sway.move_to(&window.address, tab).await.unwrap();
        sway.run(&format!("[con_id={}] focus", window.address))
            .await
            .unwrap();
        focused = Some(window.class);
    }
    focused.expect("a pane")
}

/// Whatever the panes were nested like, sway ends up with Rex's tree and sizes, also where the
/// tab is hidden, and with the focus where it was.
#[hegel::test(test_cases = 150)]
#[ignore = "needs a sway of its own; the sway-client check starts one"]
fn lays_out_any_tree(tc: hegel::TestCase) {
    use hegel::generators::{booleans, integers};

    const PANES: usize = 6;
    const TAB: &str = "rex-0000000a-0000000b";
    let blocks: Vec<String> = (0..PANES).map(|n| format!("block:laid{n}")).collect();
    let count = tc.draw(integers::<usize>().min_value(1).max_value(PANES));
    let tree = draw_tree(&tc, &blocks[..count]);
    let hidden = tc.draw(booleans());
    let own = tc.draw(booleans());
    // A pane that Rex has closed, and that is about to: maybe the focused one.
    let closing = count < PANES && tc.draw(booleans());
    let closing_focused = closing && tc.draw(booleans());

    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        let dir = std::env::var("XDG_RUNTIME_DIR").unwrap();
        let sway = Sway::running(Path::new(&dir)).unwrap();
        open_panes(&sway, &blocks, TAB).await;

        sway.show(TAB).await.unwrap();
        let there = count + usize::from(closing);
        let mut focused = Some(bring(&sway, &blocks[..there], TAB).await);
        if closing {
            let kept = if closing_focused { count } else { 0 };
            let class = block_class(&blocks[kept]);
            sway.run(&format!(r#"[app_id="^{class}$"] focus"#))
                .await
                .unwrap();
            focused = Some(class);
        }
        // The user nested them some other way since.
        if own {
            sway.run("splitv; move left").await.unwrap();
        }
        if hidden {
            sway.run("workspace main").await.unwrap();
            focused = None;
        }

        sway.arrange(TAB, &tree).await.unwrap();

        let screen = sway.tree().await.unwrap();
        let workspace = screen.workspace(TAB).expect("the tab's workspace");
        let held = Held::of(workspace, &tree).expect("the panes");
        assert!(held.matches(&tree), "{workspace:?}");
        assert_eq!(screen.focused().map(|w| w.class), focused);
        if closing {
            return;
        }

        let area = [0.0, 0.0, workspace.rect.width, workspace.rect.height];
        let mut wanted = BTreeMap::new();
        if boxes(&tree, area, &mut wanted).is_none() {
            return;
        }
        let placed = held.panes();
        for (block, [_, _, width, height]) in wanted {
            let pane = placed[block.as_str()];
            let got_width = pane.rect.width;
            let got_height = pane.rect.height + pane.deco_rect.height;
            // A pixel for each split above it.
            let near = |a: f64, b: f64| (a - b).abs() <= PANES as f64;
            assert!(
                near(got_width, width) && near(got_height, height),
                "{block}: {got_width}x{got_height}, not {width}x{height}"
            );
        }
        assert!(layout::resize(&held, &tree).is_empty(), "sized again");
    });
}

/// What the user does with keys reaches Rex, and Rex's answer changes nothing more. What sway
/// made of an arrangement, refused sizes and all, isn't taken for the user's doing.
#[hegel::test(test_cases = 100)]
#[ignore = "needs a sway of its own; the sway-client check starts one"]
fn tells_what_the_user_changed(tc: hegel::TestCase) {
    use hegel::generators::{integers, sampled_from, vecs};

    const PANES: usize = 5;
    const TAB: &str = "rex-0000000c-0000000d";
    const KEYS: [&str; 12] = [
        "move left",
        "move right",
        "move up",
        "move down",
        "resize grow width 40 px",
        "resize shrink width 40 px",
        "resize grow height 40 px",
        "resize shrink height 40 px",
        "layout toggle split",
        "splitv",
        "focus left",
        "focus down",
    ];
    let blocks: Vec<String> = (0..PANES).map(|n| format!("block:laid{n}")).collect();
    let count = tc.draw(integers::<usize>().min_value(1).max_value(PANES));
    let blocks = &blocks[..count];
    let tree = draw_tree(&tc, blocks);
    let keys = tc.draw(vecs(sampled_from(KEYS.to_vec())).max_size(5));
    let swapped = tc.draw(integers::<usize>().max_value(count - 1));

    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        let dir = std::env::var("XDG_RUNTIME_DIR").unwrap();
        let sway = Sway::running(Path::new(&dir)).unwrap();
        open_panes(&sway, blocks, TAB).await;
        sway.show(TAB).await.unwrap();
        bring(&sway, blocks, TAB).await;

        let first = tree.clone();
        let mut rex = tree;
        sway.arrange(TAB, &rex).await.unwrap();
        let told = sway.rearranged().await.unwrap();
        assert!(told.is_empty(), "an echo: {told:?}");

        let class = block_class(&blocks[swapped]);
        let mark = format!(r#"[app_id="^{class}$"] mark swapped"#);
        let swap = format!("{mark}; swap container with mark swapped");
        for key in keys.into_iter().chain([swap.as_str()]) {
            // Some do nothing here, as growing a pane that fills the tab.
            let _ = sway.run(key).await;
            for told in sway.rearranged().await.unwrap() {
                let intents = changes(&rex, &told.was, &told.now);
                assert!(!intents.is_empty(), "nothing to tell of {told:?}");
                rex = follow(rex, &intents);
            }

            let screen = sway.tree().await.unwrap();
            // Moved to another output: the daemon brings it home.
            let there = screen.workspace(TAB).map(layout::tiled);
            if there.is_none_or(|there| there.len() < count) {
                return;
            }
            let held = Held::of(screen.workspace(TAB).unwrap(), &rex).unwrap();
            let has = held.read().expect("no tabs");
            assert_eq!(has.leaves(), rex.leaves(), "{key}");
            assert!(has.nested_as(&rex), "{key}: {has:?}, not {rex:?}");
        }

        let before = sway.tree().await.unwrap();
        let workspace = before.workspace(TAB).unwrap();
        let built = !Held::of(workspace, &rex).unwrap().matches(&rex);
        let area = [0.0, 0.0, workspace.rect.width, workspace.rect.height];
        let fits = |tree| boxes(tree, area, &mut BTreeMap::new()).is_some();
        // What sway refused at first may fit now. Built anew, a pane can't be made as small as
        // moving another made it.
        if !fits(&first) || (built && !fits(&rex)) {
            return;
        }
        sway.arrange(TAB, &rex).await.unwrap();
        let after = sway.tree().await.unwrap();
        let spots = |screen: &Node| {
            let held = Held::of(screen.workspace(TAB).unwrap(), &rex).unwrap();
            let panes = held.panes();
            let spot = |node: &Node| [node.rect.width, node.rect.height + node.deco_rect.height];
            panes
                .into_iter()
                .map(|(block, node)| (block.to_string(), spot(node)))
                .collect::<Vec<_>>()
        };
        for ((block, was), (_, is)) in spots(&before).into_iter().zip(spots(&after)) {
            let moved = was.iter().zip(is).any(|(a, b)| (a - b).abs() > 6.0);
            assert!(
                !moved,
                "Rex's answer made {block} {is:?}, not {was:?}: {rex:?}"
            );
        }
    });
}

/// A move made a pane smaller than a command may: a rounding off, it stays as it is.
#[test]
fn a_pane_too_small_to_size_is_left_alone() {
    let pane = |block: &str, height: f64| Node {
        kind: "con".into(),
        rect: Rect {
            width: 500.0,
            height,
            ..Default::default()
        },
        pid: Some(1),
        app_id: Some(block_class(block)),
        ..Node::default()
    };
    let workspace = Node {
        kind: "workspace".into(),
        layout: "splitv".into(),
        rect: Rect {
            width: 500.0,
            height: 320.0,
            ..Default::default()
        },
        nodes: vec![pane("block:a", 35.0), pane("block:b", 285.0)],
        ..Node::default()
    };
    let tree = |ratio| {
        Tree::Split(Box::new(crate::model::Split {
            direction: Direction::Vertical,
            ratio,
            before: Tree::Leaf("block:a".into()),
            after: Tree::Leaf("block:b".into()),
        }))
    };
    let sized = |ratio| {
        let tree = tree(ratio);
        layout::resize(&Held::of(&workspace, &tree).unwrap(), &tree)
    };

    // 36 px of 320.
    assert!(sized(0.1125).is_empty(), "{:?}", sized(0.1125));
    assert_eq!(sized(0.5), ["[con_id=0] resize set height 160 px"]);
}

/// What of the windows [`FakeWm`] has to get right.
async fn seen(
    wm: &dyn Wm,
) -> (
    BTreeSet<(String, Option<String>)>,
    BTreeSet<String>,
    Option<String>,
) {
    let windows = wm.windows().await.unwrap().into_iter();
    let windows = windows.map(|w| (w.class, w.hidden)).collect();
    let shown = wm.shown_tabs().await.unwrap();
    let focused = wm.focused().await.unwrap();
    (windows, shown, focused.map(|w| w.class))
}

/// The daemon's tests rely on the fake: windows, tabs and the focus end up in it as in sway.
#[hegel::test(test_cases = 150)]
#[ignore = "needs a sway of its own; the sway-client check starts one"]
fn the_fake_does_as_sway_does(tc: hegel::TestCase) {
    use hegel::generators::{integers, sampled_from};

    const TABS: [&str; 2] = ["rex-0000000e-0000000a", "rex-0000000e-0000000b"];
    const STEPS: usize = 12;
    // Sway goes by the first tab a class was opened in, also once its window is gone.
    static OPENED: AtomicUsize = AtomicUsize::new(0);

    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        let dir = std::env::var("XDG_RUNTIME_DIR").unwrap();
        let sway = Sway::running(Path::new(&dir)).unwrap();
        let fake = FakeWm::default();
        // Of an earlier case or test, maybe on another output.
        for tab in sway.shown_tabs().await.unwrap() {
            sway.hide(&tab).await.unwrap();
        }
        sway.run("workspace main").await.unwrap();
        for window in sway.windows().await.unwrap() {
            sway.close(&window.address).await.unwrap();
        }
        settle(&sway, &fake).await;

        for _ in 0..tc.draw(integers::<usize>().min_value(4).max_value(STEPS)) {
            let what = [
                "spawn", "spawn", "show", "show", "hide", "move", "close", "focus", "take out",
                "release",
            ];
            let what = tc.draw(sampled_from(what.to_vec()));
            let tab = tc.draw(sampled_from(TABS.to_vec()));
            let open = fake.open();
            if open.is_empty()
                && matches!(what, "move" | "close" | "focus" | "take out" | "release")
            {
                continue;
            }
            // Sway then focuses a pane in it. The fake doesn't, for the daemon not to count on it.
            let again = fake.shown().as_deref() == Some(tab) && fake.focused_class().is_none();
            if what == "show" && again {
                continue;
            }
            let class = match what {
                "spawn" => {
                    let n = OPENED.fetch_add(1, Ordering::Relaxed);
                    block_class(&format!("block:twin{n}"))
                }
                "show" | "hide" => String::new(),
                _ => tc.draw(sampled_from(open)),
            };
            tc.note(&format!("{what} {class} {tab}"));
            // The user takes it to a workspace of their own, and looks at it there.
            if what == "take out" {
                let pane = format!(r#"[app_id="^{class}$"]"#);
                let there = format!("{pane} move container to workspace main; workspace main");
                sway.run(&format!("{there}; {pane} focus")).await.unwrap();

                fake.take_out(&class_block(&class).unwrap());
                fake.focus(Some(&class));
                if let Some(shown) = fake.shown() {
                    fake.hide(&shown).await.unwrap();
                }
                settle(&sway, &fake).await;
                continue;
            }
            for wm in [&sway as &dyn Wm, &fake] {
                let windows = wm.windows().await.unwrap();
                let window = windows.into_iter().find(|w| w.class == class);
                let address = window
                    .as_ref()
                    .map(|w| w.address.as_str())
                    .unwrap_or_default();
                match what {
                    "spawn" => {
                        let foot = format!("foot --app-id {class} sleep 600");
                        wm.spawn(&foot, &class, tab, Manner::Tiled).await.unwrap();
                    }
                    "show" => wm.show(tab).await.unwrap(),
                    "hide" => wm.hide(tab).await.unwrap(),
                    "move" => wm.move_to(address, tab).await.unwrap(),
                    "close" => wm.close(address).await.unwrap(),
                    "release" => wm.release(address).await.unwrap(),
                    // The daemon does so on screen only.
                    _ => {
                        let home = window.as_ref().and_then(|w| w.hidden.clone());
                        if fake.shown() == home {
                            wm.give_focus(address).await.unwrap();
                        }
                    }
                }
            }
            settle(&sway, &fake).await;
        }
    });
}

/// Wait until sway is as the fake is. Once it wasn't, not for long: hegel then looks for a
/// smaller case, which takes many.
async fn settle(sway: &Sway, fake: &FakeWm) {
    const BRIEFLY: Duration = Duration::from_millis(300);
    static DIFFERED: AtomicBool = AtomicBool::new(false);
    let patience = match DIFFERED.load(Ordering::Relaxed) {
        true => BRIEFLY,
        false => PATIENCE,
    };
    let deadline = Instant::now() + patience;
    let wanted = seen(fake).await;
    loop {
        let is = seen(sway).await;
        if is == wanted {
            return;
        }
        if Instant::now() > deadline {
            DIFFERED.store(true, Ordering::Relaxed);
            panic!("sway: {is:?}, the fake: {wanted:?}");
        }
        crate::testing::moment().await;
    }
}
