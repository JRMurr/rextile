use std::collections::BTreeMap;

use hegel::generators as gs;
use mlua::{Lua, LuaSerdeExt};
use serde::{Deserialize, Serialize};

use super::*;
use crate::model::Split;

/// Enough of Hyprland's `hl` for the layout: rules, dispatches and a layout context whose
/// helpers do what Hyprland's do.
const FAKE_HL: &str = r#"
        fake = { rules = {}, events = {}, messages = {}, windows = {}, on = {} }
        fake.cursor = { x = 0, y = 0 }
        hl = {
            layout = { register = function(name, provider)
                assert(fake.provider == nil, "registered twice")
                fake.name, fake.provider = name, provider
            end },
            workspace_rule = function(rule) table.insert(fake.rules, rule) end,
            dsp = {
                event = function(data) return { event = data } end,
                layout = function(msg) return { layout = msg } end,
            },
            dispatch = function(d)
                if d.event then table.insert(fake.events, d.event) end
                if d.layout then table.insert(fake.messages, d.layout) end
            end,
            get_active_window = function() return fake.active end,
            get_windows = function() return fake.windows end,
            get_active_special_workspace = function() return fake.shown end,
            get_monitors = function()
                return {
                    { name = "main", active_special_workspace = fake.shown },
                    { name = "side", active_special_workspace = fake.beside },
                }
            end,
            get_cursor_pos = function() return fake.cursor end,
            on = function(event, callback) fake.on[event] = callback end,
            timer = function(callback, opts)
                assert(opts.type == "repeat", "a drag follows the cursor until released")
                fake.timer = { callback = callback, enabled = true }
                function fake.timer:set_enabled(on) self.enabled = on end
                return fake.timer
            end,
        }

        local function box(x, y, w, h) return { x = x, y = y, w = w, h = h } end

        function fake.ctx(workspace, classes, area)
            local placed, targets = {}, {}
            for i, class in ipairs(classes) do
                targets[i] = {
                    index = i,
                    window = { class = class, workspace = { name = workspace } },
                    place = function(_, b)
                        assert(placed[class] == nil, "placed twice: " .. class)
                        placed[class] = box(b.x, b.y, b.w, b.h)
                    end,
                }
            end
            local ctx = { area = area, targets = targets }
            function ctx:split(b, side, ratio)
                ratio = math.max(0, math.min(1, ratio))
                if side == "left" then return box(b.x, b.y, b.w * ratio, b.h) end
                if side == "right" then return box(b.x + b.w * (1 - ratio), b.y, b.w * ratio, b.h) end
                if side == "top" then return box(b.x, b.y, b.w, b.h * ratio) end
                if side == "bottom" then return box(b.x, b.y + b.h * (1 - ratio), b.w, b.h * ratio) end
                error("bad side " .. side)
            end
            function ctx:column(i, n)
                local a = self.area
                return box(a.x + a.w * (i - 1) / n, a.y, a.w / n, a.h)
            end
            function ctx:row(i, n)
                local a = self.area
                return box(a.x, a.y + a.h * (i - 1) / n, a.w, a.h / n)
            end
            return ctx, placed
        end

        function fake.recalculate(workspace, classes, area)
            local ctx, placed = fake.ctx(workspace, classes, area)
            fake.provider.recalculate(ctx)
            return placed
        end

        -- The user picks a tiled window up at (x, y).
        function fake.grab(x, y)
            fake.cursor = { x = x, y = y }
            fake.active = nil
        end

        -- It has the focus from here on.
        function fake.focus(class, workspace)
            local x, y = fake.cursor.x, fake.cursor.y
            fake.active = {
                class = class, address = "0xa", floating = true, workspace = { name = workspace },
                at = { x = x - 50, y = y - 50 }, size = { x = 400, y = 400 },
            }
        end

        -- The window follows the cursor.
        function fake.move(x, y)
            fake.cursor = { x = x, y = y }
            fake.active.at = { x = x - 50, y = y - 50 }
        end

        -- Hyprland tells that it floats the window.
        function fake.floated()
            fake.on["window.update_state"](fake.active, { float = true })
        end

        function fake.lift(class, workspace, x, y)
            fake.grab(x, y)
            fake.focus(class, workspace)
            fake.floated()
        end

        function fake.message(workspace, classes, area, active, msg)
            fake.active = { class = active, workspace = { name = workspace } }
            local ctx = fake.ctx(workspace, classes, area)
            return fake.provider.layout_msg(ctx, msg)
        end
    "#;

/// How late Hyprland tells that it floats a window that is picked up.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Lag {
    None,
    UntilThere,
    /// Tiled again before Hyprland got to it.
    Forever,
}

const WORKSPACE: &str = "special:rex-1-1";
const AREA: Rect = Rect {
    x: 0.0,
    y: 0.0,
    w: 1280.0,
    h: 800.0,
};
/// Less than a pixel: float noise, not a real overlap.
const NOISE: f64 = 1.0;

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
struct Rect {
    x: f64,
    y: f64,
    w: f64,
    h: f64,
}

