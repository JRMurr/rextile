//! Rex sessions as the daemon sees them, and the names that tie them to their windows.

use std::collections::BTreeMap;

use serde::Deserialize;

/// The command that shows each type of pane, by its Rex flavor.
pub type Programs = BTreeMap<String, String>;

pub const TERMINAL_CREATOR: &str = "com.superlogical.terminal";
/// The kind of interface that rextile can draw.
const TERMINAL_UI: &str = "terminal";
const TILED: &str = "tiled";
const MINIMIZED: &str = "minimized";
const BLOCK_PREFIX: &str = "block:";
/// Ghostty's `--class` for a pane: a GTK application id, so no colon. Each block gets its own.
const CLASS_PREFIX: &str = "dev.rextile.b";
/// The class of windows that ask the user something.
pub const PROMPT_CLASS: &str = "dev.rextile.prompt";
const WORKSPACE_PREFIX: &str = "rex-";
/// The workspace that holds the windows of minimized blocks. It is never shown.
pub const SHELF: &str = "rex-minimized";
/// Characters of an ID's UUID kept in a workspace name: its random tail.
const ID_TAIL: usize = 8;

/// The host key of the server rextile is configured with. Other hosts go by their `hosts.list`
/// ID, such as `host:<uuid>`.
pub const LOCAL: &str = "local";

/// A session's tabs and the terminal blocks placed in each.
#[derive(Clone, Debug, PartialEq)]
pub struct Session {
    pub id: String,
    /// The server that holds it: [`LOCAL`] or a host's ID.
    pub host: String,
    pub label: String,
    pub revision: u64,
    pub active_window: Option<String>,
    pub windows: Vec<Window>,
    /// Its terminal blocks that run on another of its server's hosts, with that host's ID.
    pub relayed: BTreeMap<String, String>,
    /// The user's command for each block that has one, in place of the terminal.
    pub programs: BTreeMap<String, String>,
}

/// One Rex window, a tab: one hidden workspace.
#[derive(Clone, Debug, PartialEq)]
pub struct Window {
    pub id: String,
    pub label: String,
    /// Its terminal blocks: the tiled ones in layout order, then the floating ones.
    pub blocks: Vec<String>,
    /// The tiled layout of its terminal blocks.
    pub tree: Option<Tree>,
    /// The terminal blocks shown over the layout, from back to front.
    pub floats: Vec<Float>,
    /// The terminal blocks that run on without a window, from back to front.
    pub minimized: Vec<Float>,
    /// The block that fills the tab, in front of the others.
    pub zoomed: Option<String>,
    /// The block that has Rex's focus in the tab, unless it can't be shown.
    pub focused: Option<String>,
}

/// A block over a tab's layout.
#[derive(Clone, Debug, PartialEq)]
pub struct Float {
    pub block: String,
    pub area: Area,
    /// Rex's layer that holds it, maybe with others.
    pub layer: String,
}

/// Part of a tab, in shares of its width and height.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq)]
#[serde(from = "[f64; 4]")]
pub struct Area {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl From<[f64; 4]> for Area {
    fn from([x, y, width, height]: [f64; 4]) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }
}

impl Area {
    /// The part that holds both.
    pub fn with(self, other: Area) -> Area {
        let (x, y) = (self.x.min(other.x), self.y.min(other.y));
        Area {
            x,
            y,
            width: (self.x + self.width).max(other.x + other.width) - x,
            height: (self.y + self.height).max(other.y + other.height) - y,
        }
    }

    /// Where it goes along with a part of it that went from `was` to `now`.
    pub fn follow(self, was: Area, now: Area) -> Area {
        // Divided first, so that a part that is the whole goes exactly to `now`.
        Area {
            x: now.x + (self.x - was.x) / was.width * now.width,
            y: now.y + (self.y - was.y) / was.height * now.height,
            width: self.width / was.width * now.width,
            height: self.height / was.height * now.height,
        }
    }

    /// Moved into the tab, and shrunk if it is larger.
    pub fn fitted(self) -> Area {
        let (width, height) = (self.width.min(1.0), self.height.min(1.0));
        Area {
            x: self.x.clamp(0.0, 1.0 - width),
            y: self.y.clamp(0.0, 1.0 - height),
            width,
            height,
        }
    }
}

impl Window {
    pub fn is_minimized(&self, block: &str) -> bool {
        self.minimized.iter().any(|float| float.block == block)
    }

    /// The blocks that get a window.
    pub fn drawn(&self) -> impl Iterator<Item = &String> {
        self.blocks.iter().filter(|b| !self.is_minimized(b))
    }
}

