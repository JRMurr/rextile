//! The daemon against a Rex that changes its session when asked, and that Rex against the real
//! one.

use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use hegel::generators as gs;
use rex_client::control::{Control, Role, refused};
use rex_fake::model::{Layer, Model, Node, Window};
use serde_json::{Value, json};

use super::rig::{Rig, SESSION, one_session};
use crate::model::{Area, Direction, Half, Intent, SHELF, Split, Tree, block_class, workspace};
use crate::testing::{Answer, FakeWm, PATIENCE, scratch};
use crate::wm::Event;
use rextile_pane::ipc::{Rename, Request, send};

const LEFT: &str = "window:00000000-0000-0000-0000-00000000000a";
const RIGHT: &str = "window:00000000-0000-0000-0000-00000000000b";
/// Closer than this, places are the same.
const NOISE: f64 = 1e-9;

fn block(n: usize) -> String {
    format!("block:00000000-0000-0000-0000-{n:012}")
}

/// Blocks 1 and 2 side by side in one tab, and 3 over 4 in another.
fn two_tabs() -> Model {
    let pair = |direction: &str, before: usize, after: usize| {
        json!({"split": {"direction": direction, "ratio": 0.5,
            "before": {"block_id": block(before)}, "after": {"block_id": block(after)}}})
    };
    let tab = |id: &str, layout: Value| json!({"window_id": id, "layers": [{"kind": "tiled", "layout": layout}]});
    Model::of(&json!({
        "session_id": SESSION, "revision": 1,
        "windows": [tab(LEFT, pair("horizontal", 1, 2)), tab(RIGHT, pair("vertical", 3, 4))],
    }))
}

/// The same with panes 5 and 6 floating over the first tab, and 7 minimized in it.
fn with_floats() -> Model {
    let float = |n: usize, state: Option<&str>| {
        let at = n as f64 / 32.0;
        json!({"kind": "floating", "layer_id": format!("layer:{n}"), "state": state,
            "layout": {"rect": [at, at, 0.5, 0.5], "block_id": block(n)}})
    };
    let mut view = two_tabs().view();
    let layers = view["windows"][0]["layers"].as_array_mut().unwrap();
    layers.extend([float(5, None), float(6, None), float(7, Some("minimized"))]);
    Model::of(&view)
}

/// What the daemon and the test share of the fake Rex.
#[derive(Clone)]
struct Rex(Arc<Mutex<(Model, usize)>>);

impl Rex {
    fn model(&self) -> Model {
        self.0.lock().unwrap().0.clone()
    }

    /// How many changes were asked for, taken or not.
    fn asked(&self) -> usize {
        self.0.lock().unwrap().1
    }

    fn answer(&self, method: &str, payload: &Value) -> Answer {
        let (model, asked) = &mut *self.0.lock().unwrap();
        // How the test has another client make a change.
        if method == "session.set_label" {
            let request: Value = serde_json::from_str(payload["label"].as_str().unwrap()).unwrap();
            let _ = model.call(request["method"].as_str().unwrap(), &request["args"]);
            return Answer::Then(json!({}), vec![model.changed()]);
        }
        if method == "session.view" {
            return Answer::Ok(model.view());
        }
        if !method.starts_with("session.") || method == "session.attach_all" {
            return one_session(method, payload);
        }

        *asked += 1;
        match model.call(method, payload) {
            Ok(done) => Answer::Then(done, vec![model.changed()]),
            Err(code) => Answer::Refuse(code),
        }
    }
}

/// A daemon that has shown both tabs of [`two_tabs`].
async fn start(name: &str) -> (Rig, Rex) {
    start_with(name, two_tabs()).await
}

async fn start_with(name: &str, model: Model) -> (Rig, Rex) {
    let rex = Rex(Arc::new(Mutex::new((model, 0))));
    let asked = rex.clone();
    let rig = Rig::start(name, move |method, payload| asked.answer(method, payload)).await;
    show_all(&rig, &rex).await;
    (rig, rex)
}