impl Rect {
    /// Without float noise, such as 384.00000000000006.
    fn rounded(self) -> Self {
        let round = |v: f64| (v * 1e6).round() / 1e6;
        Rect {
            x: round(self.x),
            y: round(self.y),
            w: round(self.w),
            h: round(self.h),
        }
    }

    fn area(&self) -> f64 {
        self.w * self.h
    }

    fn overlap(&self, other: &Rect) -> f64 {
        let w = (self.x + self.w).min(other.x + other.w) - self.x.max(other.x);
        let h = (self.y + self.h).min(other.y + other.h) - self.y.max(other.y);
        w.max(0.0) * h.max(0.0)
    }
}

struct Hyprland {
    lua: Lua,
}

impl Hyprland {
    fn new() -> Self {
        let lua = Lua::new();
        lua.load(FAKE_HL).exec().unwrap();
        lua.load(SCRIPT).exec().unwrap();
        Self { lua }
    }

    fn run(&self, code: &str) {
        self.lua.load(code).exec().unwrap();
    }

    fn set(&self, tree: &Tree) {
        self.run(&set(WORKSPACE, Some(tree)));
    }

    fn show(&self, workspace: &str) {
        self.run(&format!(
            "fake.shown = {{ name = {} }}",
            lua_string(workspace)
        ));
    }

    /// Run the layout over windows of `blocks`, in that order; each block's box.
    fn arrange(&self, blocks: &[&str]) -> BTreeMap<String, Rect> {
        let classes: Vec<String> = blocks.iter().map(|b| block_class(b)).collect();
        let recalculate: mlua::Function = self.lua.load("fake.recalculate").eval().unwrap();
        let area = self.lua.to_value(&AREA).unwrap();
        let placed: mlua::Value = recalculate.call((WORKSPACE, classes, area)).unwrap();
        let placed: BTreeMap<String, Rect> = self.lua.from_value(placed).unwrap();
        placed
            .into_iter()
            .map(|(class, rect)| (class_block(&class).unwrap_or(class), rect.rounded()))
            .collect()
    }

    /// Send a layout message with `active` focused; the layout's answer.
    fn message(&self, blocks: &[&str], active: &str, msg: &str) -> mlua::Value {
        let classes: Vec<String> = blocks.iter().map(|b| block_class(b)).collect();
        let message: mlua::Function = self.lua.load("fake.message").eval().unwrap();
        let area = self.lua.to_value(&AREA).unwrap();
        message
            .call((WORKSPACE, classes, area, block_class(active), msg))
            .unwrap()
    }

    fn events(&self) -> Vec<String> {
        self.lua.load("fake.events").eval::<Vec<String>>().unwrap()
    }

    fn messages(&self) -> Vec<String> {
        self.lua
            .load("fake.messages")
            .eval::<Vec<String>>()
            .unwrap()
    }

    /// Hold the drag button at (x, y), move through `path`, and let go.
    fn drag(&self, at: (f64, f64), path: &[(f64, f64)]) {
        self.run(&format!("fake.cursor = {{ x = {}, y = {} }}", at.0, at.1));
        self.run("rextile.drag_start()");
        for (x, y) in path {
            self.run(&format!(
                "fake.cursor = {{ x = {x}, y = {y} }}; if fake.timer and fake.timer.enabled then fake.timer.callback() end"
            ));
        }
        self.run("rextile.drag_end()");
    }

    /// Pick `block` up from among `all` at `from`, let go at `to`, and tile it again.
    fn carry(&self, all: &[&str], block: &str, from: (f64, f64), to: (f64, f64), told: Lag) {
        let class = lua_string(&block_class(block));
        let (x, y) = from;
        self.run(&format!("fake.grab({x}, {y})"));
        let others: Vec<&str> = all.iter().copied().filter(|b| *b != block).collect();
        if !others.is_empty() {
            self.arrange(&others);
        }
        self.run(&format!("fake.focus({class}, {})", lua_string(WORKSPACE)));
        if told == Lag::None {
            self.run("fake.floated()");
        }
        let (x, y) = to;
        self.run(&format!("fake.move({x}, {y})"));
        if told == Lag::UntilThere {
            self.run("fake.floated()");
        }
        self.arrange(all);
        self.run("fake.active.floating = false; rextile.drag_end()");
    }

    /// Pick `block` up at `from`, which leaves `others` tiled.
    fn pick_up(&self, block: &str, from: (f64, f64), others: &[&str]) {
        let (x, y) = from;
        self.run(&format!("fake.grab({x}, {y})"));
        self.arrange(others);
        let class = lua_string(&block_class(block));
        self.run(&format!("fake.focus({class}, {})", lua_string(WORKSPACE)));
        self.run("fake.floated()");
    }

    fn tick(&self) {
        self.run("if fake.timer and fake.timer.enabled then fake.timer.callback() end");
    }

    /// Carry the window that is picked up to `to`, and stay there a moment.
    fn hover(&self, to: (f64, f64)) {
        let (x, y) = to;
        self.run(&format!("fake.move({x}, {y})"));
        self.tick();
    }

    fn timer_running(&self) -> bool {
        self.lua
            .load("fake.timer ~= nil and fake.timer.enabled")
            .eval()
            .unwrap()
    }