/// A tab's split tree, holding terminal blocks only.
#[derive(Clone, Debug, PartialEq)]
pub enum Tree {
    Leaf(String),
    Split(Box<Split>),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Split {
    pub direction: Direction,
    /// The `before` side's share.
    pub ratio: f64,
    /// Left or top.
    pub before: Tree,
    /// Right or bottom.
    pub after: Tree,
}

/// How a split lays out its sides.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum Direction {
    /// Side by side.
    Horizontal,
    /// Stacked.
    Vertical,
}

/// Which part of a split a moved block takes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Half {
    Before,
    After,
}

/// A change the user made to the windows, for Rex to apply.
#[derive(Clone, Debug, PartialEq)]
pub enum Intent {
    Swap {
        block: String,
        other: String,
    },
    /// Set the ratio of the innermost `direction` split between `before` and `after`.
    Resize {
        direction: Direction,
        before: String,
        after: String,
        ratio: f64,
    },
    /// Put `block` in a new split beside `anchor`.
    Move {
        block: String,
        anchor: String,
        direction: Direction,
        half: Half,
        /// The new split's; Rex's own default without one.
        ratio: Option<f64>,
    },
}

impl Intent {
    /// The blocks it names.
    pub fn blocks(&self) -> Vec<&str> {
        match self {
            Intent::Swap { block, other } => vec![block, other],
            Intent::Resize { before, after, .. } => vec![before, after],
            Intent::Move { block, anchor, .. } => vec![block, anchor],
        }
    }
}

impl Tree {
    /// The leaves in layout order: each split's `before` side first.
    pub fn leaves(&self) -> Vec<&str> {
        match self {
            Tree::Leaf(block) => vec![block],
            Tree::Split(split) => {
                let mut leaves = split.before.leaves();
                leaves.extend(split.after.leaves());
                leaves
            }
        }
    }

    /// Its first leaf.
    pub fn first(&self) -> &str {
        match self {
            Tree::Leaf(block) => block,
            Tree::Split(split) => split.before.first(),
        }
    }

    /// Its last leaf.
    pub fn last(&self) -> &str {
        match self {
            Tree::Leaf(block) => block,
            Tree::Split(split) => split.after.last(),
        }
    }

    /// Whether both split alike, whatever their blocks and ratios.
    pub fn nested_as(&self, other: &Tree) -> bool {
        match (self, other) {
            (Tree::Leaf(_), Tree::Leaf(_)) => true,
            (Tree::Split(a), Tree::Split(b)) => {
                a.direction == b.direction
                    && a.before.nested_as(&b.before)
                    && a.after.nested_as(&b.after)
            }
            _ => false,
        }
    }

    /// How to put `block` back once it is taken out of the tree. Beside several, it can go next to
    /// one of them only. `None` if it is alone.
    pub fn home(&self, block: &str) -> Option<Intent> {
        let Tree::Split(split) = self else {
            return None;
        };
        let is = |side: &Tree| matches!(side, Tree::Leaf(leaf) if leaf == block);
        let (anchor, half) = if is(&split.before) {
            (split.after.first(), Half::Before)
        } else if is(&split.after) {
            (split.before.last(), Half::After)
        } else {
            let before = split.before.home(block);
            return before.or_else(|| split.after.home(block));
        };
        Some(Intent::Move {
            block: block.into(),
            anchor: anchor.into(),
            direction: split.direction,
            half,
            ratio: Some(split.ratio),
        })
    }

    /// The tree with only the blocks that `keep` accepts. A split losing a side becomes the other.
    pub fn only(&self, keep: &impl Fn(&str) -> bool) -> Option<Tree> {
        let split = match self {
            Tree::Leaf(block) => return keep(block).then(|| self.clone()),
            Tree::Split(split) => split,
        };
        match (split.before.only(keep), split.after.only(keep)) {
            (Some(before), Some(after)) => Some(Tree::Split(Box::new(Split {
                before,
                after,
                ..**split
            }))),
            (side, None) | (None, side) => side,
        }
    }

    /// The tree of `node`'s blocks that `keep` accepts. A split losing a side becomes the other.
    fn prune(node: &Node, keep: &impl Fn(&str) -> bool) -> Option<Tree> {
        if let Some(id) = &node.block_id {
            return keep(id).then(|| Tree::Leaf(id.clone()));
        }

        let split = node.split.as_ref()?;
        let before = Tree::prune(&split.before, keep);
        let after = Tree::prune(&split.after, keep);
        match (before, after) {
            (Some(before), Some(after)) => Some(Tree::Split(Box::new(Split {
                direction: split.direction,
                ratio: split.ratio,
                before,
                after,
            }))),
            (side, None) | (None, side) => side,
        }
    }
}