async fn show_all(rig: &Rig, rex: &Rex) {
    rig.until(|listing| listing.contains(SESSION)).await;
    for window in rex.model().windows {
        send(&Request::Show(window.id)).await.unwrap();
    }
    settled(rig, rex).await;
}

fn tree(node: &Node) -> Tree {
    match node {
        Node::Block(block) => Tree::Leaf(block.clone()),
        Node::Split(split) => Tree::Split(Box::new(Split {
            direction: match split.direction.as_str() {
                "horizontal" => Direction::Horizontal,
                _ => Direction::Vertical,
            },
            ratio: split.ratio,
            before: tree(&split.before),
            after: tree(&split.after),
        })),
    }
}

/// The places of a view's blocks.
fn places(layout: &Value, into: &mut Vec<(String, [f64; 4])>) {
    if let Some(block) = layout["block_id"].as_str() {
        let rect = serde_json::from_value(layout["rect"].clone()).unwrap();
        return into.push((block.into(), rect));
    }
    places(&layout["split"]["before"], into);
    places(&layout["split"]["after"], into);
}

fn near(area: Area, rect: [f64; 4]) -> bool {
    let at = [area.x, area.y, area.width, area.height];
    at.iter().zip(rect).all(|(a, b)| (a - b).abs() < NOISE)
}

/// How the windows differ from what Rex has.
fn differs(wm: &FakeWm, model: &Model) -> Option<String> {
    let view = model.view();
    for (window, seen) in model
        .windows
        .iter()
        .zip(view["windows"].as_array().unwrap())
    {
        let tab = workspace(SESSION, &window.id);
        if let Some(tiled) = &window.tiled {
            let wanted = tree(tiled);
            let laid_out = wm.laid_out(&tab);
            if laid_out.as_ref() != Some(&wanted) {
                return Some(format!("{tab} is laid out as {laid_out:?}, not {wanted:?}"));
            }
            for block in tiled.blocks() {
                if wm.home(block).as_ref() != Some(&tab) {
                    return Some(format!("{block} is in {:?}, not {tab}", wm.home(block)));
                }
            }
        }

        let mut wanted = Vec::new();
        for layer in &seen["layers"].as_array().unwrap()[1..] {
            if layer["state"] != "minimized" {
                places(&layer["layout"], &mut wanted);
                continue;
            }
            let mut hidden = Vec::new();
            places(&layer["layout"], &mut hidden);
            for (block, _) in hidden {
                if wm.home(&block).is_some_and(|home| home != SHELF) {
                    return Some(format!("{block} is minimized in {:?}", wm.home(&block)));
                }
            }
        }
        let within = wm.classes(&tab);
        let floats: Vec<_> = wm
            .floats()
            .into_iter()
            .filter(|(c, _)| within.contains(c))
            .collect();
        let same = floats.len() == wanted.len()
            && floats
                .iter()
                .zip(&wanted)
                .all(|((class, area), (block, rect))| {
                    *class == block_class(block) && near(*area, *rect)
                });
        if !same {
            return Some(format!("{tab} floats {floats:?}, not {wanted:?}"));
        }
    }
    None
}

/// Wait until the windows are as Rex has them.
async fn settled(rig: &Rig, rex: &Rex) {
    let deadline = tokio::time::Instant::now() + PATIENCE;
    loop {
        assert!(!rig.daemon.is_finished(), "the daemon stopped");
        let listed = send(&Request::Ls).await;
        let Some(differs) = differs(&rig.wm, &rex.model()) else {
            listed.unwrap();
            return;
        };
        assert!(tokio::time::Instant::now() < deadline, "{differs}");
        tokio::time::sleep(Duration::from_millis(2)).await;
    }
}