    fn rules(&self) -> usize {
        self.lua.load("#fake.rules").eval::<usize>().unwrap()
    }

    fn intents(&self) -> Vec<Intent> {
        self.events()
            .iter()
            .map(|e| parse(e).unwrap_or_else(|| panic!("unparsed: {e}")))
            .collect()
    }
}

/// Hyprland with `tree` shown and its pane a picked up from among `others`.
fn carrying(tree: &Tree, others: &[&str]) -> Hyprland {
    let hypr = Hyprland::new();
    hypr.set(tree);
    hypr.show(WORKSPACE);
    hypr.arrange(&[&["block:a"], others].concat());
    hypr.pick_up("block:a", (200.0, 400.0), others);
    hypr
}

fn leaf(name: &str) -> Tree {
    Tree::Leaf(format!("block:{name}"))
}

fn split(direction: Direction, ratio: f64, before: Tree, after: Tree) -> Tree {
    Tree::Split(Box::new(Split {
        direction,
        ratio,
        before,
        after,
    }))
}

/// One pane on the left at 30%, two stacked on the right.
fn mirrored() -> Tree {
    split(
        Direction::Horizontal,
        0.3,
        leaf("a"),
        split(Direction::Vertical, 0.5, leaf("b"), leaf("c")),
    )
}

fn blocks(tree: &Tree) -> Vec<String> {
    tree.leaves().into_iter().map(str::to_string).collect()
}

/// A tree of distinct blocks, up to `depth` splits deep.
fn draw_tree(tc: &hegel::TestCase, depth: usize, next: &mut usize) -> Tree {
    if depth == 0 || tc.draw(gs::booleans()) {
        *next += 1;
        return leaf(&next.to_string());
    }
    let direction = tc.draw(gs::sampled_from(vec![
        Direction::Horizontal,
        Direction::Vertical,
    ]));
    let ratio = tc.draw(gs::integers::<u8>().min_value(1).max_value(9)) as f64 / 10.0;
    let before = draw_tree(tc, depth - 1, next);
    let after = draw_tree(tc, depth - 1, next);
    split(direction, ratio, before, after)
}

const DEPTH: usize = 4;

fn assert_tiles(placed: &BTreeMap<String, Rect>) {
    let total: f64 = placed.values().map(Rect::area).sum();
    assert!((total - AREA.area()).abs() < NOISE, "covers {total}");
    let rects: Vec<_> = placed.iter().collect();
    for (i, (a, ra)) in rects.iter().enumerate() {
        for (b, rb) in &rects[i + 1..] {
            assert!(ra.overlap(rb) < NOISE, "{a} overlaps {b}: {ra:?} {rb:?}");
        }
    }
}

#[test]
fn places_each_block_where_the_tree_puts_it() {
    let hypr = Hyprland::new();
    hypr.set(&mirrored());

    let placed = hypr.arrange(&["block:c", "block:a", "block:b"]);

    let rect = |x, y, w, h| Rect { x, y, w, h };
    assert_eq!(placed["block:a"], rect(0.0, 0.0, 384.0, 800.0));
    assert_eq!(placed["block:b"], rect(384.0, 0.0, 896.0, 400.0));
    assert_eq!(placed["block:c"], rect(384.0, 400.0, 896.0, 400.0));
}

/// Whatever the tree and whichever of its windows are open, the open ones tile the area.
#[hegel::test]
fn open_windows_tile_the_area(tc: hegel::TestCase) {
    let tree = draw_tree(&tc, DEPTH, &mut 0);
    let all = blocks(&tree);
    let open: Vec<String> = all
        .iter()
        .filter(|_| tc.draw(gs::booleans()))
        .cloned()
        .collect();
    let strays = tc.draw(gs::integers::<usize>().max_value(2));
    let mut windows: Vec<String> = open.clone();
    windows.extend((0..strays).map(|n| format!("block:stray{n}")));
    tc.assume(!windows.is_empty());

    let hypr = Hyprland::new();
    hypr.set(&tree);
    let refs: Vec<&str> = windows.iter().map(String::as_str).collect();
    let placed = hypr.arrange(&refs);

    assert_eq!(placed.keys().cloned().collect::<Vec<_>>(), {
        let mut sorted = windows.clone();
        sorted.sort();
        sorted
    });
    assert_tiles(&placed);
}

#[test]
fn a_closed_block_leaves_its_space_to_its_sibling() {
    let hypr = Hyprland::new();
    hypr.set(&mirrored());

    let placed = hypr.arrange(&["block:a", "block:b"]);

    assert_eq!(placed["block:b"].h, 800.0);
    assert_eq!(placed["block:b"].w, 896.0);
}

#[test]
fn sets_the_rule_once_and_refreshes_a_shown_tab() {
    let hypr = Hyprland::new();
    hypr.set(&mirrored());
    assert!(hypr.messages().is_empty(), "hidden: no refresh");

    hypr.show(WORKSPACE);
    hypr.set(&mirrored());

    assert_eq!(hypr.rules(), 1);
    assert_eq!(hypr.messages(), vec!["refresh"]);
}