impl Session {
    /// The terminal blocks of all its tabs.
    pub fn blocks(&self) -> impl Iterator<Item = &String> {
        self.windows.iter().flat_map(|w| &w.blocks)
    }

    /// Its blocks that are drawn as terminals, or that `programs` can show.
    pub fn from_view(view: &View, programs: &Programs) -> Self {
        let windows = view
            .windows
            .iter()
            .map(|window| {
                let tree = shown_tree(window, programs);
                let tiled = tree.iter().flat_map(Tree::leaves).map(str::to_string);
                let mut blocks: Vec<String> = tiled.collect();
                let mut floats = Vec::new();
                let mut minimized = Vec::new();
                // A kind of layer yet to come floats too.
                for layer in window.layers.iter().filter(|layer| layer.kind != TILED) {
                    let shown = layer.floats(programs);
                    blocks.extend(shown.iter().map(|float| float.block.clone()));
                    match layer.is_minimized() {
                        true => minimized.extend(shown),
                        false => floats.extend(shown),
                    }
                }
                let zoomed = window.zoomed_block_id.as_ref();
                let zoomed = zoomed.or(window.tiled_zoomed_block_id.as_ref());
                let zoomed = zoomed.filter(|block| blocks.contains(block)).cloned();
                let focused = window.focused_block_id.as_ref();
                let focused = focused.filter(|block| blocks.contains(block)).cloned();
                Window {
                    id: window.window_id.clone(),
                    label: window.label.clone(),
                    blocks,
                    tree,
                    floats,
                    minimized,
                    zoomed,
                    focused,
                }
            })
            .collect::<Vec<Window>>();

        let shown: Vec<&String> = windows.iter().flat_map(|w| &w.blocks).collect();
        let infos = || {
            view.windows
                .iter()
                .flat_map(|w| &w.layers)
                .flat_map(|l| &l.blocks)
                .filter(|b| shown.contains(&&b.block_id))
        };
        let relayed = infos()
            .filter_map(|b| Some((b.block_id.clone(), b.host.clone()?)))
            .collect();
        let programs = infos()
            .filter_map(|b| Some((b.block_id.clone(), b.program(programs)?.clone())))
            .collect();

        Session {
            id: view.session_id.clone(),
            host: LOCAL.into(),
            label: view.label.clone(),
            revision: view.revision,
            active_window: view.active_window_id.clone(),
            windows,
            relayed,
            programs,
        }
    }

    /// The tab Rex has active, else the first.
    pub fn active_tab(&self) -> Option<&Window> {
        let mut tabs = self.windows.iter();
        let active = tabs.find(|w| Some(&w.id) == self.active_window.as_ref());
        active.or(self.windows.first())
    }

    /// The host every terminal block runs on, when that is one other host.
    pub fn runs_on(&self) -> Option<&str> {
        let mut blocks = self.blocks();
        let host = self.relayed.get(blocks.next()?)?;
        blocks
            .all(|b| self.relayed.get(b) == Some(host))
            .then_some(host.as_str())
    }
}

/// A window's tiled layout of the blocks that can be shown, from its first tiled layer that has
/// one.
fn shown_tree(window: &ViewWindow, programs: &Programs) -> Option<Tree> {
    window
        .layers
        .iter()
        .filter(|layer| layer.kind == TILED)
        .find_map(|layer| Tree::prune(layer.layout.as_ref()?, &|id| layer.shows(id, programs)))
}

/// What a block's window title names.
#[derive(Debug, PartialEq)]
pub struct Labels {
    pub session: String,
    pub tab: String,
    pub block: String,
}

impl Labels {
    /// The labels of `block`, its tab and its session; `None` if the view lacks the block.
    pub fn of(view: &View, block: &str) -> Option<Self> {
        for window in &view.windows {
            let found = window
                .layers
                .iter()
                .flat_map(|layer| &layer.blocks)
                .find(|b| b.block_id == block);
            if let Some(found) = found {
                return Some(Labels {
                    session: view.label.clone(),
                    tab: window.label.clone(),
                    block: found.label.clone(),
                });
            }
        }
        None
    }
}

/// The workspace for a Rex window: `rex-<session>-<window>`, from the random tail
/// of each ID, so it stays the same when either is renamed.
pub fn workspace(session: &str, window: &str) -> String {
    format!("{WORKSPACE_PREFIX}{}-{}", tail(session), tail(window))
}

/// Whether a workspace is a Rex window's or the [`SHELF`], by its name.
pub fn is_workspace(name: &str) -> bool {
    if name == SHELF {
        return true;
    }
    let tails = name.strip_prefix(WORKSPACE_PREFIX);
    let Some((session, window)) = tails.and_then(|t| t.split_once('-')) else {
        return false;
    };
    let is_tail = |t: &str| t.len() == ID_TAIL && t.bytes().all(|b| b.is_ascii_hexdigit());
    is_tail(session) && is_tail(window)
}