async fn heard(rex: &Rex, before: usize) {
    let deadline = tokio::time::Instant::now() + PATIENCE;
    while rex.asked() == before {
        assert!(tokio::time::Instant::now() < deadline, "Rex wasn't asked");
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
}

/// Another client of Rex makes a change.
async fn elsewhere(method: &str, mut args: Value) {
    args["session_id"] = json!(SESSION);
    let request = json!({"method": method, "args": args});
    let rename = Rename {
        target: SESSION.into(),
        label: request.to_string(),
    };
    send(&Request::Rename(rename)).await.unwrap();
}

/// The daemon leaves a window alone while the user holds it, whatever happens meanwhile.
async fn hold(rig: &Rig, block: &str, over: Option<&str>) {
    rig.wm.hold(block, over);
    for _ in 0..2 {
        send(&Request::Ls).await.unwrap();
        send(&Request::Resized).await.unwrap();
        assert_eq!(rig.wm.home(block).as_deref(), over, "it was pulled away");
    }
}

fn beside(block: String, anchor: String) -> Intent {
    Intent::Move {
        block,
        anchor,
        direction: Direction::Vertical,
        half: Half::Before,
        ratio: None,
    }
}

#[tokio::test]
async fn a_pane_dropped_on_another_tab_moves_there_in_rex() {
    let (rig, rex) = start("drop-tab").await;
    let right = workspace(SESSION, RIGHT);

    hold(&rig, &block(1), Some(&right)).await;
    rig.wm.tell(Event::Arranged(beside(block(1), block(4))));

    heard(&rex, 0).await;
    settled(&rig, &rex).await;
    assert_eq!(rig.wm.home(&block(1)), Some(right));
    let [left, right] = &rex.model().windows[..] else {
        panic!("a tab is gone");
    };
    assert_eq!(left.tiled.as_ref().unwrap().blocks(), [block(2)]);
    assert_eq!(
        right.tiled.as_ref().unwrap().blocks(),
        [block(3), block(1), block(4)]
    );
}

/// Such as one dropped on a tab of another session.
#[tokio::test]
async fn a_pane_goes_home_if_rex_refuses_the_drop() {
    let (rig, rex) = start("drop-refused").await;

    hold(&rig, &block(1), Some("rex-ffffffff-ffffffff")).await;
    rig.wm.tell(Event::Arranged(beside(block(1), block(99))));

    heard(&rex, 0).await;
    settled(&rig, &rex).await;
    assert_eq!(rig.wm.home(&block(1)), Some(workspace(SESSION, LEFT)));
}

#[tokio::test]
async fn a_pane_dropped_outside_every_tab_goes_home() {
    let (rig, rex) = start("drop-nowhere").await;

    hold(&rig, &block(1), None).await;
    rig.wm.tell(Event::PaneDropped { block: block(1) });

    settled(&rig, &rex).await;
    assert_eq!(rex.asked(), 0);
}

/// Its release may go untold.
#[tokio::test]
async fn a_held_pane_goes_home_once_another_has_the_focus() {
    let (rig, rex) = start("drop-untold").await;
    hold(&rig, &block(1), Some(&workspace(SESSION, RIGHT))).await;

    rig.wm.tell(Event::WindowFocused {
        class: block_class(&block(1)),
    });
    assert_ne!(rig.wm.home(&block(1)), Some(workspace(SESSION, LEFT)));
    rig.wm.tell(Event::WindowFocused {
        class: "firefox".into(),
    });

    settled(&rig, &rex).await;
}

/// One dropped on another tab goes back to its place in its own.
#[tokio::test]
async fn a_float_dropped_outside_its_tab_goes_back_to_its_place() {
    let (rig, rex) = start("float-outside").await;
    let bounds = json!([0.1, 0.1, 0.5, 0.5]);
    elsewhere(
        "session.float_block",
        json!({"block_id": block(1), "bounds": bounds}),
    )
    .await;
    settled(&rig, &rex).await;

    hold(&rig, &block(1), Some(&workspace(SESSION, RIGHT))).await;
    rig.wm.drag(&block(1), [0.7, 0.7, 0.5, 0.5].into());

    settled(&rig, &rex).await;
}

/// A random request about the model's blocks and layers, some of them gone, some malformed.
fn draw_request(tc: &hegel::TestCase, model: &Model) -> (&'static str, Value) {
    let mut blocks = vec![block(99)];
    let mut layers = vec!["layer:00000000-0000-0000-0000-000000000099".to_string()];
    for window in &model.windows {
        for tree in window
            .tiled
            .iter()
            .chain(window.layers.iter().map(|l| &l.tree))
        {
            blocks.extend(tree.blocks().into_iter().map(str::to_string));
        }
        layers.extend(window.layers.iter().map(|l| l.id.clone()));
    }
    // The last is likelier to be there.
    let block = || {
        let at = tc.draw(gs::integers::<usize>().max_value(3 * blocks.len()));
        blocks[(at % blocks.len()).max(usize::from(at >= blocks.len()))].clone()
    };
    let layer = || tc.draw(gs::sampled_from(layers.clone()));
    let direction = || tc.draw(gs::sampled_from(vec!["horizontal", "vertical"]));
    let ratio = || f64::from(tc.draw(gs::integers::<u8>().max_value(10))) / 10.0;
    // Eighths add up exactly; some reach out of the tab.
    let bounds = || {
        let part = |low| f64::from(tc.draw(gs::integers::<u8>().min_value(low).max_value(6))) / 8.0;
        json!([part(0), part(0), part(0), part(1)])
    };

    let methods = vec![
        "session.move_block",
        "session.swap_blocks",
        "session.resize_pane",
        "session.float_block",
        "session.resize_layer",
        "session.raise_layer",
        "session.set_layer_state",
    ];
    let method = tc.draw(gs::sampled_from(methods));
    let args = match method {
        "session.move_block" => json!({
            "block_id": block(), "anchor_block_id": block(), "direction": direction(),
            "side": tc.draw(gs::sampled_from(vec!["before", "after"])), "ratio": ratio(),
        }),
        "session.swap_blocks" => json!({"block_id": block(), "other_block_id": block()}),
        "session.resize_pane" => json!({
            "direction": direction(), "before_block_id": block(), "after_block_id": block(),
            "ratio": ratio(),
        }),
        "session.float_block" => json!({"block_id": block(), "bounds": bounds()}),
        "session.resize_layer" => json!({"layer_id": layer(), "bounds": bounds()}),
        "session.raise_layer" => json!({"layer_id": layer()}),
        _ => json!({
            "layer_id": layer(), "focus": tc.draw(gs::booleans()),
            "state": tc.draw(gs::sampled_from(vec!["minimized", "normal"])),
        }),
    };
    (method, args)
}

/// Something that happens to the windows or the session.
async fn step(tc: &hegel::TestCase, rig: &mut Rig, rex: &Rex, pace: Pace) {
    // One picked up while an earlier change moves it does move.
    let take = async |rig: &Rig, block: &str, over: Option<&str>| match pace {
        Pace::Settling => hold(rig, block, over).await,
        Pace::Overlapping => rig.wm.hold(block, over),
    };
    let model = rex.model();
    let shown = |window: &Window| -> (Vec<String>, Vec<String>) {
        let own = |tree: &Node| -> Vec<String> {
            tree.blocks().into_iter().map(str::to_string).collect()
        };
        let layers = window.layers.iter().filter(|l| !l.minimized);
        (
            window.tiled.as_ref().map(own).unwrap_or_default(),
            layers.flat_map(|l| own(&l.tree)).collect(),
        )
    };
    let (tiled, floating): (Vec<_>, Vec<_>) = model.windows.iter().map(shown).unzip();
    let (tiled, floating) = (tiled.concat(), floating.concat());
    let any: Vec<String> = tiled.iter().chain(&floating).cloned().collect();
    let pick = |from: &[String]| tc.draw(gs::sampled_from(from.to_vec()));

    let what = tc.draw(gs::sampled_from(vec![
        "elsewhere",
        "elsewhere",
        "float",
        "minimize",
        "restore",
        "drag",
        "carry",
        "carry",
        "stray",
        "restart",
    ]));
    match what {
        "float" | "minimize" | "restore" => {
            let focus = (!any.is_empty()).then(|| block_class(&pick(&any)));
            rig.wm.focus(focus.as_deref());
            let request = match what {
                "float" => Request::Float,
                "minimize" => Request::Minimize,
                _ => Request::Restore,
            };
            tc.note(&format!("{what} with {focus:?} focused"));
            // One that can't be done is refused.
            let _ = send(&request).await;
        }
        "drag" if !floating.is_empty() => {
            let part =
                |low| f64::from(tc.draw(gs::integers::<i8>().min_value(low).max_value(12))) / 8.0;
            let (block, to) = (pick(&floating), [part(-4), part(-4), part(1), part(1)]);
            tc.note(&format!("drag {block} to {to:?}"));
            rig.wm.drag(&block, to.into());
        }
        "stray" if !floating.is_empty() => {
            let block = pick(&floating);
            let over = workspace(SESSION, tc.draw(gs::sampled_from(vec![LEFT, RIGHT])));
            tc.note(&format!("drag {block} over {over}"));
            take(rig, &block, Some(&over)).await;
            rig.wm.drag(&block, [0.5, 0.5, 0.25, 0.25].into());
        }
        "carry" if tiled.len() > 1 => {
            let block = pick(&tiled);
            // Rex refuses the last, as one of another session.
            let others = [&tiled[..], &[self::block(99)]].concat();
            let other = pick(&others);
            let [left, right] = [LEFT, RIGHT].map(|tab| Some(workspace(SESSION, tab)));
            let over = tc.draw(gs::sampled_from(vec![left, right, None]));
            tc.note(&format!("carry {block} over {over:?}, to {other}"));
            take(rig, &block, over.as_deref()).await;
            let before = rex.asked();
            if over.is_none() || block == other {
                rig.wm.tell(Event::PaneDropped { block });
                return;
            }
            rig.wm.tell(Event::Arranged(match tc.draw(gs::booleans()) {
                true => Intent::Swap { block, other },
                false => beside(block, other),
            }));
            heard(rex, before).await;
        }
        "restart" => {
            tc.note("restart");
            // What it hasn't heard by then is lost.
            settled(rig, rex).await;
            rig.restart().await;
            show_all(rig, rex).await;
        }
        _ => {
            let (method, args) = draw_request(tc, &model);
            tc.note(&format!("elsewhere {method} {args}"));
            elsewhere(method, args).await;
        }
    }
}

/// Whether each step waits for the one before it to be over.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Pace {
    Settling,
    Overlapping,
}

