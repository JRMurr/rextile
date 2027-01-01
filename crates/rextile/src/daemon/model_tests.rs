//! The daemon against a Rex that changes its session when asked, and that Rex against the real
//! one.

use std::collections::{BTreeSet, VecDeque};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use hegel::generators as gs;
use rex_client::control::{Control, Role, refused};
use rex_fake::model::{Layer, Model, Node, Window};
use serde_json::{Value, json};

use super::TICK;
use super::endings::MOST_ENDS;
use super::rig::{Clock, Rig, SESSION, SPAWN_TIMEOUT, one_session};
use crate::model::{
    Area, Direction, Half, Intent, SHELF, Split, Tree, block_class, class_block, workspace,
};
use crate::testing::{
    Answer, FakeWm, PATIENCE, Speed, Trace, eventually, log, logged, moment, now, scratch, simulate,
};
use crate::wm::{Event, Rearranged, Wm};
use rextile_ipc::{MoveTab, Rename, Request, RunAction, Side, send};

const LEFT: &str = "window:00000000-0000-0000-0000-00000000000a";
const RIGHT: &str = "window:00000000-0000-0000-0000-00000000000b";
/// No tab has it.
const GONE: &str = "window:00000000-0000-0000-0000-000000000099";
const IDLE: &str = "idle";
const FOCUS: &str = "session.focus_block";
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
struct Rex(Arc<Mutex<Held>>);

struct Held {
    model: Model,
    /// How many requests came, of any kind.
    requests: usize,
    /// How many changes were asked for, taken or not. The focus is none.
    asked: usize,
    /// The blocks Rex was asked to focus.
    focused: Vec<String>,
    line: Line,
    /// How long it takes over its next answers, over and over.
    delays: VecDeque<Duration>,
    /// How long the next action runs.
    action: Option<Duration>,
    /// What that queues.
    queues: Vec<Value>,
    /// The method it refuses.
    refuses: Option<&'static str>,
}

/// The connection to Rex.
#[derive(PartialEq)]
enum Line {
    Up,
    /// It drops at the next request.
    Dropping,
    /// Up, but an action runs, and the focus calls wait for it: these so far.
    Busy(Vec<Value>),
}

impl Rex {
    fn model(&self) -> Model {
        self.0.lock().unwrap().model.clone()
    }

    /// The blocks Rex was asked to focus since the last look.
    fn told(&self) -> Vec<String> {
        std::mem::take(&mut self.0.lock().unwrap().focused)
    }

    fn requests(&self) -> usize {
        self.0.lock().unwrap().requests
    }

    fn asked(&self) -> usize {
        self.0.lock().unwrap().asked
    }

    /// Lose the connection to the daemon, and have another client make a change meanwhile.
    async fn drop_line(&self, method: &str, mut args: Value) {
        self.0.lock().unwrap().line = Line::Dropping;
        // Any request: its answer never comes.
        let _ = send(&Request::NewTab(SESSION.into())).await;
        args["session_id"] = json!(SESSION);
        let _ = self.0.lock().unwrap().model.call(method, &args);
    }

    fn answer_late(&self, method: &str, payload: &Value) -> Answer {
        log(|| format!("Rex is asked {method} {payload}"));
        self.0.lock().unwrap().requests += 1;
        if method == "client.action" {
            let held = &mut *self.0.lock().unwrap();
            let time = held.action.take().unwrap_or_default();
            let done = json!({"client_actions": std::mem::take(&mut held.queues)});
            return Answer::After(time, Box::new(Answer::Ok(done)));
        }
        let answer = self.answer(method, payload);
        let delays = &mut self.0.lock().unwrap().delays;
        delays.rotate_left(delays.len().min(1));
        match delays.back() {
            Some(&delay) => Answer::After(delay, Box::new(answer)),
            None => answer,
        }
    }

