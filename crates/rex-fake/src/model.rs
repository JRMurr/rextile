//! A session as Rex keeps it, and what Rex does to it when asked: the requests rextile makes,
//! refused where Rex refuses them. A test holds it against the real one, but for the focus: which
//! block gets it from one that leaves, and that this brings a minimized layer back.

use std::collections::BTreeMap;

use serde_json::{Value, json};

const HORIZONTAL: &str = "horizontal";
const BEFORE: &str = "before";
const BAD_REQUEST: &str = "bad_request";
const NOT_FOUND: &str = "not_found";
const SESSION_NOT_FOUND: &str = "session_not_found";
const TERMINAL: &str = "com.superlogical.terminal";

/// A refusal's error code.
type Refusal = &'static str;

/// One session.
#[derive(Clone, Debug)]
pub struct Model {
    pub session: String,
    pub windows: Vec<Window>,
    /// The window it shows.
    active: Option<String>,
    /// The focused block of each window.
    focused: BTreeMap<String, String>,
    revision: u64,
    /// Numbers what is made here.
    made: usize,
    /// The blocks closed that can come back, the newest last.
    closed: Vec<Closed>,
}

#[derive(Clone, Debug)]
struct Closed {
    block: String,
    window: String,
    before: Vec<Window>,
    after: Vec<Window>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Window {
    pub id: String,
    pub tiled: Option<Node>,
    /// From back to front.
    pub layers: Vec<Layer>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Layer {
    pub id: String,
    pub bounds: [f64; 4],
    pub tree: Node,
    pub minimized: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Node {
    Block(String),
    Split(Box<Split>),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Split {
    pub direction: String,
    pub ratio: f64,
    pub before: Node,
    pub after: Node,
}

impl Window {
    /// Its blocks, minimized ones too.
    pub fn blocks(&self) -> Vec<&str> {
        let layers = self.layers.iter().map(|layer| &layer.tree);
        self.tiled
            .iter()
            .chain(layers)
            .flat_map(Node::blocks)
            .collect()
    }

    fn holds(&self, block: &str) -> bool {
        self.blocks().contains(&block)
    }

    /// Its blocks that aren't minimized.
    fn shown(&self) -> Vec<&str> {
        let layers = self.layers.iter().filter(|layer| !layer.minimized);
        let trees = self.tiled.iter().chain(layers.map(|layer| &layer.tree));
        trees.flat_map(Node::blocks).collect()
    }
}

impl Node {
    pub fn blocks(&self) -> Vec<&str> {
        match self {
            Self::Block(block) => vec![block],
            Self::Split(split) => [split.before.blocks(), split.after.blocks()].concat(),
        }
    }

    fn holds(&self, block: &str) -> bool {
        self.blocks().contains(&block)
    }

    /// What is left without `block`: its neighbour takes its space.
    fn without(self, block: &str) -> Option<Self> {
        match self {
            Self::Block(own) => (own != block).then_some(Self::Block(own)),
            Self::Split(split) => {
                let split = *split;
                match (split.before.without(block), split.after.without(block)) {
                    (Some(before), Some(after)) => Some(Self::Split(Box::new(Split {
                        before,
                        after,
                        ..split
                    }))),
                    (before, after) => before.or(after),
                }
            }
        }
    }

    /// Replace each block by what `with` makes of it.
    fn map(self, with: &impl Fn(String) -> Self) -> Self {
        match self {
            Self::Block(block) => with(block),
            Self::Split(split) => Self::Split(Box::new(Split {
                before: split.before.map(with),
                after: split.after.map(with),
                ..*split
            })),
        }
    }

    /// The innermost split of `direction` with `before` and `after` on its two sides.
    fn border(&mut self, direction: &str, before: &str, after: &str) -> Option<&mut Split> {
        let Self::Split(split) = self else {
            return None;
        };
        let within = |side: &Node| side.holds(before) && side.holds(after);
        if within(&split.before) {
            return split.before.border(direction, before, after);
        }
        if within(&split.after) {
            return split.after.border(direction, before, after);
        }
        let theirs = split.before.holds(before) && split.after.holds(after);
        (theirs && split.direction == direction).then_some(split)
    }

    /// As a view has it, filling `rect`.
    fn json(&self, rect: [f64; 4]) -> Value {
        let split = match self {
            Self::Block(block) => return json!({"rect": rect, "block_id": block}),
            Self::Split(split) => split,
        };
        let [x, y, width, height] = rect;
        let (left, up) = (width * split.ratio, height * split.ratio);
        let (before, after) = match split.direction == HORIZONTAL {
            true => ([x, y, left, height], [x + left, y, width - left, height]),
            false => ([x, y, width, up], [x, y + up, width, height - up]),
        };
        json!({"rect": rect, "split": {
            "direction": split.direction, "ratio": split.ratio,
            "before": split.before.json(before), "after": split.after.json(after),
        }})
    }

    fn of(view: &Value) -> Option<Self> {
        if let Some(block) = view["block_id"].as_str() {
            return Some(Self::Block(block.into()));
        }
        let split = &view["split"];
        Some(Self::Split(Box::new(Split {
            direction: split["direction"].as_str()?.into(),
            ratio: split["ratio"].as_f64()?,
            before: Self::of(&split["before"])?,
            after: Self::of(&split["after"])?,
        })))
    }
}

impl Model {
    /// The session that a `session.view` gave.
    pub fn of(view: &Value) -> Self {
        let text = |value: &Value| value.as_str().expect("a string").to_string();
        let layers = |window: &Value| window["layers"].as_array().expect("layers").clone();
        // Rex gives null for none.
        let windows = view["windows"].as_array().into_iter().flatten();
        let windows = windows.map(|window| {
            let layers = layers(window);
            let (tiled, floating): (Vec<_>, Vec<_>) =
                layers.iter().partition(|layer| layer["kind"] == "tiled");
            Window {
                id: text(&window["window_id"]),
                tiled: tiled.first().and_then(|layer| Node::of(&layer["layout"])),
                layers: floating
                    .into_iter()
                    .map(|layer| Layer {
                        id: text(&layer["layer_id"]),
                        bounds: bounds(&layer["layout"]["rect"]).expect("bounds"),
                        tree: Node::of(&layer["layout"]).expect("a layout"),
                        minimized: layer["state"] == "minimized",
                    })
                    .collect(),
            }
        });
        let mut model = Self {
            session: text(&view["session_id"]),
            windows: windows.collect(),
            active: view["active_window_id"].as_str().map(str::to_string),
            focused: BTreeMap::new(),
            revision: view["revision"].as_u64().unwrap_or(1),
            made: 0,
            closed: Vec::new(),
        };
        model.pass_focus();
        model
    }

    /// The focused block of a window.
    pub fn focused(&self, window: &str) -> Option<&str> {
        self.focused.get(window).map(String::as_str)
    }

    pub fn active(&self) -> Option<&str> {
        self.active.as_deref()
    }

    /// Whether the block closed last comes back to where it was.
    pub fn undoes_exactly(&self) -> bool {
        let last = self.closed.last();
        last.is_none_or(|closed| closed.after == self.windows)
    }

    /// Answer a request about the session, as Rex would.
    pub fn call(&mut self, method: &str, args: &Value) -> Result<Value, Refusal> {
        if method == "client.undo_close" {
            return self.undo_close();
        }
        if args["session_id"] != self.session.as_str() {
            return Err(SESSION_NOT_FOUND);
        }
        let block = |key: &str| args[key].as_str().unwrap_or("").to_string();
        let mut done = json!({});
        match method {
            "session.view" => return Ok(self.view()),
            "session.focus_block" => {
                let (id, was) = (block("block_id"), self.clone());
                self.focus(&id)?;
                if (&was.active, &was.focused) == (&self.active, &self.focused) {
                    return Ok(json!({"revision": self.revision}));
                }
            }
            "session.move_block" => {
                let moved = block("block_id");
                let focused = self.focused.values().any(|b| *b == moved);
                self.move_block(
                    &moved,
                    &block("anchor_block_id"),
                    args["direction"].as_str().unwrap_or(HORIZONTAL),
                    args["side"].as_str() == Some(BEFORE),
                    // Rex takes 0 for none.
                    args["ratio"].as_f64().filter(|r| *r != 0.0).unwrap_or(0.5),
                )?;
                if focused {
                    self.focus(&moved)?;
                }
            }
            "session.swap_blocks" => {
                let pair = [block("block_id"), block("other_block_id")];
                let active = self.active.as_ref().and_then(|w| self.focused.get(w));
                let focused = active.filter(|b| pair.contains(b)).cloned();
                self.swap(&pair[0], &pair[1])?;
                if let Some(focused) = focused {
                    self.focus(&focused)?;
                }
            }
            "session.resize_pane" => self.resize_pane(args)?,
            "session.float_block" => self.float_block(&block("block_id"), &args["bounds"])?,
            "session.resize_layer" => {
                let bounds = bounds(&args["bounds"])?;
                self.layer(args)?.bounds = bounds;
            }
            "session.raise_layer" => self.raise(args)?,
            "session.set_layer_state" => {
                let minimize = args["state"] == "minimized";
                let front = args["focus"] == true || args["raise"] == true;
                if minimize && front {
                    return Err(BAD_REQUEST);
                }
                let layer = self.layer(args)?.id.clone();
                if minimize && self.is_last_shown(&layer) {
                    return Err(BAD_REQUEST);
                }
                self.layer(args)?.minimized = minimize;
                if front {
                    self.raise(args)?;
                }
                if args["focus"] == true {
                    let first = self.layer(args)?.tree.blocks()[0].to_string();
                    self.focus(&first)?;
                }
            }
            "session.new_split" => {
                let made = self.name("block");
                self.put_beside(
                    &made,
                    &block("anchor_id"),
                    args["direction"].as_str().unwrap_or(HORIZONTAL),
                    args["side"].as_str() == Some(BEFORE),
                    0.5,
                )?;
                if args["focus"] == true {
                    self.focus(&made)?;
                }
                done["block_ids"] = json!([made]);
            }
            "session.new_window" => {
                let (id, made) = (self.name("window"), self.name("block"));
                done = json!({"window_id": id, "block_ids": [made]});
                self.active = Some(id.clone());
                self.windows.push(Window {
                    id,
                    tiled: Some(Node::Block(made)),
                    layers: Vec::new(),
                });
            }
            "session.close_window" => {
                let at = self.window(&block("window_id"))?;
                self.windows.remove(at);
            }
            "session.move_window" => self.move_window(args)?,
            "block.close" => self.close(&block("block_id"))?,
            _ => return Err("method_not_found"),
        }
        self.pass_focus();
        self.revision += 1;
        done["revision"] = json!(self.revision);
        Ok(done)
    }

    /// What Rex tells its clients after a change.
    pub fn changed(&self) -> Value {
        json!({"type": "session_event", "payload": {
            "session_id": self.session,
            "event": {"type": "session_view_changed", "payload": {"revision": self.revision}},
        }})
    }

    pub fn view(&self) -> Value {
        let info = |node: &Node| -> Vec<Value> {
            let named =
                |block| json!({"block_id": block, "label": "shell", "creator_name": TERMINAL});
            node.blocks().into_iter().map(named).collect()
        };
        let windows = self.windows.iter().map(|window| {
            let tiled = window.tiled.as_ref();
            let mut layers = vec![json!({
                "kind": "tiled", "layer_id": format!("{}-tiled", window.id),
                "layout": tiled.map(|tree| tree.json([0.0, 0.0, 1.0, 1.0])),
                "blocks": tiled.map(info).unwrap_or_default(),
            })];
            layers.extend(window.layers.iter().map(|layer| {
                let state = layer.minimized.then_some("minimized");
                json!({
                    "kind": "floating", "layer_id": layer.id, "state": state,
                    "layout": layer.tree.json(layer.bounds), "blocks": info(&layer.tree),
                })
            }));
            json!({
                "window_id": window.id, "label": "tab", "layers": layers,
                "focused_block_id": self.focused(&window.id),
            })
        });
        json!({
            "session_id": self.session, "label": "work", "revision": self.revision,
            "active_window_id": self.active,
            "windows": windows.collect::<Vec<_>>(),
        })
    }

    /// The ID of something made here, unlike any other.
    fn name(&mut self, kind: &str) -> String {
        self.made += 1;
        format!("{kind}:00000000-0000-0000-0000-1{:011}", self.made)
    }

    fn window(&self, id: &str) -> Result<usize, Refusal> {
        let at = self.windows.iter().position(|window| window.id == id);
        at.ok_or(NOT_FOUND)
    }

    fn move_window(&mut self, args: &Value) -> Result<(), Refusal> {
        let before = args["before_window_id"].as_str();
        if before.is_some() && args["before_window_id"] == args["window_id"] {
            return Err(BAD_REQUEST);
        }
        let at = self.window(args["window_id"].as_str().unwrap_or(""))?;
        if let Some(before) = before {
            self.window(before)?;
        }
        let window = self.windows.remove(at);
        let to = before.map_or(Ok(self.windows.len()), |before| self.window(before))?;
        self.windows.insert(to, window);
        Ok(())
    }

    fn close(&mut self, block: &str) -> Result<(), Refusal> {
        self.holds(block)?;
        let before = self.windows.clone();
        let mut holders = before.iter().filter(|window| window.holds(block));
        let window = holders.next().ok_or(NOT_FOUND)?.id.clone();

        self.take(block);
        self.show_some();
        self.closed.push(Closed {
            block: block.into(),
            window,
            before,
            after: self.windows.clone(),
        });
        Ok(())
    }

    /// The time in which closes can be undone runs out.
    pub fn expire_closes(&mut self) {
        self.closed.clear();
    }

    /// Bring back the block closed last. If its session changed since, it comes back to a tab of
    /// its own here, where Rex finds it a place near its old one.
    fn undo_close(&mut self) -> Result<Value, Refusal> {
        let closed = self.closed.pop().ok_or(NOT_FOUND)?;
        let mut window = closed.window;
        if self.windows == closed.after {
            self.windows = closed.before;
            // One brought back as the block closed stays.
            for layer in closed.after.iter().flat_map(|w| &w.layers) {
                let mut layers = self.windows.iter_mut().flat_map(|w| &mut w.layers);
                let old = layers.find(|l| l.id == layer.id);
                old.expect("closing makes no layer").minimized = layer.minimized;
            }
        } else {
            window = self.name("window");
            self.windows.push(Window {
                id: window.clone(),
                tiled: Some(Node::Block(closed.block.clone())),
                layers: Vec::new(),
            });
        }
        self.focus(&closed.block)?;
        self.revision += 1;
        Ok(json!({
            "session_id": self.session, "window_id": window, "block_id": closed.block,
        }))
    }

    /// Focus a block, which brings back its layer and shows its window.
    fn focus(&mut self, block: &str) -> Result<(), Refusal> {
        let mut windows = self.windows.iter_mut();
        let window = windows.find(|w| w.holds(block)).ok_or(NOT_FOUND)?;
        for layer in window.layers.iter_mut().filter(|l| l.tree.holds(block)) {
            layer.minimized = false;
        }
        self.active = Some(window.id.clone());
        self.focused.insert(window.id.clone(), block.into());
        self.pass_focus();
        Ok(())
    }

    /// Where the focused block or the active window went, another takes its place.
    fn pass_focus(&mut self) {
        let mut focused = BTreeMap::new();
        for window in &self.windows {
            let shown = window.shown();
            let had = self.focused.get(&window.id);
            let had = had.filter(|had| shown.contains(&had.as_str())).cloned();
            let next = had.or_else(|| shown.first().map(|block| block.to_string()));
            focused.extend(next.map(|block| (window.id.clone(), block)));
        }
        self.focused = focused;

        let active = self.active.take();
        let there = active.filter(|id| self.windows.iter().any(|w| w.id == *id));
        self.active = there.or_else(|| self.windows.first().map(|w| w.id.clone()));
    }

    fn layer(&mut self, args: &Value) -> Result<&mut Layer, Refusal> {
        let mut layers = self.windows.iter_mut().flat_map(|w| &mut w.layers);
        layers
            .find(|l| args["layer_id"] == l.id.as_str())
            .ok_or(NOT_FOUND)
    }

    fn raise(&mut self, args: &Value) -> Result<(), Refusal> {
        for window in &mut self.windows {
            let at = window
                .layers
                .iter()
                .position(|l| args["layer_id"] == l.id.as_str());
            if let Some(at) = at {
                let layer = window.layers.remove(at);
                window.layers.push(layer);
                return Ok(());
            }
        }
        Err(NOT_FOUND)
    }

    /// Whether a tab shows this layer and nothing else.
    fn is_last_shown(&self, layer: &str) -> bool {
        self.windows.iter().any(|window| {
            let mut shown = window.layers.iter().filter(|l| !l.minimized);
            let one = shown.next().is_some_and(|l| l.id == layer);
            window.tiled.is_none() && one && shown.next().is_none()
        })
    }

    fn trees(&mut self) -> impl Iterator<Item = &mut Node> {
        self.windows.iter_mut().flat_map(|window| {
            let layers = window.layers.iter_mut().map(|layer| &mut layer.tree);
            window.tiled.iter_mut().chain(layers)
        })
    }

    fn holds(&mut self, block: &str) -> Result<(), Refusal> {
        let held = self.trees().any(|tree| tree.holds(block));
        held.then_some(()).ok_or(NOT_FOUND)
    }

    /// Take a block out. A layer that empties goes, and so does a window.
    fn take(&mut self, block: &str) {
        for window in &mut self.windows {
            window.tiled = window.tiled.take().and_then(|tree| tree.without(block));
            let layers = std::mem::take(&mut window.layers).into_iter();
            let left = layers.filter_map(|layer| {
                let tree = layer.tree.without(block)?;
                Some(Layer { tree, ..layer })
            });
            window.layers = left.collect();
        }
        self.windows
            .retain(|window| window.tiled.is_some() || !window.layers.is_empty());
    }

    fn put(&mut self, with: impl Fn(String) -> Node) {
        for tree in self.trees() {
            let old = std::mem::replace(tree, Node::Block(String::new()));
            *tree = old.map(&with);
        }
    }

    fn move_block(
        &mut self,
        block: &str,
        anchor: &str,
        direction: &str,
        before: bool,
        ratio: f64,
    ) -> Result<(), Refusal> {
        if block == anchor || !(ratio > 0.0 && ratio < 1.0) {
            return Err(BAD_REQUEST);
        }
        self.holds(block)?;
        self.holds(anchor)?;

        self.take(block);
        self.put_beside(block, anchor, direction, before, ratio)?;
        self.show_some();
        Ok(())
    }

    /// Put a block that is in no tab beside another.
    fn put_beside(
        &mut self,
        block: &str,
        anchor: &str,
        direction: &str,
        before: bool,
        ratio: f64,
    ) -> Result<(), Refusal> {
        self.holds(anchor)?;
        self.put(|own| {
            if own != anchor {
                return Node::Block(own);
            }
            let (moved, own) = (Node::Block(block.into()), Node::Block(own));
            let (before, after) = if before { (moved, own) } else { (own, moved) };
            Node::Split(Box::new(Split {
                direction: direction.into(),
                ratio,
                before,
                after,
            }))
        });
        Ok(())
    }

    /// Bring back the rearmost layer of a tab that shows nothing.
    fn show_some(&mut self) {
        for window in &mut self.windows {
            if window.tiled.is_some() || window.layers.iter().any(|l| !l.minimized) {
                continue;
            }
            window.layers[0].minimized = false;
        }
    }

    fn swap(&mut self, block: &str, other: &str) -> Result<(), Refusal> {
        if block == other {
            return Err(BAD_REQUEST);
        }
        self.holds(block)?;
        self.holds(other)?;
        self.put(|own| {
            Node::Block(match own {
                _ if own == block => other.into(),
                _ if own == other => block.into(),
                _ => own,
            })
        });
        Ok(())
    }

    fn resize_pane(&mut self, args: &Value) -> Result<(), Refusal> {
        let text = |key: &str| args[key].as_str().unwrap_or("");
        let ratio = args["ratio"].as_f64().unwrap_or(0.0);
        if !(ratio > 0.0 && ratio < 1.0) {
            return Err(BAD_REQUEST);
        }
        let (before, after) = (text("before_block_id"), text("after_block_id"));
        if before == after {
            return Err(BAD_REQUEST);
        }
        self.holds(before)?;
        self.holds(after)?;
        let border = self
            .trees()
            .find_map(|tree| tree.border(text("direction"), before, after));
        border.ok_or(BAD_REQUEST)?.ratio = ratio;
        Ok(())
    }

    fn float_block(&mut self, block: &str, at: &Value) -> Result<(), Refusal> {
        let bounds = bounds(at)?;
        self.holds(block)?;
        let tiled = |window: &Window| window.tiled.as_ref().is_some_and(|tree| tree.holds(block));
        let window = self.windows.iter().position(tiled).ok_or(BAD_REQUEST)?;

        self.made += 1;
        let window = &mut self.windows[window];
        window.tiled = window.tiled.take().and_then(|tree| tree.without(block));
        window.layers.push(Layer {
            id: format!("layer:made-{}", self.made),
            bounds,
            tree: Node::Block(block.into()),
            minimized: false,
        });
        Ok(())
    }
}

/// Bounds that Rex takes: some of the tab, and none of it outside.
fn bounds(value: &Value) -> Result<[f64; 4], Refusal> {
    let read: Option<Vec<f64>> = value
        .as_array()
        .and_then(|all| all.iter().map(Value::as_f64).collect());
    let [x, y, width, height] = read
        .and_then(|all| all.try_into().ok())
        .ok_or(BAD_REQUEST)?;
    let fits = x >= 0.0 && y >= 0.0 && x + width <= 1.0 && y + height <= 1.0;
    match fits && width > 0.0 && height > 0.0 {
        true => Ok([x, y, width, height]),
        false => Err(BAD_REQUEST),
    }
}