/// Hyprland switches a workspace's layout after the call that sets its rule, so a refresh in
/// that call would reach the old layout, which refuses it.
/// A refresh message reaches the focused monitor only; a rule lays out all of them.
#[test]
fn a_tab_shown_on_another_monitor_is_laid_out_again() {
    let hypr = Hyprland::new();
    hypr.set(&mirrored());
    hypr.run(&format!(
        "fake.beside = {{ name = {} }}",
        lua_string(WORKSPACE)
    ));

    hypr.set(&mirrored());

    assert_eq!(hypr.rules(), 2);
    assert!(hypr.messages().is_empty(), "{:?}", hypr.messages());
}

#[test]
fn a_newly_ruled_tab_is_not_refreshed() {
    let hypr = Hyprland::new();
    hypr.show(WORKSPACE);

    hypr.set(&mirrored());

    assert!(hypr.messages().is_empty(), "{:?}", hypr.messages());
}

#[test]
fn loading_again_keeps_the_trees_and_registers_once() {
    let hypr = Hyprland::new();
    hypr.set(&mirrored());

    hypr.run(SCRIPT);

    let placed = hypr.arrange(&["block:a", "block:b", "block:c"]);
    assert_eq!(placed["block:a"].w, 384.0);
}

/// Hyprland runs on when rextile is updated from a version that listened to nothing.
#[test]
fn a_newer_version_listens_too() {
    let hypr = Hyprland::new();
    hypr.run("rextile.listening = nil; fake.on = {}");

    hypr.run(SCRIPT);

    hypr.run("assert(fake.on['window.update_state'])");
}

#[test]
fn a_native_swap_asks_rex_to_swap() {
    let hypr = Hyprland::new();
    hypr.set(&mirrored());
    hypr.arrange(&["block:a", "block:b", "block:c"]);

    hypr.arrange(&["block:b", "block:a", "block:c"]);

    assert_eq!(
        hypr.intents(),
        vec![Intent::Swap {
            block: "block:b".into(),
            other: "block:a".into()
        }]
    );
}

#[test]
fn opening_and_closing_windows_is_no_swap() {
    let hypr = Hyprland::new();
    hypr.set(&mirrored());
    hypr.arrange(&["block:a", "block:b"]);
    hypr.arrange(&["block:a", "block:b", "block:c"]);
    hypr.arrange(&["block:a", "block:c"]);

    assert!(hypr.events().is_empty());
}

#[test]
fn resize_grows_the_focused_window_toward_a_side() {
    let all = ["block:a", "block:b", "block:c"];
    let hypr = Hyprland::new();
    hypr.set(&mirrored());

    hypr.message(&all, "block:a", "resize r 0.1");
    hypr.message(&all, "block:c", "resize u 0.2");

    assert_eq!(
        hypr.intents(),
        vec![
            Intent::Resize {
                direction: Direction::Horizontal,
                before: "block:a".into(),
                after: "block:b".into(),
                ratio: 0.4,
            },
            Intent::Resize {
                direction: Direction::Vertical,
                before: "block:b".into(),
                after: "block:c".into(),
                ratio: 0.3,
            },
        ]
    );
    // Shown at once, before Rex answers.
    assert_eq!(hypr.arrange(&all)["block:a"].w, 512.0);
}

#[test]
fn resize_past_the_edge_does_nothing() {
    let hypr = Hyprland::new();
    hypr.set(&mirrored());

    hypr.message(
        &["block:a", "block:b", "block:c"],
        "block:a",
        "resize l 0.1",
    );

    assert!(hypr.events().is_empty());
}

#[test]
fn resize_stops_short_of_closing_a_side() {
    let hypr = Hyprland::new();
    hypr.set(&mirrored());

    hypr.message(
        &["block:a", "block:b", "block:c"],
        "block:b",
        "resize l 0.9",
    );

    let [Intent::Resize { ratio, .. }] = hypr.intents()[..] else {
        panic!("{:?}", hypr.intents());
    };
    assert!(ratio > 0.0 && ratio < 0.3, "{ratio}");
}

#[test]
fn move_and_swap_go_to_the_neighbour_on_that_side() {
    let all = ["block:a", "block:b", "block:c"];
    let hypr = Hyprland::new();
    hypr.set(&mirrored());
    hypr.arrange(&all);

    hypr.message(&all, "block:c", "move l");
    hypr.message(&all, "block:b", "swap d");
    hypr.message(&all, "block:a", "swap l");

    assert_eq!(
        hypr.intents(),
        vec![
            Intent::Move {
                block: "block:c".into(),
                anchor: "block:a".into(),
                direction: Direction::Horizontal,
                half: Half::After,
                ratio: None,
            },
            Intent::Swap {
                block: "block:b".into(),
                other: "block:c".into(),
            },
        ]
    );
}