    fn answer(&self, method: &str, payload: &Value) -> Answer {
        let held = &mut *self.0.lock().unwrap();
        let (model, asked, line) = (&mut held.model, &mut held.asked, &mut held.line);
        if method == FOCUS {
            let block = payload["block_id"].as_str().unwrap();
            held.focused.push(block.into());
        }
        if held.refuses == Some(method) {
            return Answer::Refuse("not_found");
        }
        if *line == Line::Dropping {
            *line = Line::Up;
            return Answer::HangUp;
        }
        if let Line::Busy(waiting) = line {
            if method == FOCUS {
                waiting.push(payload.clone());
                return Answer::Silence;
            }
            // How the test ends the action.
            if method == "session.set_label" && payload["label"] == IDLE {
                let [first] = &waiting[..] else {
                    panic!("not one focus call waits: {waiting:?}");
                };
                let done = model.call(FOCUS, first).unwrap();
                *line = Line::Up;
                return Answer::Late(done, json!({}), vec![model.changed()]);
            }
        }
        // How the test has another client make a change.
        if method == "session.set_label" {
            let request: Value = serde_json::from_str(payload["label"].as_str().unwrap()).unwrap();
            let _ = model.call(request["method"].as_str().unwrap(), &request["args"]);
            return Answer::Then(json!({}), vec![model.changed()]);
        }
        if method == "session.view" {
            return Answer::Ok(model.view());
        }
        let changes = method.starts_with("session.") && !method.starts_with("session.attach");
        if !changes && !matches!(method, "block.close" | "client.undo_close") {
            return one_session(method, payload);
        }

        *asked += usize::from(method != FOCUS);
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
    let rex = Rex(Arc::new(Mutex::new(Held {
        model,
        requests: 0,
        asked: 0,
        focused: Vec::new(),
        line: Line::Up,
        delays: VecDeque::new(),
        action: None,
        queues: Vec::new(),
        refuses: None,
    })));
    let asked = rex.clone();
    let clock = Clock::stop();
    let mut rig = Rig::start(name, move |method, payload| {
        asked.answer_late(method, payload)
    })
    .await;
    rig.clock = Some(clock);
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
    let blocks: BTreeSet<String> = model
        .windows
        .iter()
        .flat_map(Window::blocks)
        .map(block_class)
        .collect();
    let mut open = BTreeSet::new();
    for class in wm.open() {
        if !blocks.contains(&class) {
            return Some(format!("{class} is open, and its block gone"));
        }
        if !open.insert(class.clone()) {
            return Some(format!("{class} is open twice"));
        }
    }

    let view = model.view();
    for (window, seen) in model
        .windows
        .iter()
        .zip(view["windows"].as_array().unwrap())
    {
        let tab = workspace(SESSION, &window.id);
        // Its windows open once it is shown. One the user dragged may be sent there before.
        if !wm.has_shown(&tab) {
            let own: BTreeSet<String> = window.blocks().into_iter().map(block_class).collect();
            let open = wm.classes(&tab);
            if !open.is_subset(&own) {
                return Some(format!("{tab} has {open:?}, not of {own:?}"));
            }
            continue;
        }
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

    let focused = wm.focused_class().as_deref().and_then(class_block)?;
    let mut windows = model.windows.iter();
    let tab = windows.find(|w| w.blocks().contains(&focused.as_str()))?;
    let rexs = model.focused(&tab.id);
    let at_home = wm.home(&focused) == Some(workspace(SESSION, &tab.id));
    (at_home && rexs != Some(&focused)).then(|| format!("{focused} has the focus, not {rexs:?}"))
}

/// How long the daemon has to act in each second of its clock.
const TICK_MOMENTS: usize = 2;
/// How long a slow Rex takes over an answer.
const SLOW: Duration = Duration::from_millis(400);
/// How long the daemon may take, by its clock: windows may not open, and Rex may be away.
const LONGEST: Duration = Duration::from_secs(30);

/// Wait until the windows are as Rex has them, and it is asked for nothing more.
async fn settled(rig: &Rig, rex: &Rex) {
    let clock = rig.clock.as_ref().expect("a stopped clock");
    let deadline = tokio::time::Instant::now() + LONGEST;
    // How many requests Rex had as the windows were like that.
    let mut alike = None;
    loop {
        assert!(!rig.daemon.is_finished(), "the daemon stopped");
        // However long it takes them.
        while rig.wm.coming() > 0 {
            rig.wm.arrive(0);
        }
        while rig.wm.going() > 0 {
            rig.wm.depart(0);
        }
        let listed = send(&Request::Ls).await;
        if rig.wm.coming() + rig.wm.going() > 0 {
            continue;
        }
        let differs = differs(&rig.wm, &rex.model());
        // It answers any within a tick.
        let requests = differs.is_none().then(|| rex.requests());
        if requests.is_some() {
            listed.unwrap();
            if alike == requests {
                return;
            }
        }
        alike = requests;
        let why = differs.as_deref().unwrap_or("Rex is asked on and on");
        assert!(tokio::time::Instant::now() < deadline, "{why}");
        for _ in 0..TICK_MOMENTS {
            moment().await;
        }
        // It may take the daemon to give up on something.
        clock.pass(TICK).await;
    }
}

async fn heard(rex: &Rex, before: usize) {
    let deadline = now() + PATIENCE;
    while rex.asked() == before {
        assert!(now() < deadline, "Rex wasn't asked");
        moment().await;
    }
}

/// Another client of Rex makes a change.
async fn elsewhere(method: &str, args: Value) {
    ask(method, args).await.unwrap();
}

async fn ask(method: &str, mut args: Value) -> anyhow::Result<Value> {
    args["session_id"] = json!(SESSION);
    let request = json!({"method": method, "args": args});
    let rename = Rename {
        target: SESSION.into(),
        label: request.to_string(),
    };
    send(&Request::Rename(rename)).await
}

/// Wait until the daemon has its connection to Rex again.
async fn back_up(rig: &Rig) {
    let clock = rig.clock.as_ref().expect("a stopped clock");
    let deadline = tokio::time::Instant::now() + LONGEST;
    while ask("nothing", json!({})).await.is_err() {
        assert!(tokio::time::Instant::now() < deadline, "Rex stays away");
        clock.pass(TICK).await;
    }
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

/// On its way through another workspace it may have been moved.
#[tokio::test]
async fn a_float_brought_back_is_placed_as_in_rex() {
    let (rig, rex) = start_with("back-float", with_floats()).await;

    rig.wm.take_out(&block(5));
    rig.wm.focus(Some(&block_class(&block(5))));
    send(&Request::Back).await.unwrap();

    settled(&rig, &rex).await;
}

/// Such as when the connection drops as the daemon tells it.
#[tokio::test]
async fn a_float_goes_back_if_rex_isnt_told_of_the_drag() {
    let (rig, rex) = start_with("untold-float", with_floats()).await;

    rex.0.lock().unwrap().line = Line::Dropping;
    rig.wm.drag(&block(5), [0.5, 0.5, 0.25, 0.25].into());

    back_up(&rig).await;
    settled(&rig, &rex).await;
}

/// Rex brings it back once the tab has nothing else to show, as when the last shell exits.
#[tokio::test]
async fn a_minimized_pane_left_alone_gets_the_focus() {
    let (rig, rex) = start_with("left-alone", with_floats()).await;
    rig.wm.show(&workspace(SESSION, LEFT)).await.unwrap();
    rig.wm.focus(Some(&block_class(&block(6))));
    send(&Request::Minimize).await.unwrap();

    for n in [7, 1, 2, 5] {
        elsewhere("block.close", json!({"block_id": block(n)})).await;
    }
    settled(&rig, &rex).await;

    assert_eq!(rig.wm.focused_class(), Some(block_class(&block(6))));
}

async fn focus_elsewhere(rig: &Rig, rex: &Rex, n: usize) {
    elsewhere(FOCUS, json!({"block_id": block(n)})).await;
    settled(rig, rex).await;
}

#[tokio::test]
async fn focusing_a_window_focuses_its_block_in_rex() {
    let (rig, rex) = start_with("focus-told", with_floats()).await;

    for (tab, n) in [(LEFT, 1), (LEFT, 5), (LEFT, 2), (RIGHT, 3)] {
        rig.wm.show(&workspace(SESSION, tab)).await.unwrap();
        rig.wm.focus(Some(&block_class(&block(n))));

        let told = || rex.model().focused(tab) == Some(&block(n));
        eventually("Rex to hear of the focus", || {
            told() && rex.model().active() == Some(tab)
        })
        .await;
        settled(&rig, &rex).await;
        assert_eq!(rig.wm.focused_class(), Some(block_class(&block(n))));
    }
}

/// As a holding down of a focus key has it.
#[tokio::test]
async fn quick_changes_of_the_focus_settle_on_the_last() {
    let (rig, rex) = start("focus-quick").await;
    rig.wm.show(&workspace(SESSION, LEFT)).await.unwrap();

    for n in [1, 2].into_iter().cycle().take(21) {
        rig.wm.focus(Some(&block_class(&block(n))));
        tokio::task::yield_now().await;
    }

    settled(&rig, &rex).await;
    assert_eq!(rig.wm.focused_class(), Some(block_class(&block(1))));
}

/// Rex answers a focus call only once an action that runs is over.
#[tokio::test]
async fn a_late_answer_leaves_the_focus_where_the_user_moved_it() {
    let (rig, rex) = start("focus-late").await;
    rig.wm.show(&workspace(SESSION, LEFT)).await.unwrap();
    rig.wm.focus(Some(&block_class(&block(1))));
    settled(&rig, &rex).await;

    rex.0.lock().unwrap().line = Line::Busy(Vec::new());
    rig.wm.focus(Some(&block_class(&block(2))));
    let waiting = || match &rex.0.lock().unwrap().line {
        Line::Busy(waiting) => waiting.len(),
        _ => 0,
    };
    eventually("a focus call", || waiting() == 1).await;
    for n in [1, 2, 1] {
        rig.wm.focus(Some(&block_class(&block(n))));
        // It answers others, and reads the session meanwhile.
        elsewhere("session.new_window", json!({"layout": shell()})).await;
        send(&Request::Ls).await.unwrap();
    }

    let idle = Rename {
        target: SESSION.into(),
        label: IDLE.into(),
    };
    send(&Request::Rename(idle)).await.unwrap();
    settled(&rig, &rex).await;
    assert_eq!(rig.wm.focused_class(), Some(block_class(&block(1))));
}

#[tokio::test]
async fn the_focus_follows_rexs_within_the_tab_the_user_is_in() {
    let (rig, rex) = start_with("focus-follows", with_floats()).await;
    rig.wm.show(&workspace(SESSION, LEFT)).await.unwrap();
    rig.wm.focus(Some(&block_class(&block(1))));
    settled(&rig, &rex).await;

    for n in [2, 5, 1] {
        focus_elsewhere(&rig, &rex, n).await;
        assert_eq!(rig.wm.focused_class(), Some(block_class(&block(n))));
    }
}

/// Another client may have moved it.
#[tokio::test]
async fn rexs_focus_leaves_a_user_elsewhere_be() {
    let (rig, rex) = start("focus-elsewhere").await;
    let left = workspace(SESSION, LEFT);
    rig.wm.show(&left).await.unwrap();
    rig.wm.focus(Some(&block_class(&block(1))));
    settled(&rig, &rex).await;

    focus_elsewhere(&rig, &rex, 4).await;
    focus_elsewhere(&rig, &rex, 3).await;
    assert_eq!(rig.wm.focused_class(), Some(block_class(&block(1))));
    assert_eq!(rig.wm.shown(), Some(left));

    rig.wm.focus(Some("firefox"));
    elsewhere(FOCUS, json!({"block_id": block(2)})).await;
    send(&Request::Ls).await.unwrap();
    assert_eq!(rig.wm.focused_class().as_deref(), Some("firefox"));
}

#[tokio::test]
async fn a_focus_moved_while_rex_is_away_is_told_once_it_is_back() {
    let (rig, rex) = start("focus-away").await;
    rig.wm.show(&workspace(SESSION, LEFT)).await.unwrap();
    rig.wm.focus(Some(&block_class(&block(1))));
    settled(&rig, &rex).await;

    rex.drop_line(FOCUS, json!({"block_id": block(3)})).await;
    rig.wm.focus(Some(&block_class(&block(2))));

    back_up(&rig).await;
    settled(&rig, &rex).await;
    assert_eq!(rig.wm.focused_class(), Some(block_class(&block(2))));
    assert_eq!(rex.model().active(), Some(LEFT));
}

/// A tab that never was on screen, with three panes, of which Rex has the second focused.
async fn unopened(rig: &Rig, rex: &Rex) -> (String, Vec<String>) {
    elsewhere("session.new_window", json!({"layout": shell()})).await;
    let tab = rex.model().windows[2].id.clone();
    let blocks = || -> Vec<String> {
        let model = rex.model();
        let blocks = model.windows[2].blocks().into_iter();
        blocks.map(str::to_string).collect()
    };
    for _ in 0..2 {
        let args = json!({"anchor_id": blocks().last(), "layout": shell()});
        elsewhere("session.new_split", args).await;
    }
    elsewhere(FOCUS, json!({"block_id": blocks()[1]})).await;
    settled(rig, rex).await;
    rex.told();
    (tab, blocks())
}

/// Each window that opens takes the focus.
#[tokio::test]
async fn a_tab_opens_on_the_pane_rex_has_focused() {
    let (rig, rex) = start("open-focus").await;
    let (tab, blocks) = unopened(&rig, &rex).await;

    send(&Request::Show(tab)).await.unwrap();
    settled(&rig, &rex).await;
    assert_eq!(rig.wm.focused_class(), Some(block_class(&blocks[1])));
    let told = rex.told();
    assert!(told.iter().all(|block| *block == blocks[1]), "{told:?}");
}

#[tokio::test]
async fn a_tab_first_shown_by_hand_opens_on_the_pane_rex_has_focused() {
    let (rig, rex) = start("open-by-hand").await;
    let (tab, blocks) = unopened(&rig, &rex).await;

    rig.wm.show(&workspace(SESSION, &tab)).await.unwrap();
    settled(&rig, &rex).await;
    assert_eq!(rig.wm.focused_class(), Some(block_class(&blocks[1])));
}

#[tokio::test]
async fn a_pane_focused_while_others_open_keeps_the_focus() {
    let (rig, rex) = start("open-pick").await;
    let (tab, blocks) = unopened(&rig, &rex).await;
    rig.wm.set_speed(Speed::Held);
    send(&Request::Show(tab.clone())).await.unwrap();
    rig.wm.arrive(0);
    rig.wm.arrive(0);
    send(&Request::Ls).await.unwrap();
    let open = rig.wm.classes(&workspace(SESSION, &tab));
    let first = blocks.iter().find(|b| {
        let class = block_class(b);
        open.contains(&class) && rig.wm.focused_class() != Some(class)
    });
    let first = first.unwrap();
    // Until the daemon has heard which windows took the focus as they opened.
    for _ in 0..5 {
        send(&Request::Ls).await.unwrap();
        moment().await;
    }

    rig.wm.focus(Some(&block_class(first)));
    eventually("Rex to hear of it", || {
        rex.model().focused(&tab) == Some(first)
    })
    .await;
    settled(&rig, &rex).await;
    assert_eq!(rig.wm.focused_class(), Some(block_class(first)));
}

/// Shown by the daemon, a tab has the focus where Rex has it; by hand, where it was last here.
#[tokio::test]
async fn a_hidden_tab_comes_back_on_the_pane_rex_has_focused() {
    let (rig, rex) = start("show-focus").await;
    let left = workspace(SESSION, LEFT);
    rig.wm.show(&left).await.unwrap();
    rig.wm.focus(Some(&block_class(&block(1))));
    settled(&rig, &rex).await;

    for (request, n) in [
        (Request::Show(LEFT.into()), 2),
        (Request::Toggle(Some(LEFT.into())), 1),
    ] {
        rig.wm.hide(&left).await.unwrap();
        focus_elsewhere(&rig, &rex, n).await;
        rex.told();
        send(&request).await.unwrap();
        settled(&rig, &rex).await;
        assert_eq!(rig.wm.focused_class(), Some(block_class(&block(n))));
        assert_eq!(rex.told(), [""; 0], "Rex had it so");
    }

    rig.wm.hide(&left).await.unwrap();
    focus_elsewhere(&rig, &rex, 2).await;
    rig.wm.show(&left).await.unwrap();
    settled(&rig, &rex).await;
    assert_eq!(rig.wm.focused_class(), Some(block_class(&block(1))));
    assert_eq!(rex.model().focused(LEFT), Some(block(1).as_str()));
}

/// The user took its window out of the tab.
#[tokio::test]
async fn a_tab_without_the_window_of_rexs_pane_keeps_the_window_managers_choice() {
    let (rig, rex) = start("show-stray").await;
    let left = workspace(SESSION, LEFT);
    rig.wm.show(&left).await.unwrap();
    rig.wm.focus(Some(&block_class(&block(1))));
    settled(&rig, &rex).await;
    rig.wm.hide(&left).await.unwrap();
    rig.wm.take_out(&block(1));
    settled_focus(&rex, 1).await;

    send(&Request::Show(LEFT.into())).await.unwrap();
    settled_focus(&rex, 2).await;
    assert_eq!(rig.wm.focused_class(), Some(block_class(&block(2))));
}

async fn settled_focus(rex: &Rex, n: usize) {
    let is = || rex.model().focused(LEFT) == Some(&block(n));
    eventually("Rex's focus", is).await;
}

#[tokio::test]
async fn a_split_made_elsewhere_takes_the_focus_only_if_rex_gives_it() {
    let (rig, rex) = start("split-focus").await;
    rig.wm.show(&workspace(SESSION, LEFT)).await.unwrap();
    rig.wm.focus(Some(&block_class(&block(1))));
    settled(&rig, &rex).await;
    rex.told();

    let split = |focus: bool| json!({"anchor_id": block(2), "layout": shell(), "focus": focus});
    elsewhere("session.new_split", split(false)).await;
    settled(&rig, &rex).await;
    assert_eq!(rig.wm.focused_class(), Some(block_class(&block(1))));
    assert_eq!(rex.told(), [""; 0]);

    elsewhere("session.new_split", split(true)).await;
    settled(&rig, &rex).await;
    let model = rex.model();
    let new = model.focused(LEFT).unwrap();
    assert_ne!(new, block(1));
    assert_eq!(rig.wm.focused_class(), Some(block_class(new)));
}

/// The new pane has the focus, also in Rex, whatever focus calls Rex has yet to answer.
#[test]
fn a_split_right_after_focus_changes_has_the_focus() {
    const SLOW: Duration = Duration::from_millis(50);
    for quick in [&[2][..], &[2, 1], &[2, 1, 2]] {
        simulate(0, async {
            let (rig, rex) = start("split-unanswered").await;
            rig.wm.show(&workspace(SESSION, LEFT)).await.unwrap();
            rig.wm.focus(Some(&block_class(&block(1))));
            settled(&rig, &rex).await;
            rex.told();

            rex.0.lock().unwrap().delays = [SLOW].into();
            for &n in quick {
                rig.wm.focus(Some(&block_class(&block(n))));
                moment().await;
            }
            assert_eq!(rex.told(), [block(2)], "Rex has answered already");
            send(&Request::Split(Side::Down)).await.unwrap();
            settled(&rig, &rex).await;

            let model = rex.model();
            let new = model.focused(LEFT).unwrap().to_string();
            assert!(
                ![block(1), block(2)].contains(&new),
                "{quick:?}: Rex is on {new}"
            );
            assert_eq!(rig.wm.focused_class(), Some(block_class(&new)), "{quick:?}");
            rig.daemon.abort();
        });
    }
}

const ACTION: Duration = Duration::from_secs(20);

/// Run an action that takes so long, and return once Rex is at it: until it is over, Rex starts no split.
async fn run_action(rig: &mut Rig, rex: &Rex, time: Duration) {
    rex.0.lock().unwrap().action = Some(time);
    let action = Request::Run(RunAction {
        name: "deploy".into(),
        host: None,
    });
    rig.running.spawn(async move { send(&action).await });
    eventually("the action to run", || {
        rex.0.lock().unwrap().action.is_none()
    })
    .await;
}

/// A split while an action runs, and what the user does before it is over: the block to have the
/// focus in the end, or `None` for the new one.
async fn split_during_an_action(then: impl AsyncFnOnce(&Rig, &Rex) -> Option<String>) {
    let (mut rig, rex) = start("split-busy").await;
    rig.wm.show(&workspace(SESSION, LEFT)).await.unwrap();
    rig.wm.focus(Some(&block_class(&block(2))));
    settled(&rig, &rex).await;
    run_action(&mut rig, &rex, ACTION).await;
    let before = ids(&rex.model());
    let started = now();
    rig.running
        .spawn(async { send(&Request::Split(Side::Down)).await });
    moment().await;

    let focus = then(&rig, &rex).await;
    assert!(now() < started + ACTION / 2, "the daemon was held up");
    assert_eq!(ids(&rex.model()), before, "Rex has split already");

    while let Some(done) = rig.running.join_next().await {
        done.unwrap().unwrap();
    }
    settled(&rig, &rex).await;
    let after = ids(&rex.model());
    let mut new = after.difference(&before);
    let focus = focus.as_ref().or(new.next()).expect("a new pane");
    assert_eq!(rig.wm.focused_class(), Some(block_class(focus)));
    rig.daemon.abort();
}

#[test]
fn a_split_during_an_action_holds_up_nothing() {
    simulate(0, async {
        split_during_an_action(async |_, _| {
            send(&Request::Ls).await.unwrap();
            None
        })
        .await;
    });
}

/// The daemon may hear of the split first.
#[test]
fn a_split_at_once_after_a_focus_change_has_the_focus() {
    for seed in 0..16 {
        simulate(seed, async {
            let (rig, rex) = start("split-at-once").await;
            rig.wm.show(&workspace(SESSION, LEFT)).await.unwrap();
            rig.wm.focus(Some(&block_class(&block(1))));
            settled(&rig, &rex).await;
            let before = ids(&rex.model());

            rig.wm.focus(Some(&block_class(&block(2))));
            send(&Request::Split(Side::Down)).await.unwrap();
            settled(&rig, &rex).await;

            let after = ids(&rex.model());
            let new = after.difference(&before).next().expect("a new pane");
            let focused = rig.wm.focused_class();
            assert_eq!(focused, Some(block_class(new)), "seed {seed}");
            rig.daemon.abort();
        });
    }
}

/// It waits for its split to be made, as the next in its queue may count on it, but the daemon
/// doesn't.
#[test]
fn a_split_that_an_action_queued_holds_up_nothing() {
    simulate(0, async {
        let (mut rig, rex) = start("split-queued").await;
        rig.wm.show(&workspace(SESSION, LEFT)).await.unwrap();
        rig.wm.focus(Some(&block_class(&block(2))));
        settled(&rig, &rex).await;
        let before = ids(&rex.model()).len();
        // Rex runs the second once it answered the first.
        let queued = ["pane.split.down", "pane.split.left"].map(|action| json!({"action": action}));
        rex.0.lock().unwrap().queues = queued.into();
        run_action(&mut rig, &rex, Duration::from_millis(100)).await;
        run_action(&mut rig, &rex, ACTION).await;

        let started = now();
        moment().await;
        send(&Request::Ls).await.unwrap();
        assert!(now() < started + ACTION / 2, "the daemon was held up");
        assert_eq!(ids(&rex.model()).len(), before, "Rex has split already");

        while let Some(done) = rig.running.join_next().await {
            done.unwrap().unwrap();
        }
        settled(&rig, &rex).await;
        assert_eq!(ids(&rex.model()).len(), before + 2);
        rig.daemon.abort();
    });
}

#[test]
fn a_tab_shown_after_a_split_was_asked_for_stays() {
    simulate(0, async {
        split_during_an_action(async |rig, _| {
            send(&Request::Show(RIGHT.into())).await.unwrap();
            let on = rig.wm.focused_class();
            on.as_deref().and_then(class_block)
        })
        .await;
    });
}

#[test]
fn a_pane_focused_after_a_split_was_asked_for_keeps_the_focus() {
    simulate(0, async {
        split_during_an_action(async |rig, _| {
            rig.wm.focus(Some(&block_class(&block(1))));
            send(&Request::Ls).await.unwrap();
            Some(block(1))
        })
        .await;
    });
}

/// Each that Rex makes only once the action is over, and what it takes in the end.
#[test]
fn no_command_during_an_action_holds_up_another() {
    let to_front = Request::MoveTab(MoveTab {
        tab: RIGHT.into(),
        before: Some(LEFT.into()),
        to: None,
    });
    let cases = [
        ("close", Request::Close, 2),
        ("end", Request::CloseTab(LEFT.into()), 2),
        ("reorder", to_front, 2),
        ("new", Request::NewTab(SESSION.into()), 2),
        ("float", Request::Float, 2),
        ("minimize", Request::Minimize, 5),
        ("restore", Request::Restore, 2),
        ("undo", Request::UndoClose, 2),
    ];
    for (name, request, on) in cases {
        simulate(0, async {
            let (mut rig, rex) = start_with("busy", with_floats()).await;
            rig.wm.show(&workspace(SESSION, LEFT)).await.unwrap();
            if name == "undo" {
                rig.wm.focus(Some(&block_class(&block(6))));
                send(&Request::Close).await.unwrap();
            }
            rig.wm.focus(Some(&block_class(&block(on))));
            settled(&rig, &rex).await;
            run_action(&mut rig, &rex, ACTION).await;
            let before = format!("{:?}", rex.model().windows);

            let started = now();
            rig.running.spawn(async move { send(&request).await });
            moment().await;
            send(&Request::Ls).await.unwrap();
            assert!(now() < started + ACTION / 2, "{name} held up the daemon");
            assert_eq!(format!("{:?}", rex.model().windows), before, "{name}");

            while let Some(done) = rig.running.join_next().await {
                done.unwrap().unwrap();
            }
            settled(&rig, &rex).await;
            assert_ne!(format!("{:?}", rex.model().windows), before, "{name}");
            looked_at(&rig.wm, &rex.model());
            rig.daemon.abort();
        });
    }
}

/// It is where the user put it already, though Rex is yet to hear.
#[test]
fn a_pane_dropped_on_another_tab_during_an_action_stays_there() {
    for (anchor, ends) in [(block(4), RIGHT), (block(99), LEFT)] {
        simulate(0, async {
            let (mut rig, rex) = start("busy-drop").await;
            run_action(&mut rig, &rex, ACTION).await;
            let started = now();
            let right = workspace(SESSION, RIGHT);
            hold(&rig, &block(1), Some(&right)).await;
            rig.wm.tell(Event::Arranged(beside(block(1), anchor)));

            for _ in 0..3 {
                moment().await;
                send(&Request::Ls).await.unwrap();
                // Another client's change has the daemon look at the windows.
                elsewhere("session.new_window", json!({"layout": shell()})).await;
                assert_eq!(rig.wm.home(&block(1)), Some(right.clone()));
            }
            assert!(now() < started + ACTION / 2, "the daemon was held up");
            assert_eq!(rex.model().windows[0].blocks(), [block(1), block(2)]);

            over(&mut rig).await;
            moment().await;
            settled(&rig, &rex).await;
            assert_eq!(rig.wm.home(&block(1)), Some(workspace(SESSION, ends)));
            rig.daemon.abort();
        });
    }
}

/// Where only the windows tell what the user did.
#[test]
fn windows_swapped_during_an_action_are_swapped_in_rex_later() {
    simulate(0, async {
        let (mut rig, rex) = start("busy-swap").await;
        run_action(&mut rig, &rex, ACTION).await;
        let started = now();
        let laid_out = |before: usize, after: usize| {
            Tree::Split(Box::new(Split {
                direction: Direction::Horizontal,
                ratio: 0.5,
                before: Tree::Leaf(block(before)),
                after: Tree::Leaf(block(after)),
            }))
        };
        let swap = |was, now| {
            rig.wm.rearrange(Rearranged {
                tab: workspace(SESSION, LEFT),
                was,
                now,
            });
        };

        let arranged = rig.wm.arranged().len();
        for _ in 0..3 {
            swap(laid_out(1, 2), laid_out(2, 1));
            moment().await;
            send(&Request::Ls).await.unwrap();
            swap(laid_out(2, 1), laid_out(1, 2));
            moment().await;
        }
        swap(laid_out(1, 2), laid_out(2, 1));
        send(&Request::Ls).await.unwrap();
        assert!(now() < started + ACTION / 2, "the daemon was held up");
        assert_eq!(rex.model().windows[0].blocks(), [block(1), block(2)]);

        over(&mut rig).await;
        eventually("Rex to swap them", || {
            rex.model().windows[0].blocks() == [block(2), block(1)]
        })
        .await;
        for _ in 0..5 {
            moment().await;
        }
        assert_eq!(rex.model().windows[0].blocks(), [block(2), block(1)]);
        assert_eq!(
            rig.wm.arranged().len(),
            arranged,
            "they were laid out again"
        );
        rig.daemon.abort();
    });
}

/// The second goes by what became of the first.
#[test]
fn a_pane_floated_twice_during_an_action_is_tiled_again() {
    simulate(0, async {
        let (mut rig, rex) = start("busy-twice").await;
        rig.wm.show(&workspace(SESSION, LEFT)).await.unwrap();
        rig.wm.focus(Some(&block_class(&block(2))));
        settled(&rig, &rex).await;
        run_action(&mut rig, &rex, ACTION).await;

        for _ in 0..2 {
            rig.running.spawn(async { send(&Request::Float).await });
            moment().await;
        }
        while let Some(done) = rig.running.join_next().await {
            done.unwrap().unwrap();
        }
        settled(&rig, &rex).await;
        let left = &rex.model().windows[0];
        assert_eq!(left.tiled.as_ref().unwrap().blocks(), [block(1), block(2)]);
        rig.daemon.abort();
    });
}

/// The user moved on while Rex took its time.
#[test]
fn a_late_new_tab_leaves_the_user_on_the_tab_shown_since() {
    simulate(0, async {
        let (mut rig, rex) = start("busy-new").await;
        rig.wm.show(&workspace(SESSION, LEFT)).await.unwrap();
        rig.wm.focus(Some(&block_class(&block(2))));
        settled(&rig, &rex).await;
        run_action(&mut rig, &rex, ACTION).await;
        rig.running
            .spawn(async { send(&Request::NewTab(SESSION.into())).await });
        moment().await;
        send(&Request::Show(RIGHT.into())).await.unwrap();

        while let Some(done) = rig.running.join_next().await {
            done.unwrap().unwrap();
        }
        settled(&rig, &rex).await;
        assert_eq!(rex.model().windows.len(), 3);
        assert_eq!(rig.wm.shown(), Some(workspace(SESSION, RIGHT)));
        rig.daemon.abort();
    });
}

/// Rex is to hear of the last focus change still.
#[test]
fn a_refused_split_leaves_the_focus_with_the_user() {
    simulate(0, async {
        let (mut rig, rex) = start("split-refused").await;
        rig.wm.show(&workspace(SESSION, LEFT)).await.unwrap();
        rig.wm.focus(Some(&block_class(&block(1))));
        settled(&rig, &rex).await;
        run_action(&mut rig, &rex, ACTION).await;
        for n in [2, 1] {
            rig.wm.focus(Some(&block_class(&block(n))));
            moment().await;
        }
        rex.0.lock().unwrap().refuses = Some("session.new_split");

        send(&Request::Split(Side::Down)).await.unwrap_err();
        settled(&rig, &rex).await;
        assert_eq!(rig.wm.focused_class(), Some(block_class(&block(1))));
        rig.daemon.abort();
    });
}

/// No event tells that a window lost the focus by being moved off the screen.
#[test]
fn a_pane_moved_to_a_hidden_tab_and_focused_there_is_focused_in_rex() {
    simulate(0, async {
        let (rig, rex) = start("moved-off").await;
        rig.wm.show(&workspace(SESSION, LEFT)).await.unwrap();
        rig.wm.focus(Some(&block_class(&block(2))));
        settled(&rig, &rex).await;

        // None is left to take the focus.
        elsewhere("block.close", json!({"block_id": block(1)})).await;
        settled(&rig, &rex).await;
        let beside = json!({
            "block_id": block(2), "anchor_block_id": block(3),
            "direction": "horizontal", "side": "after", "ratio": 0.5,
        });
        elsewhere("session.move_block", beside).await;
        elsewhere("session.focus_block", json!({"block_id": block(3)})).await;
        settled(&rig, &rex).await;

        // Straight to it, as from a list of windows.
        rig.wm.focus(Some(&block_class(&block(2))));
        settled(&rig, &rex).await;
        assert_eq!(rex.model().focused(RIGHT), Some(block(2).as_str()));
        rig.daemon.abort();
    });
}

/// The last word before the tab was hidden waits for an answer still.
#[tokio::test]
async fn a_tab_hidden_before_rex_heard_of_the_focus_comes_back_on_it() {
    let (rig, rex) = start("hide-untold").await;
    rig.wm.show(&workspace(SESSION, LEFT)).await.unwrap();
    rig.wm.focus(Some(&block_class(&block(1))));
    settled(&rig, &rex).await;

    rex.0.lock().unwrap().line = Line::Busy(Vec::new());
    rex.told();
    rig.wm.focus(Some(&block_class(&block(2))));
    let mut told = Vec::new();
    eventually("a focus call", || {
        told.extend(rex.told());
        !told.is_empty()
    })
    .await;
    rig.wm.focus(Some(&block_class(&block(1))));
    for _ in 0..5 {
        send(&Request::Ls).await.unwrap();
        moment().await;
    }
    send(&Request::Hide(LEFT.into())).await.unwrap();
    send(&Request::Show(LEFT.into())).await.unwrap();
    assert_eq!(rig.wm.focused_class(), Some(block_class(&block(1))));

    send(&Request::Hide(LEFT.into())).await.unwrap();
    send(&Request::Rename(Rename {
        target: SESSION.into(),
        label: IDLE.into(),
    }))
    .await
    .unwrap();
    settled_focus(&rex, 1).await;
}

/// The one that had the focus leaves before the other is there.
#[tokio::test]
async fn a_pane_swapped_into_the_tab_on_screen_gets_the_focus() {
    let (rig, rex) = start("swapped-in").await;
    for n in [2, 4] {
        elsewhere("block.close", json!({"block_id": block(n)})).await;
    }
    settled(&rig, &rex).await;

    for (tab, comes) in [(LEFT, 3), (RIGHT, 3)] {
        rig.wm.show(&workspace(SESSION, tab)).await.unwrap();
        let swap = json!({"block_id": block(1), "other_block_id": block(3)});
        elsewhere("session.swap_blocks", swap).await;
        settled(&rig, &rex).await;

        assert_eq!(rig.wm.focused_class(), Some(block_class(&block(comes))));
    }
}

/// As on a busy machine: the daemon asked for another by then.
#[tokio::test]
async fn a_pane_whose_window_opens_late_has_one() {
    let (rig, rex) = start("late-window").await;
    let class = block_class(&block(1));
    rig.wm.set_speed(Speed::Held);
    rig.wm.quit(&class).await;
    rig.wm.depart(0);
    eventually("another window", || rig.wm.coming() == 1).await;

    let clock = rig.clock.as_ref().unwrap();
    clock.pass(SPAWN_TIMEOUT + 2 * TICK).await;
    assert_eq!(rig.wm.coming(), 2);

    settled(&rig, &rex).await;
    assert_eq!(rig.wm.open().iter().filter(|c| **c == class).count(), 1);
}

/// The window manager keeps it on screen, though empty.
#[tokio::test]
async fn a_tab_closed_before_a_restart_has_its_windows_after_an_undo() {
    let (mut rig, rex) = start("undo-restart").await;
    let right = workspace(SESSION, RIGHT);
    assert_eq!(rig.wm.shown(), Some(right.clone()));
    for n in [3, 4] {
        elsewhere("block.close", json!({"block_id": block(n)})).await;
    }
    eventually("no windows", || rig.wm.classes(&right).is_empty()).await;
    assert_eq!(rig.wm.shown(), Some(right.clone()));

    rig.restart().await;
    rig.until(|listing| listing.contains(SESSION)).await;
    elsewhere("client.undo_close", json!({})).await;

    eventually("its window", || {
        rig.wm.home(&block(4)) == Some(right.clone())
    })
    .await;
    settled(&rig, &rex).await;
}

/// Have the user show the right tab between any two calls that `act` has the daemon make of the
/// window manager, in a run of its own each: they stay there, and a pane of it has the focus.
fn leaves_at_any_call(first: fn() -> Model, act: impl AsyncFn(&mut Rig, &Rex)) {
    // Whether it made no more calls than that.
    let run = |calls: usize| {
        let run = std::panic::AssertUnwindSafe(|| {
            simulate(0, async {
                let (mut rig, rex) = start_with("leaves", first()).await;
                rig.wm.show(&workspace(SESSION, LEFT)).await.unwrap();
                settled(&rig, &rex).await;

                let right = workspace(SESSION, RIGHT);
                let to = right.clone();
                rig.wm.interrupt(calls, move |wm| wm.show_by_hand(&to));
                act(&mut rig, &rex).await;
                over(&mut rig).await;
                settled(&rig, &rex).await;
                let all = rig.wm.let_be();
                if !all {
                    assert_eq!(rig.wm.shown(), Some(right));
                }
                looked_at(&rig.wm, &rex.model());
                rig.daemon.abort();
                all
            })
        });
        std::panic::catch_unwind(run)
    };
    let mut missed = Vec::new();
    for calls in 0.. {
        match run(calls) {
            Ok(true) => break,
            Ok(false) => {}
            Err(_) => missed.push(calls),
        }
    }
    assert!(missed.is_empty(), "after any of {missed:?} calls");
}

#[test]
fn a_pane_back_from_the_shelf_leaves_a_user_who_left_be() {
    // Minimized alone in its tab but for one that closes.
    leaves_at_any_call(with_floats, async |rig, rex| {
        elsewhere(
            "session.set_layer_state",
            json!({"layer_id": "layer:6", "state": "minimized"}),
        )
        .await;
        for n in [1, 2, 7] {
            elsewhere("block.close", json!({"block_id": block(n)})).await;
        }
        settled(rig, rex).await;
        elsewhere("block.close", json!({"block_id": block(5)})).await;
    });
}

#[test]
fn a_pane_swapped_in_leaves_a_user_who_left_be() {
    leaves_at_any_call(two_tabs, async |_, _| {
        elsewhere(
            "session.swap_blocks",
            json!({"block_id": block(1), "other_block_id": block(3)}),
        )
        .await;
    });
}

#[test]
fn a_zoomed_pane_leaves_a_user_who_left_be() {
    leaves_at_any_call(two_tabs, async |_, _| {
        elsewhere(
            "session.zoom_block",
            json!({"block_id": block(2), "zoom": true}),
        )
        .await;
    });
}

#[test]
fn a_command_leaves_a_user_who_left_be() {
    let requests: [fn() -> Request; 5] = [
        || Request::Split(Side::Down),
        || Request::Float,
        || Request::Zoom,
        || Request::Minimize,
        || Request::Close,
    ];
    for request in requests {
        println!("{:?}", request());
        leaves_at_any_call(with_floats, async |rig, _| {
            rig.running.spawn(async move { send(&request()).await });
        });
    }
}

/// Rex answers the drop while the split is due, as it is on another pane's focus in between.
#[test]
fn a_split_right_after_a_drop_has_the_focus() {
    simulate(0, async {
        let (mut rig, rex) = start("drop-split").await;
        let (left, right) = (workspace(SESSION, LEFT), workspace(SESSION, RIGHT));
        rig.wm.show(&left).await.unwrap();
        settled(&rig, &rex).await;
        let before = ids(&rex.model());
        rex.0.lock().unwrap().delays = [SLOW].into();

        rig.wm.hold(&block(1), Some(&right));
        rig.wm.tell(Event::Arranged(beside(block(1), block(4))));
        moment().await;
        rig.wm.focus(Some(&block_class(&block(3))));
        moment().await;
        rig.running
            .spawn(async { send(&Request::Split(Side::Down)).await });
        over(&mut rig).await;
        settled(&rig, &rex).await;

        let after = ids(&rex.model());
        let made = after.difference(&before).next().expect("a new pane");
        assert_eq!(rig.wm.focused_class(), Some(block_class(made)));
        rig.daemon.abort();
    });
}

/// What a new pane runs. The sandbox has no login shell.
fn shell() -> Value {
    json!({"block": {
        "flavor": "com.superlogical.terminal.shell",
        "options": {"shell": "none", "command": ["sleep", "1000"]},
    }})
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
    // Most are there.
    let block = || match blocks.len() - 1 {
        there if there > 0 && tc.draw(gs::integers::<u8>().max_value(3)) > 0 => {
            blocks[tc.draw(gs::integers::<usize>().min_value(1).max_value(there))].clone()
        }
        _ => blocks[0].clone(),
    };
    let layer = || tc.draw(gs::sampled_from(layers.clone()));
    let mut tabs = vec![GONE.to_string()];
    tabs.extend(model.windows.iter().map(|w| w.id.clone()));
    let tab = || tc.draw(gs::sampled_from(tabs.clone()));
    let direction = || tc.draw(gs::sampled_from(vec!["horizontal", "vertical"]));
    let ratio = || f64::from(tc.draw(gs::integers::<u8>().max_value(10))) / 10.0;
    // Eighths add up exactly; some reach out of the tab.
    let bounds = || {
        let part = |low| f64::from(tc.draw(gs::integers::<u8>().min_value(low).max_value(6))) / 8.0;
        json!([part(0), part(0), part(0), part(1)])
    };

    let methods = vec![
        FOCUS,
        "session.move_block",
        "session.swap_blocks",
        "session.resize_pane",
        "session.float_block",
        "session.resize_layer",
        "session.raise_layer",
        "session.set_layer_state",
        "session.new_split",
        "session.new_window",
        "session.close_window",
        "session.move_window",
        "block.close",
        "client.undo_close",
    ];
    let method = tc.draw(gs::sampled_from(methods));
    let args = match method {
        "session.move_block" => json!({
            "block_id": block(), "anchor_block_id": block(), "direction": direction(),
            "side": tc.draw(gs::sampled_from(vec!["before", "after"])), "ratio": ratio(),
        }),
        FOCUS => json!({"block_id": block()}),
        "session.swap_blocks" => json!({"block_id": block(), "other_block_id": block()}),
        "session.resize_pane" => json!({
            "direction": direction(), "before_block_id": block(), "after_block_id": block(),
            "ratio": ratio(),
        }),
        "session.float_block" => json!({"block_id": block(), "bounds": bounds()}),
        "session.resize_layer" => json!({"layer_id": layer(), "bounds": bounds()}),
        "session.raise_layer" => json!({"layer_id": layer()}),
        "session.new_split" => json!({
            "anchor_id": block(), "direction": direction(), "layout": shell(),
            "side": tc.draw(gs::sampled_from(vec!["before", "after"])),
        }),
        "session.new_window" => json!({"layout": shell()}),
        "session.close_window" => json!({"window_id": tab()}),
        "session.move_window" => {
            let before = tc.draw(gs::booleans()).then(tab);
            json!({"window_id": tab(), "before_window_id": before})
        }
        "block.close" => json!({"block_id": block(), "undoable_for_secs": 60}),
        "client.undo_close" => json!({}),
        _ => json!({
            "layer_id": layer(), "focus": tc.draw(gs::booleans()),
            "state": tc.draw(gs::sampled_from(vec!["minimized", "normal"])),
        }),
    };
    (method, args)
}

/// Often enough each.
const STEPS: [&str; 25] = [
    "focus",
    "focus",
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
    "quit",
    "quit",
    "wait",
    "action",
    "away",
    "meanwhile",
    "meanwhile",
    "meanwhile",
    "command",
    "command",
    "command",
    "command",
    "command",
];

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
    // Those whose window is there for the user to act on.
    let there = |blocks: Vec<Vec<String>>| -> Vec<String> {
        let blocks = blocks.concat().into_iter();
        blocks.filter(|b| rig.wm.home(b).is_some()).collect()
    };
    let (tiled, floating) = (there(tiled), there(floating));
    let any: Vec<String> = tiled.iter().chain(&floating).cloned().collect();
    // Only on one on screen can the user drop something.
    let tabs = model.windows.iter().map(|w| workspace(SESSION, &w.id));
    let tabs: Vec<String> = tabs.filter(|tab| rig.wm.has_shown(tab)).collect();
    let pick = |from: &[String]| tc.draw(gs::sampled_from(from.to_vec()));

    // While windows are slow to open, what becomes of them matters most.
    let slow = rig.wm.coming() > 0 && tc.draw(gs::booleans());
    let what = tc.draw(gs::sampled_from(match slow {
        true => vec!["arrive", "lose", "late"],
        false => STEPS.to_vec(),
    }));
    match what {
        "float" | "minimize" | "restore" => {
            let focus = (!any.is_empty()).then(|| pick(&any));
            if let Some(tab) = focus.as_ref().and_then(|block| rig.wm.home(block)) {
                rig.wm.show(&tab).await.unwrap();
            }
            let focus = focus.map(|block| block_class(&block));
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
        "focus" if any.iter().any(|b| rig.wm.home(b) == rig.wm.shown()) => {
            let there = any.iter().filter(|b| rig.wm.home(b) == rig.wm.shown());
            let there: Vec<String> = there.cloned().collect();
            let quick = tc.draw(gs::vecs(gs::sampled_from(there)).min_size(1).max_size(5));
            tc.note(&format!("focus {quick:?}"));
            for block in &quick {
                rig.wm.focus(Some(&block_class(block)));
            }
            if pace == Pace::Settling {
                settled(rig, rex).await;
                let last = quick.last().map(|block| block_class(block));
                assert_eq!(rig.wm.focused_class(), last);
            }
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
            let over = pick(&tabs);
            tc.note(&format!("drag {block} over {over}"));
            take(rig, &block, Some(&over)).await;
            rig.wm.drag(&block, [0.5, 0.5, 0.25, 0.25].into());
        }
        "carry" if tiled.len() > 1 => {
            let block = pick(&tiled);
            // Rex refuses the last, as one of another session.
            let others = [&tiled[..], &[self::block(99)]].concat();
            let other = pick(&others);
            let over = tabs.iter().cloned().map(Some);
            let over: Vec<Option<String>> = over.chain([None]).collect();
            let over = tc.draw(gs::sampled_from(over));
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
            if pace == Pace::Settling {
                heard(rex, before).await;
            }
        }
        "restart" => {
            tc.note("restart");
            // What it hasn't heard by then is lost.
            over(rig).await;
            settled(rig, rex).await;
            // A new daemon opens no tab that it was never shown, which an undo could bring back.
            rex.0.lock().unwrap().model.expire_closes();
            rig.wm.unsee();
            rig.restart().await;
            show_all(rig, rex).await;
        }
        // Too often, and the daemon gives up on it.
        "quit" if !any.is_empty() && rig.quits < MOST_ENDS - 1 => {
            let block = pick(&any);
            tc.note(&format!("the user closes the window of {block}"));
            rig.quits += 1;
            rig.wm.quit(&block_class(&block)).await;
        }
        "lose" => {
            tc.note("a window never opens");
            rig.wm.lose(0);
        }
        "arrive" => {
            tc.note("a window opens");
            rig.wm
                .arrive(tc.draw(gs::integers::<usize>().max_value(rig.wm.coming() - 1)));
        }
        // The daemon asks for another.
        "late" => {
            tc.note("a window doesn't open in time");
            let time = SPAWN_TIMEOUT + 2 * TICK;
            rig.clock
                .as_ref()
                .expect("a stopped clock")
                .pass(time)
                .await;
        }
        "wait" => {
            let longest = SPAWN_TIMEOUT.as_secs() + 2;
            let time = Duration::from_secs(tc.draw(gs::integers().min_value(1).max_value(longest)));
            tc.note(&format!("{time:?} pass"));
            rig.clock
                .as_ref()
                .expect("a stopped clock")
                .pass(time)
                .await;
        }
        "action" => {
            let time = Duration::from_millis(tc.draw(gs::integers().max_value(LONGEST_ACTION)));
            tc.note(&format!("an action runs for {time:?}"));
            run_action(rig, rex, time).await;
        }
        "away" => {
            let (method, args) = draw_request(tc, &model);
            tc.note(&format!("Rex is away, and meanwhile {method} {args}"));
            rex.drop_line(method, args).await;
            back_up(rig).await;
            settled(rig, rex).await;
        }
        "meanwhile" if !tabs.is_empty() => {
            let calls = tc.draw(gs::integers::<usize>().max_value(MOST_CALLS));
            let block = (!any.is_empty() && tc.draw(gs::booleans())).then(|| pick(&any));
            let tab = pick(&tabs);
            tc.note(&match &block {
                Some(block) => format!("after {calls} calls, the user focuses {block}"),
                None => format!("after {calls} calls, the user shows {tab}"),
            });
            rig.wm.interrupt(calls, move |wm| match block {
                Some(block) if wm.home(&block).is_some_and(|tab| wm.shown() == Some(tab)) => {
                    wm.focus(Some(&block_class(&block)));
                }
                Some(_) => {}
                None => wm.show_by_hand(&tab),
            });

            // What it does isn't all of the command's doing.
            command(tc, rig, rex, Pace::Overlapping).await;
            if pace == Pace::Settling {
                over(rig).await;
                settled(rig, rex).await;
                rig.wm.let_be();
            }
        }
        "command" => command(tc, rig, rex, pace).await,
        _ => {
            let (method, args) = draw_request(tc, &model);
            tc.note(&format!("elsewhere {method} {args}"));
            elsewhere(method, args).await;
        }
    }
}

/// The user runs a command, on the pane that has the focus where it takes one.
async fn command(tc: &hegel::TestCase, rig: &mut Rig, rex: &Rex, pace: Pace) {
    let model = rex.model();
    let tabs: Vec<String> = model.windows.iter().map(|w| w.id.clone()).collect();
    let shown: Vec<String> = tabs
        .iter()
        .filter(|tab| rig.wm.shown() == Some(workspace(SESSION, tab)))
        .cloned()
        .collect();
    let what = tc.draw(gs::sampled_from(vec![
        "show", "toggle", "hide", "split", "close", "undo", "back", "new", "end", "reorder",
    ]));
    let tab = match (what, &shown[..]) {
        // On a pane on screen.
        ("split" | "close" | "back", []) => return,
        // A pane that opens meanwhile would take the focus, and be the one brought back.
        ("back", _) if pace == Pace::Overlapping => return,
        ("split" | "close" | "back", [shown, ..]) => shown.clone(),
        ("undo" | "new", _) => String::new(),
        _ if tabs.is_empty() => return,
        _ => tc.draw(gs::sampled_from(tabs.clone())),
    };
    let focused = rig.wm.focused_class();
    let of_focused = matches!(what, "split" | "close" | "back");
    let on = focused.as_deref().and_then(class_block);
    let on = on.and_then(|block| rig.wm.home(&block));
    if of_focused && on != Some(workspace(SESSION, &tab)) {
        return;
    }
    tc.note(&format!("{what} {tab}, with {focused:?} focused"));

    let block = focused.as_deref().and_then(class_block);
    let request = match what {
        "show" => Request::Show(tab.clone()),
        "toggle" => Request::Toggle(Some(tab.clone())),
        "hide" => Request::Hide(tab.clone()),
        "split" => Request::Split(tc.draw(gs::sampled_from(vec![Side::Left, Side::Down]))),
        "close" => Request::Close,
        "undo" => Request::UndoClose,
        "back" => {
            rig.wm.take_out(&block.clone().expect("a pane"));
            Request::Back
        }
        "new" => Request::NewTab(SESSION.into()),
        "end" => Request::CloseTab(tab.clone()),
        _ => Request::MoveTab(MoveTab {
            tab: tab.clone(),
            before: Some(tc.draw(gs::sampled_from(tabs.clone()))),
            to: None,
        }),
    };
    // The tab the pane belongs in may be out of sight by then.
    let away = matches!(what, "undo" | "back") && tc.draw(gs::booleans());
    if let Some(tab) = rig.wm.shown().filter(|_| away) {
        tc.note(&format!("{tab} is hidden first"));
        rig.wm.hide(&tab).await.unwrap();
    }
    let was = rig.wm.shown();
    // The user goes on before it is done.
    if pace == Pace::Overlapping && tc.draw(gs::booleans()) {
        rig.running.spawn(async move { send(&request).await });
        return;
    }
    let done = send(&request).await;
    if pace == Pace::Overlapping {
        return;
    }
    settled(rig, rex).await;

    let place = workspace(SESSION, &tab);
    let on_screen = rig.wm.shown();
    match what {
        "show" => {
            assert_eq!(on_screen, Some(place.clone()));
            let rexs = model.focused(&tab).map(block_class);
            if was != Some(place) {
                assert_eq!(rig.wm.focused_class(), rexs);
            }
        }
        "hide" => assert_ne!(on_screen, Some(place)),
        "toggle" => {
            send(&request).await.unwrap();
            settled(rig, rex).await;
            // The tab it replaced doesn't come back.
            let back = was.filter(|was| *was == place);
            assert_eq!(rig.wm.shown(), back);
        }
        "split" => {
            done.unwrap();
            let before: BTreeSet<&str> = model.windows.iter().flat_map(Window::blocks).collect();
            let now = rex.model();
            let mut blocks = now.windows.iter().flat_map(Window::blocks);
            let new = blocks.find(|b| !before.contains(b)).expect("a new pane");
            assert_eq!(rig.wm.focused_class(), Some(block_class(new)));
        }
        "back" => {
            done.unwrap();
            assert_eq!(on_screen, Some(place));
            assert_eq!(rig.wm.focused_class(), focused);
        }
        "undo" | "new" => {
            let Ok(done) = done else { return };
            assert_eq!(done["workspace"].as_str(), on_screen.as_deref());
        }
        _ => {}
    }
    looked_at(&rig.wm, &rex.model());
}

/// A pane on screen has the focus, if there is one.
fn looked_at(wm: &FakeWm, model: &Model) {
    let Some(shown) = wm.shown() else { return };
    let mut windows = model.windows.iter();
    let holds = windows.any(|w| workspace(SESSION, &w.id) == shown);
    let there = wm.classes(&shown);
    if !holds || there.is_empty() {
        return;
    }
    let focused = wm.focused_class();
    assert!(
        focused.as_ref().is_some_and(|class| there.contains(class)),
        "{focused:?} has the focus, and {shown} is on screen"
    );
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

/// What happens in the cases of `seed`, whether the windows follow Rex in them or not.
fn run(seed: u64) -> Vec<String> {
    let settings = hegel::Settings::new()
        .seed(Some(seed))
        .test_cases(5)
        .phases([hegel::Phase::Generate])
        .database(hegel::Database::Disabled)
        .verbosity(hegel::Verbosity::Quiet);
    let cases = hegel::Hegel::new(|tc| follow(&tc)).settings(settings);
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| cases.run()));
    logged()
}

/// Else a failure of the tests above can't be looked into.
#[test]
fn a_seed_gives_the_same_run_each_time() {
    for seed in 0..4 {
        let first = run(seed);
        assert!(first.len() > 100, "hardly anything happened: {first:?}");
        let again = run(seed);
        // The first line that differs says more than all of them.
        for (n, (was, is)) in first.iter().zip(&again).enumerate() {
            assert_eq!(was, is, "seed {seed}, line {n}");
        }
        assert_eq!(first.len(), again.len(), "seed {seed}");
    }
}

const MOST_STEPS: usize = 20;
/// More than the daemon makes of the window manager for most commands.
const MOST_CALLS: usize = 15;

/// How many milliseconds Rex may take over an answer.
const DELAYS: [u64; 5] = [0, 0, 5, 20, 400];
const MOST_DELAYS: usize = 8;
/// In milliseconds.
const LONGEST_ACTION: u64 = 3000;

/// Whatever the user and other clients do, the windows end up as Rex has them.
fn follow(tc: &hegel::TestCase) {
    let _trace = Trace::new(|trace| tc.note(trace));
    simulate(tc.draw(gs::integers()), async {
        let first = match tc.draw(gs::booleans()) {
            true => with_floats(),
            false => two_tabs(),
        };
        let pace = tc.draw(gs::sampled_from(vec![Pace::Settling, Pace::Overlapping]));
        let (mut rig, rex) = start_with("anything", first).await;
        rig.wm
            .set_speed(tc.draw(gs::sampled_from(vec![Speed::Prompt, Speed::Held])));
        let delay = gs::sampled_from(DELAYS.map(Duration::from_millis).to_vec());
        let delays = tc.draw(gs::vecs(delay).max_size(MOST_DELAYS));
        rex.0.lock().unwrap().delays = delays.into();
        for _ in 0..tc.draw(gs::integers::<usize>().min_value(1).max_value(MOST_STEPS)) {
            step(tc, &mut rig, &rex, pace).await;
            if pace == Pace::Settling {
                settled(&rig, &rex).await;
                looked_at(&rig.wm, &rex.model());
            }
        }
        over(&mut rig).await;
        settled(&rig, &rex).await;
        rig.daemon.abort();
    });
}

/// Wait until all that runs is over, however it went.
async fn over(rig: &mut Rig) {
    while rig.running.join_next().await.is_some() {}
}

/// The IDs of tabs and blocks.
fn ids(model: &Model) -> BTreeSet<String> {
    let blocks = model.windows.iter().flat_map(Window::blocks);
    let tabs = model.windows.iter().map(|w| w.id.as_str());
    blocks.chain(tabs).map(str::to_string).collect()
}

/// What a change can alter, without the IDs that Rex makes up: those not in `known`, too.
fn outline(model: &Model, known: &BTreeSet<String>) -> String {
    let mut windows = model.windows.clone();
    for layer in windows.iter_mut().flat_map(|w| &mut w.layers) {
        layer.id.clear();
    }
    let mut outline = format!("{windows:#?}");
    for made in ids(model).difference(known) {
        outline = outline.replace(made, "new");
    }
    outline
}

/// Bring back the minimized layers of `fake` that Rex brought back in `real`: the focus went to
/// them. `was` is Rex's model before.
fn refocus(fake: &mut Model, was: &Model, real: &Model, args: &Value) {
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
    let left = |window: &&Window| {
        let had = |w: &Window| w.blocks().iter().any(|b| named.contains(b));
        had(window) && !real.windows.iter().any(|w| w.id == window.id && had(w))
    };
    for left in was.windows.iter().filter(left) {
        pass_focus(fake, real, &left.id);
    }
}

/// Bring back the layer that got the focus once the block that had it left this tab, if one did.
fn pass_focus(fake: &mut Model, real: &Model, tab: &str) {
    let fake = fake.windows.iter_mut().find(|w| w.id == tab);
    let real = real.windows.iter().find(|w| w.id == tab);
    let (Some(fake), Some(real)) = (fake, real) else {
        return;
    };
    let layers = fake.layers.iter_mut().zip(&real.layers);
    let back = layers.filter(|(fake, real)| fake.minimized && !real.minimized);
    // Any more would be a mistake of the fake's.
    for (fake, _) in back.take(1) {
        fake.minimized = false;
    }
}

/// The close left the tab nothing else to show.
#[test]
fn the_fake_keeps_a_layer_that_a_close_brought_back_after_its_undo() {
    let mut fake = with_floats();
    let args = |n: usize| json!({"session_id": SESSION, "block_id": block(n)});
    for n in [1, 5, 6] {
        fake.call("block.close", &args(n)).unwrap();
    }
    assert!(fake.windows[0].layers[0].minimized);

    fake.call("block.close", &args(2)).unwrap();
    fake.call("client.undo_close", &json!({})).unwrap();

    assert!(fake.windows[0].tiled.is_some());
    assert!(!fake.windows[0].layers[0].minimized);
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
    let deadline = Instant::now() + PATIENCE;
    let (control, _events): (Control, _) = loop {
        match Control::subscribe(&server, Role::Other).await {
            Ok(open) => break open,
            Err(err) => assert!(Instant::now() < deadline, "{err:#}"),
        }
        moment().await;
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

    let pair = json!({"split": {"direction": "horizontal", "before": shell(), "after": shell()}});
    let made: Value = control
        .call(
            "session.create",
            json!({"label": "real", "initial_windows": [{"layout": pair}, {"layout": pair}]}),
        )
        .await
        .unwrap();
    attach().await;
    let session = json!({"session_id": made["session_id"]});
    // Rex keeps what is closed only for a client in the session.
    let _: Value = control.call("session.attach", &session).await.unwrap();
    let view = async || {
        Model::of(
            &control
                .call::<Value>("session.view", &session)
                .await
                .unwrap(),
        )
    };

    let mut real = view().await;
    let mut fake = real.clone();
    for _ in 0..10 {
        // Its made up IDs are Rex's own.
        fake.windows = real.windows.clone();
        let known = ids(&real);
        let (method, mut args) = draw_request(tc, &real);
        match method {
            "client.undo_close" if !fake.undoes_exactly() => continue,
            "client.undo_close" => {}
            _ => args["session_id"] = made["session_id"].clone(),
        }
        tc.note(&format!("{method} {args}"));

        let done = control.call::<Value>(method, &args).await;
        match (done, fake.call(method, &args)) {
            (Ok(_), Ok(_)) => {}
            (Err(err), Err(code)) => assert!(refused(&err, code), "{code}, not {err:#}"),
            (real, fake) => panic!("Rex: {real:?}, the fake: {fake:?}"),
        }
        let was = std::mem::replace(&mut real, view().await);
        refocus(&mut fake, &was, &real, &args);
        assert_eq!(outline(&fake, &known), outline(&real, &known));
    }
}