#[hegel::test(test_cases = 20)]
fn the_windows_follow_rex(tc: hegel::TestCase) {
    follow(&tc);
}

#[hegel::test(test_cases = 150)]
#[ignore = "takes a while; the rextile-rex check runs it"]
fn the_windows_follow_rex_through_anything(tc: hegel::TestCase) {
    follow(&tc);
}

/// Whatever the user and other clients do, the windows end up as Rex has them.
fn follow(tc: &hegel::TestCase) {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        let first = match tc.draw(gs::booleans()) {
            true => with_floats(),
            false => two_tabs(),
        };
        let pace = tc.draw(gs::sampled_from(vec![Pace::Settling, Pace::Overlapping]));
        let (mut rig, rex) = start_with("anything", first).await;
        for _ in 0..tc.draw(gs::integers::<usize>().min_value(1).max_value(10)) {
            step(tc, &mut rig, &rex, pace).await;
            if pace == Pace::Settling {
                settled(&rig, &rex).await;
            }
        }
        settled(&rig, &rex).await;
        rig.daemon.abort();
    });
}

/// What a change can alter, without the IDs that Rex makes up.
fn outline(model: &Model) -> Vec<Window> {
    let mut windows = model.windows.clone();
    for layer in windows.iter_mut().flat_map(|w| &mut w.layers) {
        layer.id.clear();
    }
    windows
}