#[test]
fn dragging_near_a_border_moves_it_and_tells_rex_once() {
    let all = ["block:a", "block:b", "block:c"];
    let hypr = Hyprland::new();
    hypr.set(&mirrored());
    hypr.show(WORKSPACE);
    hypr.arrange(&all);

    // In c, nearer the border with a (x 384) than with b (y 400).
    hypr.drag((390.0, 600.0), &[(500.0, 600.0), (640.0, 610.0)]);

    assert_eq!(hypr.arrange(&all)["block:a"].w, 640.0);
    assert_eq!(
        hypr.intents(),
        vec![Intent::Resize {
            direction: Direction::Horizontal,
            before: "block:a".into(),
            after: "block:b".into(),
            ratio: 0.5,
        }]
    );
    assert!(!hypr.timer_running());
    // Refreshed as it moved, for the border to follow the cursor.
    assert!(hypr.messages().iter().filter(|m| *m == "refresh").count() >= 2);
}

#[test]
fn dragging_a_nested_border_moves_only_that_border() {
    let all = ["block:a", "block:b", "block:c"];
    let hypr = Hyprland::new();
    hypr.set(&mirrored());
    hypr.show(WORKSPACE);
    hypr.arrange(&all);

    hypr.drag((900.0, 395.0), &[(900.0, 200.0)]);

    let placed = hypr.arrange(&all);
    assert_eq!(placed["block:a"].w, 384.0);
    assert_eq!(placed["block:b"].h, 200.0);
}

/// Its border stays while the window over it is resized, and Rex hears of that one.
#[test]
fn a_drag_on_a_floating_window_is_about_that_window() {
    let hypr = Hyprland::new();
    hypr.set(&split(Direction::Horizontal, 0.5, leaf("a"), leaf("b")));
    hypr.arrange(&["block:a", "block:b"]);
    hypr.show(WORKSPACE);
    let float = |name: &str, workspace: &str, x: u32| {
        format!(
            "{{ class = \"{name}\", floating = true, workspace = {{ name = \"{workspace}\" }}, \
             at = {{ x = {x}, y = 100 }}, size = {{ x = 400, y = 400 }} }}"
        )
    };

    let over = float(&block_class("block:c"), WORKSPACE, 500);
    hypr.run(&format!(
        "fake.active = {over}; fake.windows = {{ fake.active }}"
    ));
    hypr.drag((650.0, 200.0), &[(800.0, 300.0)]);
    assert_eq!(hypr.messages(), Vec::<String>::new());
    assert_eq!(
        hypr.events().iter().map(|e| told(e)).collect::<Vec<_>>(),
        [Some(Told::FloatDropped("block:c".into()))]
    );

    // Beside it, or under one of another workspace, the border moves.
    let elsewhere = float("firefox", "1", 500);
    for (window, x, to) in [(over, 450.0, 700.0), (elsewhere, 650.0, 900.0)] {
        hypr.run(&format!(
            "fake.events = {{}}; fake.active = {{ class = \"tiled\" }}; fake.windows = {{ {window} }}"
        ));
        hypr.drag((x, 200.0), &[(to, 200.0)]);
        assert!(matches!(hypr.intents()[..], [Intent::Resize { .. }]));
    }
}

/// a | b, with b over c: once a is picked up, b and c take the whole width.
#[test]
fn a_pane_dropped_on_another_splits_or_swaps_it() {
    let all = ["block:a", "block:b", "block:c"];
    let beside = |direction, half| Intent::Move {
        block: "block:a".into(),
        anchor: "block:c".into(),
        direction,
        half,
        ratio: None,
    };
    let swap = Intent::Swap {
        block: "block:a".into(),
        other: "block:c".into(),
    };
    for (to, wanted) in [
        ((60.0, 600.0), beside(Direction::Horizontal, Half::Before)),
        ((1200.0, 600.0), beside(Direction::Horizontal, Half::After)),
        ((640.0, 420.0), beside(Direction::Vertical, Half::Before)),
        ((640.0, 780.0), beside(Direction::Vertical, Half::After)),
        ((640.0, 600.0), swap),
    ] {
        let hypr = Hyprland::new();
        hypr.set(&mirrored());
        hypr.show(WORKSPACE);
        hypr.arrange(&all);

        hypr.carry(&all, "block:a", (100.0, 100.0), to, Lag::None);

        let events = hypr.events();
        assert_eq!(told(&events[0]), Some(Told::Held("block:a".into())));
        assert_eq!(events.len(), 2, "{events:?}");
        assert_eq!(parse(&events[1]), Some(wanted), "{to:?}");
    }
}

/// a | b, with b over c: a is carried over c, which has the lower half meanwhile.
#[test]
fn a_carried_pane_opens_a_gap_where_it_would_go() {
    let rect = |x, y, w, h| Rect { x, y, w, h };
    let top = rect(0.0, 0.0, 1280.0, 400.0);
    for (to, b, c) in [
        ((60.0, 600.0), top, rect(640.0, 400.0, 640.0, 400.0)),
        ((1200.0, 600.0), top, rect(0.0, 400.0, 640.0, 400.0)),
        ((640.0, 420.0), top, rect(0.0, 600.0, 1280.0, 200.0)),
        ((640.0, 780.0), top, rect(0.0, 400.0, 1280.0, 200.0)),
        // A swap: c has a's place, and the gap is where c was.
        (
            (640.0, 600.0),
            rect(384.0, 0.0, 896.0, 400.0),
            rect(0.0, 0.0, 384.0, 800.0),
        ),
        ((5000.0, 600.0), top, rect(0.0, 400.0, 1280.0, 400.0)),
    ] {
        let hypr = carrying(&mirrored(), &["block:b", "block:c"]);

        hypr.hover(to);

        let placed = hypr.arrange(&["block:b", "block:c"]);
        assert_eq!((placed["block:b"], placed["block:c"]), (b, c), "{to:?}");
    }
}