/// Whether two workspaces are of one tab, which another session may hold by now.
pub fn same_tab(one: &str, other: &str) -> bool {
    let tab = |name: &str| name.rsplit_once('-').map(|(_, tab)| tab.to_string());
    tab(one) == tab(other)
}

fn tail(id: &str) -> &str {
    &id[id.len().saturating_sub(ID_TAIL)..]
}

/// The Ghostty class that tags a block's window.
pub fn block_class(block: &str) -> String {
    let uuid = block.strip_prefix(BLOCK_PREFIX).unwrap_or(block);
    format!("{CLASS_PREFIX}{uuid}")
}

/// The block a window class tags, if it is one of ours.
pub fn class_block(class: &str) -> Option<String> {
    let uuid = class.strip_prefix(CLASS_PREFIX)?;
    if uuid.is_empty() {
        return None;
    }
    Some(format!("{BLOCK_PREFIX}{uuid}"))
}

/// `session.view`'s result, as far as the daemon reads it.
#[derive(Debug, Deserialize)]
pub struct View {
    pub session_id: String,
    pub label: String,
    pub revision: u64,
    pub active_window_id: Option<String>,
    #[serde(default)]
    pub windows: Vec<ViewWindow>,
}

#[derive(Debug, Deserialize)]
pub struct ViewWindow {
    pub window_id: String,
    pub label: String,
    #[serde(default)]
    pub layers: Vec<Layer>,
    #[serde(default)]
    pub focused_block_id: Option<String>,
    /// The focused block, if zoomed.
    #[serde(default)]
    pub zoomed_block_id: Option<String>,
    /// The zoomed block of the tiled layer, focused or not.
    #[serde(default)]
    pub tiled_zoomed_block_id: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct Layer {
    #[serde(default)]
    pub layer_id: String,
    pub kind: String,
    /// Left out for a normal one.
    #[serde(default)]
    pub state: Option<String>,
    pub layout: Option<Node>,
    #[serde(default)]
    pub blocks: Vec<BlockInfo>,
}

#[derive(Debug, Deserialize)]
pub struct Node {
    /// Its part of the tab.
    pub rect: Option<Area>,
    pub block_id: Option<String>,
    pub split: Option<Box<ViewSplit>>,
}

impl Layer {
    /// Whether a block in it can be shown.
    fn shows(&self, id: &str, programs: &Programs) -> bool {
        let mut blocks = self.blocks.iter();
        blocks.any(|b| b.block_id == id && (b.is_terminal() || b.program(programs).is_some()))
    }

    /// Its blocks that can be shown, each where the layer has it.
    fn floats(&self, programs: &Programs) -> Vec<Float> {
        let mut floats = Vec::new();
        let mut left: Vec<&Node> = self.layout.iter().collect();
        while let Some(node) = left.pop() {
            if let Some(split) = &node.split {
                left.extend([&split.after, &split.before]);
            }
            let (Some(block), Some(area)) = (&node.block_id, node.rect) else {
                continue;
            };
            if self.shows(block, programs) {
                let block = block.clone();
                let layer = self.layer_id.clone();
                floats.push(Float { block, area, layer });
            }
        }
        floats
    }

    fn is_minimized(&self) -> bool {
        self.state.as_deref() == Some(MINIMIZED)
    }
}

#[derive(Debug, Deserialize)]
pub struct ViewSplit {
    pub direction: Direction,
    pub ratio: f64,
    pub before: Node,
    pub after: Node,
}

#[derive(Debug, Deserialize)]
pub struct BlockInfo {
    pub block_id: String,
    #[serde(default)]
    pub label: String,
    pub creator_name: String,
    /// Its type, such as `com.superlogical.fs.browser`.
    #[serde(default)]
    pub flavor: String,
    /// The host it runs on, when not its server.
    #[serde(default)]
    pub host: Option<String>,
    /// The kinds of interface it has. Older Rex servers leave it out.
    #[serde(default)]
    pub ui: Option<Vec<String>>,
}

impl BlockInfo {
    /// Whether it is drawn as a terminal: a shell, or another block such as a file viewer.
    fn is_terminal(&self) -> bool {
        match &self.ui {
            Some(kinds) => kinds.iter().any(|kind| kind == TERMINAL_UI),
            None => self.creator_name == TERMINAL_CREATOR,
        }
    }

    fn program<'a>(&self, programs: &'a Programs) -> Option<&'a String> {
        programs.get(&self.flavor)
    }
}

#[cfg(test)]
mod tests;