/// Bring back the minimized layers of `fake` that a focused block went to.
fn refocus(fake: &mut Model, real: &Model, args: &Value) {
    let named = ["block_id", "other_block_id", "anchor_block_id"];
    let named: Vec<&str> = named.iter().filter_map(|key| args[key].as_str()).collect();
    for (fake, real) in fake.windows.iter_mut().zip(&real.windows) {
        let took = |layer: &Layer| layer.tree.blocks().iter().any(|b| named.contains(b));
        // Rex needs to bring no other back then.
        let shown = real.layers.iter().any(|l| took(l) && !l.minimized);
        let instead = fake.tiled.is_none() && shown;
        for (fake, real) in fake.layers.iter_mut().zip(&real.layers) {
            if instead || took(fake) && !real.minimized {
                fake.minimized = real.minimized;
            }
        }
    }
}

/// The fake Rex takes, refuses and changes what the real one does.
#[test]
#[ignore = "needs rex; the rextile-rex check runs it"]
fn the_fake_does_as_rex_does() {
    let dir = scratch("real-rex");
    let endpoint = format!("unix://{}", dir.join("rex.sock").display());
    std::fs::write(dir.join("init.lua"), "").unwrap();
    let _server = Server(
        Command::new("rex")
            .args(["server", "run", "--listen", &endpoint, "--state-dir"])
            .arg(dir.join("state"))
            .arg("--config")
            .arg(dir.join("init.lua"))
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap(),
    );

    let settings = hegel::Settings::new().test_cases(100);
    let case = |tc: hegel::TestCase| {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(compare(&tc, &endpoint));
    };
    hegel::Hegel::new(case).settings(settings).run();
}