/// Dropped beside the pane it is beside already, it keeps its size.
#[test]
fn the_gap_is_a_panes_own_place_if_it_would_go_back() {
    let tree = split(Direction::Horizontal, 0.3, leaf("a"), leaf("b"));
    let hypr = carrying(&tree, &["block:b"]);

    hypr.hover((100.0, 400.0));

    assert_eq!(hypr.arrange(&["block:b"])["block:b"].x, 384.0);
}

#[test]
fn the_layout_runs_again_only_when_the_gap_moves() {
    let hypr = carrying(&mirrored(), &["block:b", "block:c"]);
    let before = hypr.messages().len();

    hypr.hover((60.0, 600.0));
    hypr.hover((70.0, 610.0));
    assert_eq!(hypr.messages().len(), before + 1);

    hypr.hover((1200.0, 600.0));
    assert_eq!(hypr.messages().len(), before + 2);
}

#[test]
fn a_gap_on_another_monitor_is_laid_out_there() {
    let hypr = carrying(&mirrored(), &["block:b", "block:c"]);
    hypr.run("fake.beside, fake.shown = fake.shown, nil");
    let before = hypr.rules();

    hypr.hover((60.0, 600.0));

    assert_eq!(hypr.rules(), before + 1);
}

/// Rex can't move a pane to another session, so it would go back.
#[test]
fn a_tab_of_another_session_opens_no_gap() {
    for (tab, opens) in [("special:rex-1-2", true), ("special:rex-2-1", false)] {
        let hypr = carrying(&mirrored(), &["block:b", "block:c"]);
        hypr.run(&set(tab, Some(&leaf("d"))));
        let (tab, class) = (lua_string(tab), lua_string(&block_class("block:d")));
        hypr.run(&format!(
            "fake.shown = {{ name = {tab} }}
            fake.recalculate({tab}, {{ {class} }}, {{ x = 0, y = 0, w = 1280, h = 800 }})"
        ));
        let before = hypr.messages().len();

        hypr.hover((60.0, 400.0));

        let refreshed = hypr.messages().len() > before;
        assert_eq!(refreshed, opens, "{tab}");
    }
}

/// Such as a window floated by key, which the cursor leaves, or one that closes.
#[test]
fn the_gap_closes_once_nothing_is_carried() {
    for end in [
        "fake.cursor = { x = 70, y = 600 }",
        "fake.active = nil",
        "fake.active.floating = false",
    ] {
        let hypr = carrying(&mirrored(), &["block:b", "block:c"]);
        hypr.hover((60.0, 600.0));

        hypr.run(end);
        hypr.tick();

        assert!(!hypr.timer_running(), "{end}");
        let placed = hypr.arrange(&["block:b", "block:c"]);
        assert_eq!(placed["block:c"].w, 1280.0, "{end}");
    }
}

/// Lua goes through a table in no fixed order, so each try could differ.
#[test]
fn a_line_between_two_panes_belongs_to_one() {
    const TRIES: usize = 30;
    for _ in 0..TRIES {
        let hypr = carrying(&mirrored(), &["block:b", "block:c"]);

        hypr.hover((640.0, 400.0));

        let placed = hypr.arrange(&["block:b", "block:c"]);
        assert_eq!(placed["block:b"].h, 400.0, "{placed:?}");
        assert_eq!(placed["block:c"].h, 200.0, "{placed:?}");
    }
}

/// The gap moves the other panes, but not where a drop counts.
#[hegel::test]
fn a_gap_changes_no_drop(tc: hegel::TestCase) {
    let tree = draw_tree(&tc, DEPTH, &mut 0);
    let all = blocks(&tree);
    tc.assume(all.len() > 1);
    let picked = tc.draw(gs::sampled_from(all.clone()));
    let all: Vec<&str> = all.iter().map(String::as_str).collect();
    let others: Vec<&str> = all.iter().copied().filter(|b| *b != picked).collect();
    let point = || {
        let x = tc.draw(gs::integers::<u16>().max_value(1280));
        let y = tc.draw(gs::integers::<u16>().max_value(800));
        (f64::from(x), f64::from(y))
    };
    let stops: Vec<_> = (0..tc.draw(gs::integers::<usize>().min_value(1).max_value(4)))
        .map(|_| point())
        .collect();

    let dropped = |seen: bool| {
        let hypr = Hyprland::new();
        hypr.show(WORKSPACE);
        hypr.set(&tree);
        let from = hypr.arrange(&all)[&picked];
        hypr.pick_up(
            &picked,
            (from.x + from.w / 2.0, from.y + from.h / 2.0),
            &others,
        );
        for stop in &stops {
            let (x, y) = *stop;
            hypr.run(&format!("fake.move({x}, {y})"));
            if seen {
                hypr.tick();
                let placed = hypr.arrange(&others);
                let used: f64 = placed.values().map(Rect::area).sum();
                assert!(used < AREA.area() + NOISE, "{placed:?}");
            }
        }
        assert_tiles(&hypr.arrange(&all));
        hypr.run("fake.active.floating = false; rextile.drag_end()");
        assert!(!hypr.timer_running());
        hypr.events()
    };

    assert_eq!(dropped(true), dropped(false));
}

/// Hyprland tells of the lift once it has gone through the input that waits.
#[test]
fn a_drop_counts_however_late_hyprland_tells_of_the_lift() {
    let all = ["block:a", "block:b", "block:c"];
    for lag in [Lag::UntilThere, Lag::Forever] {
        let hypr = Hyprland::new();
        hypr.set(&mirrored());
        hypr.show(WORKSPACE);
        hypr.arrange(&all);

        hypr.carry(&all, "block:a", (100.0, 100.0), (640.0, 600.0), lag);

        let swap = Intent::Swap {
            block: "block:a".into(),
            other: "block:c".into(),
        };
        let last = hypr.events().last().and_then(|e| parse(e));
        assert_eq!(last, Some(swap), "{lag:?}");
    }
}

#[test]
fn a_pane_dropped_where_it_was_or_nowhere_goes_back() {
    let all = ["block:a", "block:b"];
    // A click, a drop beside the neighbour it has, and one outside every tab.
    for (from, to) in [
        ((500.0, 400.0), (503.0, 398.0)),
        ((500.0, 400.0), (100.0, 400.0)),
        ((500.0, 400.0), (5000.0, 400.0)),
    ] {
        let hypr = Hyprland::new();
        hypr.set(&split(Direction::Horizontal, 0.5, leaf("a"), leaf("b")));
        hypr.show(WORKSPACE);
        hypr.arrange(&all);

        hypr.carry(&all, "block:a", from, to, Lag::None);

        let told: Vec<_> = hypr.events().iter().map(|e| told(e)).collect();
        assert_eq!(
            told,
            [
                Some(Told::Held("block:a".into())),
                Some(Told::Dropped("block:a".into()))
            ],
            "{to:?}"
        );
    }
}

/// The tab of another monitor, where the pane lands beside the layout.
#[test]
fn a_pane_dropped_on_another_tab_goes_beside_what_was_there() {
    let hypr = Hyprland::new();
    hypr.set(&leaf("a"));
    hypr.show(WORKSPACE);
    hypr.arrange(&["block:a"]);
    let other = "special:rex-1-2";
    hypr.run(&set(other, Some(&leaf("b"))));
    hypr.run(&format!("fake.beside = {{ name = {} }}", lua_string(other)));
    let there = "{ x = 1280, y = 0, w = 1000, h = 800 }";
    let (a, b) = (block_class("block:a"), block_class("block:b"));
    hypr.run(&format!(
        "fake.recalculate({other:?}, {{ {b:?} }}, {there})"
    ));

    hypr.run(&format!("fake.lift({a:?}, {WORKSPACE:?}, 100, 100)"));
    hypr.run("fake.cursor = { x = 2200, y = 400 }");
    // It takes the right half until Rex has it there.
    hypr.run(&format!(
        "fake.recalculate({other:?}, {{ {b:?}, {a:?} }}, {there})"
    ));
    hypr.run("fake.active.floating = false; rextile.drag_end()");

    assert_eq!(
        hypr.events().last().and_then(|e| parse(e)),
        Some(Intent::Move {
            block: "block:a".into(),
            anchor: "block:b".into(),
            direction: Direction::Horizontal,
            half: Half::After,
            ratio: None,
        })
    );
}

/// Only a drag keeps a window from being moved back.
#[test]
fn tells_whether_a_window_that_moved_is_held() {
    let hypr = Hyprland::new();
    let class = block_class("block:a");
    hypr.run(&format!("fake.lift({class:?}, \"elsewhere\", 100, 100)"));
    assert_eq!(hypr.events(), Vec::<String>::new(), "not of a tab");

    let moved = "fake.on[\"window.move_to_workspace\"](fake.active)";
    hypr.run(moved);
    hypr.run("fake.cursor = { x = 1000, y = 100 }");
    hypr.run(moved);
    hypr.run("fake.active.class = \"firefox\"");
    hypr.run(moved);

    let told: Vec<_> = hypr.events().iter().map(|e| told(e)).collect();
    assert_eq!(
        told,
        [
            Some(Told::Held("block:a".into())),
            Some(Told::Moved("0xa".into()))
        ]
    );
}