/// A Rex server that ends with the test.
struct Server(Child);

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

async fn compare(tc: &hegel::TestCase, endpoint: &str) {
    let server = rex_client::Server::parse(endpoint);
    let deadline = tokio::time::Instant::now() + PATIENCE;
    let (control, _events): (Control, _) = loop {
        match Control::subscribe(&server, Role::Other).await {
            Ok(open) => break open,
            Err(err) => assert!(tokio::time::Instant::now() < deadline, "{err:#}"),
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    };
    let attach = async || {
        let all = json!({"event_scope": "session"});
        let _: Value = control.call("session.attach_all", all).await.unwrap();
    };
    attach().await;
    // Of an earlier case, which may have ended midway.
    let left: Value = control.call("session.list", json!({})).await.unwrap();
    for session in left["sessions"].as_array().into_iter().flatten() {
        let session = json!({"session_id": session["session_id"]});
        let _: Value = control.call("session.destroy", session).await.unwrap();
    }

    let shell = json!({"block": {
        "flavor": "com.superlogical.terminal.shell",
        // The sandbox has no login shell.
        "options": {"shell": "none", "command": ["sleep", "1000"]},
    }});
    let pair = json!({"split": {"direction": "horizontal", "before": shell, "after": shell}});
    let made: Value = control
        .call(
            "session.create",
            json!({"label": "real", "initial_windows": [{"layout": pair}, {"layout": pair}]}),
        )
        .await
        .unwrap();
    attach().await;
    let session = json!({"session_id": made["session_id"]});
    let view = async || {
        Model::of(
            &control
                .call::<Value>("session.view", &session)
                .await
                .unwrap(),
        )
    };

    let mut real = view().await;
    for _ in 0..10 {
        // Its layers' IDs are Rex's own.
        let mut fake = real.clone();
        let (method, mut args) = draw_request(tc, &real);
        args["session_id"] = made["session_id"].clone();
        tc.note(&format!("{method} {args}"));

        let done = control.call::<Value>(method, &args).await;
        match (done, fake.call(method, &args)) {
            (Ok(_), Ok(_)) => {}
            (Err(err), Err(code)) => assert!(refused(&err, code), "{code}, not {err:#}"),
            (real, fake) => panic!("Rex: {real:?}, the fake: {fake:?}"),
        }
        real = view().await;
        refocus(&mut fake, &real, &args);
        assert_eq!(outline(&fake), outline(&real));
    }
}