/// Wherever a pane is dropped, Rex is asked for one change at most: to that pane, by the one
/// under the cursor.
#[hegel::test]
fn a_drop_is_about_the_pane_under_the_cursor(tc: hegel::TestCase) {
    let tree = draw_tree(&tc, DEPTH, &mut 0);
    let all = blocks(&tree);
    let refs: Vec<&str> = all.iter().map(String::as_str).collect();
    let hypr = Hyprland::new();
    hypr.set(&tree);
    hypr.show(WORKSPACE);
    hypr.arrange(&refs);

    let block = tc.draw(gs::sampled_from(all.clone()));
    let others: Vec<&str> = refs.iter().copied().filter(|b| *b != block).collect();
    let boxes = match others.is_empty() {
        true => BTreeMap::new(),
        false => hypr.arrange(&others),
    };
    let from = hypr.arrange(&refs)[&block];
    let from = (from.x + from.w / 2.0, from.y + from.h / 2.0);
    let x = f64::from(tc.draw(gs::integers::<u16>().max_value(1279)));
    let y = f64::from(tc.draw(gs::integers::<u16>().max_value(799)));
    let lags = vec![Lag::None, Lag::UntilThere, Lag::Forever];
    let lag = tc.draw(gs::sampled_from(lags));
    hypr.carry(&refs, &block, from, (x, y), lag);

    let mut events = hypr.events();
    if lag == Lag::Forever && others.is_empty() {
        assert!(events.is_empty(), "{events:?}");
        return;
    }
    if lag != Lag::Forever {
        assert_eq!(told(&events.remove(0)), Some(Told::Held(block.clone())));
    }
    assert_eq!(events.len(), 1, "{events:?}");
    let Some(intent) = parse(&events[0]) else {
        assert_eq!(told(&events[0]), Some(Told::Dropped(block)));
        return;
    };
    let [dropped, other] = intent.blocks()[..] else {
        panic!("{intent:?}");
    };
    assert_eq!(dropped, block);
    let under = boxes[other];
    let within = |at: f64, from: f64, long: f64| at >= from - NOISE && at <= from + long + NOISE;
    assert!(within(x, under.x, under.w) && within(y, under.y, under.h));
}

#[test]
fn a_drag_outside_our_tabs_does_nothing() {
    let hypr = Hyprland::new();
    hypr.set(&mirrored());
    hypr.show("special:other");

    hypr.drag((390.0, 600.0), &[(640.0, 600.0)]);

    assert!(hypr.events().is_empty());
    assert!(!hypr.timer_running());
}

/// Wherever the drag starts and goes, the windows still tile and Rex hears one valid ratio.
#[hegel::test]
fn drags_keep_the_windows_tiled(tc: hegel::TestCase) {
    let tree = draw_tree(&tc, DEPTH, &mut 0);
    let all = blocks(&tree);
    let refs: Vec<&str> = all.iter().map(String::as_str).collect();
    let hypr = Hyprland::new();
    hypr.set(&tree);
    hypr.show(WORKSPACE);
    hypr.arrange(&refs);

    let point = |tc: &hegel::TestCase| {
        (
            tc.draw(gs::integers::<u16>().max_value(1279)) as f64,
            tc.draw(gs::integers::<u16>().max_value(799)) as f64,
        )
    };
    let start = point(&tc);
    let path: Vec<(f64, f64)> = (0..tc.draw(gs::integers::<usize>().max_value(3)))
        .map(|_| point(&tc))
        .collect();
    hypr.drag(start, &path);

    assert_tiles(&hypr.arrange(&refs));
    let intents = hypr.intents();
    assert!(intents.len() <= 1, "{intents:?}");
    for intent in intents {
        let Intent::Resize { ratio, .. } = intent else {
            panic!("{intent:?}");
        };
        assert!(ratio > 0.0 && ratio < 1.0, "{ratio}");
    }
}

#[test]
fn rejects_unknown_messages() {
    let hypr = Hyprland::new();
    hypr.set(&mirrored());

    let answer = hypr.message(&["block:a"], "block:a", "togglesplit");

    assert!(answer.is_string(), "{answer:?}");
}

/// Whatever is focused and asked, every event names blocks of the tree and parses.
#[hegel::test]
fn messages_only_name_blocks_in_the_tree(tc: hegel::TestCase) {
    let tree = draw_tree(&tc, DEPTH, &mut 0);
    let all = blocks(&tree);
    let refs: Vec<&str> = all.iter().map(String::as_str).collect();
    let hypr = Hyprland::new();
    hypr.set(&tree);
    hypr.arrange(&refs);

    for _ in 0..3 {
        let active = tc.draw(gs::sampled_from(all.clone()));
        let verb = tc.draw(gs::sampled_from(vec!["resize", "move", "swap"]));
        let side = tc.draw(gs::sampled_from(vec!["l", "r", "u", "d"]));
        let amount = tc.draw(gs::sampled_from(vec!["", " 0.1", " 0.5"]));
        hypr.message(&refs, &active, &format!("{verb} {side}{amount}"));
    }

    for intent in hypr.intents() {
        for block in intent.blocks() {
            assert!(all.iter().any(|b| b == block), "{block} in {intent:?}");
        }
        if let Intent::Resize { ratio, .. } = intent {
            assert!(ratio > 0.0 && ratio < 1.0, "{ratio}");
        }
    }
}

#[test]
fn ignores_other_custom_events() {
    assert_eq!(parse("someone>>else"), None);
    assert_eq!(parse("rextile>>swap dev.rextile.ba"), None);
    assert_eq!(parse("rextile>>swap foot dev.rextile.ba"), None);
}
