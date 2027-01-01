//! Sway: its IPC socket, which takes commands, answers what is on screen and sends events. A
//! tab is a workspace of its own here, named as the rest of rextile names it.
//!
//! Tried against sway 1.12. See sway-ipc(7).

mod layout;
mod wire;

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use anyhow::{Context, Result, bail, ensure};
use async_trait::async_trait;
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use tokio::io::AsyncRead;
use tokio::net::UnixStream;

use crate::model::{Area, Tree, is_workspace};
use crate::wm::{self, Binds, Event, Manner, Placed, Rearranged, Wm, Zoom, answers, dial, newest};
use layout::{Held, Size};
use wire::{Kind, Reader};

/// Sway's socket in the runtime directory is `sway-ipc.<uid>.<pid>.sock`.
/// How sway refuses a command whose criteria no window meets.
const NO_MATCH: &str = "No matching node.";
const SOCKET_PREFIX: &str = "sway-ipc.";
/// What the daemon follows.
const EVENTS: [&str; 5] = ["window", "workspace", "binding", "mode", "tick"];
/// What a tick of the daemon's own starts with, before its mark.
const MARK: &str = "rextile mark ";
/// The mode that is on while the user's binds are off.
const NO_BINDS: &str = "rex-key";
const USUAL_BINDS: &str = "default";

/// The waits before each look at a floating window's size: a program can take a while to draw.
const SIZE_CHECKS_MS: [u64; 5] = [50, 100, 200, 400, 800];

/// The running sway.
#[derive(Clone, Debug)]
pub struct Sway {
    socket: PathBuf,
    /// The workspace a tab last replaced on each output, by name. Sway forgets an empty one.
    replaced: Arc<Mutex<BTreeMap<String, String>>>,
    /// Each tab as sway had it once arranged. Sizes differ from those asked where sway refused
    /// them, which isn't the user's doing.
    settled: Arc<Mutex<BTreeMap<String, Settled>>>,
    /// The classes whose windows sway was told to float. It forgets no rule, but a later one wins.
    floating: Arc<Mutex<BTreeSet<String>>>,
    /// Where each floating window was last asked to be, by its container.
    areas: Arc<Mutex<BTreeMap<i64, Area>>>,
}

#[derive(Clone, Debug)]
struct Settled {
    /// The tree it was arranged by.
    wanted: Tree,
    /// The size of the whole.
    area: Size,
    /// What sway made of it.
    tree: Tree,
}

impl Settled {
    /// `None` if the user has it in a layout that Rex has no word for, such as tabbed.
    fn new(held: &Held, wanted: Tree) -> Option<Self> {
        Some(Self {
            wanted,
            area: held.area(),
            tree: held.read()?,
        })
    }
}

/// What a command came to; a line can hold several.
#[derive(Deserialize)]
struct Outcome {
    success: bool,
    error: Option<String>,
}

/// An output, a workspace, or a container with or without a window.
#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(Default))]
struct Node {
    id: i64,
    name: Option<String>,
    #[serde(rename = "type")]
    kind: String,
    #[serde(default)]
    focused: bool,
    /// How its children sit, such as `splith`.
    #[serde(default)]
    layout: String,
    /// Without its title bar.
    #[serde(default)]
    rect: Rect,
    /// Its title bar.
    #[serde(default)]
    deco_rect: Rect,
    /// Only a window's container has one.
    pid: Option<i32>,
    /// A Wayland window's class.
    app_id: Option<String>,
    /// An X11 window's.
    window_properties: Option<X11>,
    #[serde(default)]
    nodes: Vec<Node>,
    #[serde(default)]
    floating_nodes: Vec<Node>,
}

#[derive(Debug, Default, Deserialize)]
struct Rect {
    x: f64,
    y: f64,
    width: f64,
    height: f64,
}

#[derive(Debug, Deserialize)]
struct X11 {
    class: Option<String>,
}

#[derive(Deserialize)]
struct Workspace {
    name: String,
    output: String,
    /// Whether an output shows it, focused or not.
    visible: bool,
    focused: bool,
}

/// The workspaces there are.
struct Screen(Vec<Workspace>);

impl Screen {
    fn named(&self, name: &str) -> Option<&Workspace> {
        self.0.iter().find(|w| w.name == name)
    }

    fn focused(&self) -> Option<&Workspace> {
        self.0.iter().find(|w| w.focused)
    }

    /// The workspace to show on `output` instead of a tab: the one the tab replaced, unless that
    /// is on another output by now; else one of the user's there; else a new one.
    fn beneath(&self, output: &str, replaced: Option<String>) -> String {
        let here = |name: &String| self.named(name).is_none_or(|w| w.output == output);
        if let Some(replaced) = replaced.filter(here) {
            return replaced;
        }

        let mut users = self.0.iter().filter(|w| !is_workspace(&w.name));
        if let Some(own) = users.find(|w| w.output == output) {
            return own.name.clone();
        }
        let mut numbers = (1..).map(|n: u32| n.to_string());
        let free = numbers.find(|n| self.named(n).is_none());
        free.expect("numbers don't run out")
    }
}

impl Sway {
    fn at(socket: PathBuf) -> Self {
        Self {
            socket,
            replaced: Arc::default(),
            settled: Arc::default(),
            floating: Arc::default(),
            areas: Arc::default(),
        }
    }

    /// The sway the environment names, if it answers.
    pub fn named() -> Option<Self> {
        let socket = PathBuf::from(std::env::var_os("SWAYSOCK")?);
        answers(&socket).then(|| Self::at(socket))
    }

    /// The newest sway that answers.
    pub fn running(runtime: &Path) -> Option<Self> {
        let files = std::fs::read_dir(runtime).ok()?.flatten();
        let sockets = files
            .filter(|f| f.file_name().to_string_lossy().starts_with(SOCKET_PREFIX))
            .map(|f| f.path());
        newest(sockets.filter(|socket| answers(socket))).map(Self::at)
    }

    /// The workspace a tab replaced on `output`.
    fn replaced_on(&self, output: &str) -> Option<String> {
        let replaced = self.replaced.lock().expect("no panic holds it");
        replaced.get(output).cloned()
    }

    async fn connect(&self) -> Result<UnixStream> {
        dial(&self.socket).await
    }

    /// One request on its own connection.
    async fn ask<T: DeserializeOwned>(&self, kind: Kind, payload: &str) -> Result<T> {
        let mut socket = self.connect().await?;
        wire::write(&mut socket, kind, payload).await?;
        let answer = Reader::new(socket)
            .next()
            .await?
            .context("sway closed the connection")?;
        ensure!(answer.kind == kind as u32, "sway answered something else");
        serde_json::from_str(&answer.payload).with_context(|| format!("reading {kind:?}"))
    }

    /// Run sway commands, as in its config; `;` separates several.
    async fn run(&self, commands: &str) -> Result<()> {
        let outcomes: Vec<Outcome> = self.ask(Kind::RunCommand, commands).await?;
        let Some(failed) = outcomes.into_iter().find(|o| !o.success) else {
            return Ok(());
        };
        bail!("{commands}: {}", failed.error.unwrap_or_default());
    }

    /// Gives the part of the tree laid out: `None` if there was nothing to.
    async fn lay_out(&self, tab: &str, tree: &Tree) -> Result<Option<Tree>> {
        let screen = self.tree().await?;
        let Some(workspace) = screen.workspace(tab) else {
            return Ok(None);
        };
        let tiled = layout::tiled(workspace);
        let Some(tree) = tree.only(&|block| tiled.contains(block)) else {
            return Ok(None);
        };
        let held = Held::of(workspace, &tree).expect("panes of the tree");
        if held.matches(&tree) {
            self.size(&held, &tree).await?;
            return Ok(Some(tree));
        }

        let build = layout::build(tab, &tree, &held.panes());
        self.run(&build).await?;
        let screen = self.tree().await?;
        let workspace = screen.workspace(tab);
        let held = workspace.and_then(|w| Held::of(w, &tree));
        let held = held.with_context(|| gone(tab))?;
        self.size(&held, &tree).await?;
        Ok(Some(tree))
    }

    fn settled(&self) -> MutexGuard<'_, BTreeMap<String, Settled>> {
        self.settled.lock().expect("no panic holds it")
    }

    fn areas(&self) -> MutexGuard<'_, BTreeMap<i64, Area>> {
        self.areas.lock().expect("no panic holds it")
    }

    /// See that a window that floats anew gets its size. Sway takes on the size of a floating
    /// window's next frame, which may be one from before.
    async fn hold_size(&self, window: i64, tab: &str, area: Area) -> Result<()> {
        for wait in SIZE_CHECKS_MS {
            tokio::time::sleep(Duration::from_millis(wait)).await;
            let screen = self.tree().await?;
            // Another place was asked for since, or none.
            if self.areas().get(&window) != Some(&area) {
                return Ok(());
            }
            let workspace = screen.workspace(tab).with_context(|| gone(tab))?;
            let mut floating = workspace.floating_nodes.iter();
            let Some(node) = floating.find(|node| node.id == window) else {
                return Ok(());
            };
            if let Some(grow) = layout::grow(node, &workspace.rect, area) {
                self.run(&grow).await?;
            }
        }
        Ok(())
    }

    /// The rule that opens the next window of `class` as asked, if sway needs one.
    fn rule(&self, class: &str, manner: Manner) -> Option<String> {
        let mut floats = self.floating.lock().expect("no panic holds it");
        match manner {
            Manner::Floating => {
                floats.insert(class.into());
                Some(floating(class, "enable"))
            }
            Manner::Tiled => floats.remove(class).then(|| floating(class, "disable")),
        }
    }

    async fn size(&self, held: &Held<'_>, tree: &Tree) -> Result<()> {
        let commands = layout::resize(held, tree);
        if commands.is_empty() {
            return Ok(());
        }
        self.run(&commands.join("; ")).await
    }

    async fn workspaces(&self) -> Result<Vec<Workspace>> {
        self.ask(Kind::GetWorkspaces, "").await
    }

    async fn tree(&self) -> Result<Node> {
        self.ask(Kind::GetTree, "").await
    }
}

#[async_trait]
impl Wm for Sway {
    async fn exec(&self, command: &str) -> Result<()> {
        self.run(&exec(command)).await
    }

    /// One to float does so from the start: tiled first, a window may take its own default size
    /// once it floats.
    async fn spawn(&self, command: &str, class: &str, tab: &str, manner: Manner) -> Result<()> {
        let mut commands = vec![format!("assign {} workspace {tab}", of_class(class))];
        commands.extend(self.rule(class, manner));
        commands.push(exec(command));
        self.run(&commands.join("; ")).await
    }

    async fn float(&self, address: &str, tab: &str, area: Area) -> Result<()> {
        let screen = self.tree().await?;
        let workspace = screen.workspace(tab).with_context(|| gone(tab))?;
        let window = address.parse().context("a window's address")?;
        self.areas().insert(window, area);
        self.run(&layout::float(window, tab, &workspace.rect, area))
            .await?;

        let sway = self.clone();
        let tab = tab.to_string();
        tokio::spawn(async move {
            // It may have closed, or sway quit.
            let _ = sway.hold_size(window, &tab, area).await;
        });
        Ok(())
    }

    async fn tile(&self, address: &str) -> Result<()> {
        self.areas()
            .remove(&address.parse().context("a window's address")?);
        self.run(&format!("[con_id={address}] floating disable"))
            .await
    }

    async fn stack(&self, tab: &str, addresses: &[String]) -> Result<()> {
        let screen = self.tree().await?;
        let workspace = screen.workspace(tab).with_context(|| gone(tab))?;
        let floating = |address: &String| {
            let mut nodes = workspace.floating_nodes.iter();
            nodes.find(|node| node.id.to_string() == *address)
        };
        let nodes: Vec<&Node> = addresses.iter().filter_map(floating).collect();
        if nodes.len() < 2 {
            return Ok(());
        }
        self.run(&layout::stack(tab, &nodes)).await
    }

    async fn give_focus(&self, address: &str) -> Result<()> {
        self.run(&format!("[con_id={address}] focus")).await
    }

    /// In two steps if no window there has the focus: sway has no criterion for that.
    async fn focus_on_screen(&self, tab: &str, address: &str) -> Result<()> {
        self.focus_within(tab, address).await?;
        if self.focused().await?.is_some() {
            return Ok(());
        }
        let screen = Screen(self.workspaces().await?);
        match screen.focused().is_some_and(|here| here.name == tab) {
            true => self.give_focus(address).await,
            false => Ok(()),
        }
    }

    async fn focus_within(&self, _tab: &str, address: &str) -> Result<()> {
        let focus = format!("[con_id={address} workspace=__focused__] focus");
        match self.run(&focus).await {
            // The focus has left the tab.
            Err(err) if err.to_string().ends_with(NO_MATCH) => Ok(()),
            done => done,
        }
    }

    async fn popup(&self, command: &str, class: &str) -> Result<()> {
        let float = floating(class, "enable");
        self.run(&format!("{float}; {}", exec(command))).await
    }

    async fn show(&self, tab: &str) -> Result<()> {
        let screen = Screen(self.workspaces().await?);
        let Some(here) = screen.focused() else {
            bail!("sway has no output to show {tab} on");
        };
        if !is_workspace(&here.name) {
            let mut replaced = self.replaced.lock().expect("no panic holds it");
            replaced.insert(here.output.clone(), here.name.clone());
        }

        let away = screen
            .named(tab)
            .filter(|t| !t.visible && t.output != here.output);
        let fetch = away.map(|_| {
            let output = quoted(&here.output);
            format!(r#"[workspace="^{tab}$"] move workspace to output {output}; "#)
        });
        let fetch = fetch.unwrap_or_default();
        self.run(&format!("{fetch}{}", switch(tab))).await
    }

    /// The workspace the tab replaced comes back.
    async fn hide(&self, tab: &str) -> Result<()> {
        let screen = Screen(self.workspaces().await?);
        let Some(shown) = screen.named(tab).filter(|t| t.visible) else {
            return Ok(());
        };
        let replaced = self.replaced_on(&shown.output);
        let back = switch(&screen.beneath(&shown.output, replaced));

        let elsewhere = screen.focused().filter(|w| w.output != shown.output);
        let Some(elsewhere) = elsewhere else {
            return self.run(&back).await;
        };
        let (there, here) = (quoted(&shown.output), quoted(&elsewhere.output));
        self.run(&format!(
            "focus output {there}; {back}; focus output {here}"
        ))
        .await
    }

    /// Sway places only windows that are there.
    fn arrangeable(&self, tree: &Tree, open: &BTreeSet<String>) -> Option<Tree> {
        tree.only(&|block| open.contains(block))
    }

    /// Panes that aren't tiled in the tab are left out.
    async fn arrange(&self, tab: &str, tree: &Tree) -> Result<()> {
        self.settled().remove(tab);
        let Some(tree) = self.lay_out(tab, tree).await? else {
            return Ok(());
        };

        let screen = self.tree().await?;
        let settled = screen
            .workspace(tab)
            .and_then(|workspace| Held::of(workspace, &tree))
            .and_then(|held| Settled::new(&held, tree));
        if let Some(settled) = settled {
            self.settled().insert(tab.into(), settled);
        }
        Ok(())
    }

    /// The tabs whose panes the user laid out anew since they were arranged, or since this was
    /// last asked. One with panes come or gone isn't told: it is about to be arranged.
    async fn rearranged(&self) -> Result<Vec<Rearranged>> {
        let screen = self.tree().await?;
        let known: Vec<(String, Settled)> = self.settled().clone().into_iter().collect();
        let mut rearranged = Vec::new();
        for (tab, had) in known {
            let Some(workspace) = screen.workspace(&tab) else {
                continue;
            };
            let blocks: BTreeSet<String> =
                had.tree.leaves().into_iter().map(str::to_string).collect();
            if layout::tiled(workspace) != blocks {
                continue;
            }
            let held = Held::of(workspace, &had.tree).expect("panes of the tree");
            let Some(has) = Settled::new(&held, had.wanted.clone()) else {
                continue;
            };

            // The tab has another size, as on another output: what sway had to refuse may fit.
            if has.area != had.area && has.tree.nested_as(&had.tree) {
                self.arrange(&tab, &had.wanted).await?;
                continue;
            }
            let now = layout::settle(has.tree, &had.tree, has.area);
            if now == had.tree {
                continue;
            }
            let settled = Settled {
                wanted: now.clone(),
                area: has.area,
                tree: now.clone(),
            };
            self.settled().insert(tab.clone(), settled);
            rearranged.push(Rearranged {
                tab,
                was: had.tree,
                now,
            });
        }
        Ok(rearranged)
    }

    fn misses_resizes(&self) -> bool {
        true
    }

    /// An emptied workspace stays on screen.
    async fn forget(&self, tab: &str) -> Result<()> {
        self.hide(tab).await
    }

    async fn move_to(&self, address: &str, tab: &str) -> Result<()> {
        self.run(&format!(
            "[con_id={address}] move --no-auto-back-and-forth container to workspace {tab}"
        ))
        .await
    }

    async fn release(&self, address: &str) -> Result<()> {
        let windows = self.tree().await?.windows();
        let window = windows.into_iter().find(|w| w.address == address);
        let window = window.with_context(|| format!("no window {address}"))?;
        let Some(tab) = window.hidden else {
            return Ok(());
        };

        let screen = Screen(self.workspaces().await?);
        let output = &screen.named(&tab).with_context(|| gone(&tab))?.output;
        let behind = quoted(&screen.beneath(output, self.replaced_on(output)));
        self.run(&format!(
            "[con_id={address}] move --no-auto-back-and-forth container to workspace {behind}"
        ))
        .await
    }

    async fn close(&self, address: &str) -> Result<()> {
        self.run(&format!("[con_id={address}] kill")).await
    }

    async fn windows(&self) -> Result<Vec<Placed>> {
        Ok(self.tree().await?.windows())
    }

    async fn focused(&self) -> Result<Option<Placed>> {
        Ok(self.tree().await?.focused())
    }

    async fn shown_tabs(&self) -> Result<BTreeSet<String>> {
        Ok(shown(self.workspaces().await?))
    }

    async fn binds(&self) -> Result<Binds> {
        #[derive(Deserialize)]
        struct State {
            name: String,
        }
        let state: State = self.ask(Kind::GetBindingState, "").await?;
        Ok(match state.name.as_str() {
            NO_BINDS => Binds::Off,
            _ => Binds::On,
        })
    }

    async fn set_binds(&self, binds: Binds) -> Result<()> {
        let usual = format!("mode {USUAL_BINDS}");
        let commands = match binds {
            Binds::On => usual,
            // Made each time, as a reload drops it.
            Binds::Off => format!("mode {NO_BINDS} bindsym Escape {usual}; mode {NO_BINDS}"),
        };
        self.run(&commands).await
    }

    async fn events(&self) -> Result<Box<dyn wm::Events>> {
        let mut socket = self.connect().await?;
        let wanted = json!(EVENTS).to_string();
        wire::write(&mut socket, Kind::Subscribe, &wanted).await?;
        let mut messages = Reader::new(socket);
        let answer = messages
            .next()
            .await?
            .context("sway closed the connection")?;
        let outcome: Outcome = serde_json::from_str(&answer.payload)?;
        ensure!(outcome.success, "sway sends no events");
        Ok(Box::new(Events(messages)))
    }

    async fn mark(&self, mark: u64) -> Result<()> {
        let sent: Outcome = self.ask(Kind::SendTick, &format!("{MARK}{mark}")).await?;
        ensure!(sent.success, "sway sends no ticks");
        Ok(())
    }
}

impl Node {
    fn class(&self) -> Option<&str> {
        let x11 = self.window_properties.as_ref();
        self.app_id
            .as_deref()
            .or_else(|| x11.and_then(|w| w.class.as_deref()))
    }

    /// The workspace with this name.
    fn workspace(&self, name: &str) -> Option<&Node> {
        if self.kind == "workspace" && self.name.as_deref() == Some(name) {
            return Some(self);
        }
        self.nodes.iter().find_map(|node| node.workspace(name))
    }

    fn children(&self) -> impl Iterator<Item = &Node> {
        self.nodes.iter().chain(&self.floating_nodes)
    }

    /// Every window under it.
    fn windows(&self) -> Vec<Placed> {
        let mut windows = Vec::new();
        self.gather(None, &mut windows);
        windows
    }

    fn gather(&self, workspace: Option<&str>, windows: &mut Vec<Placed>) {
        let workspace = match self.kind.as_str() {
            "workspace" => self.name.as_deref(),
            _ => workspace,
        };
        if let Some(pid) = self.pid {
            windows.push(Placed {
                address: self.id.to_string(),
                class: self.class().unwrap_or_default().into(),
                hidden: workspace.filter(|w| is_workspace(w)).map(str::to_string),
                pid,
                zoom: Zoom::Out,
            });
        }
        for child in self.children() {
            child.gather(workspace, windows);
        }
    }

    /// The focused window under it.
    fn focused(&self) -> Option<Placed> {
        let focused = self.focused_id()?.to_string();
        self.windows().into_iter().find(|w| w.address == focused)
    }

    fn focused_id(&self) -> Option<i64> {
        if self.focused && self.pid.is_some() {
            return Some(self.id);
        }
        self.children().find_map(Node::focused_id)
    }
}

fn shown(workspaces: Vec<Workspace>) -> BTreeSet<String> {
    let visible = workspaces.into_iter().filter(|w| w.visible);
    visible
        .map(|w| w.name)
        .filter(|w| is_workspace(w))
        .collect()
}

pub struct Events<R = UnixStream>(Reader<R>);

#[async_trait]
impl<R: AsyncRead + Send + Unpin> wm::Events for Events<R> {
    async fn next(&mut self) -> Result<Option<Event>> {
        let Some(message) = self.0.next().await? else {
            return Ok(None);
        };
        Ok(Some(event(message.kind, &message.payload)))
    }
}

/// The mark of a tick, if it is the daemon's own.
fn tick(payload: &str) -> Option<u64> {
    #[derive(Deserialize)]
    struct Tick {
        payload: String,
    }

    let tick: Tick = serde_json::from_str(payload).ok()?;
    tick.payload.strip_prefix(MARK)?.parse().ok()
}

/// What an event means to the daemon. One it can't read is one it doesn't act on.
fn event(kind: u32, payload: &str) -> Event {
    #[derive(Deserialize)]
    struct Told {
        change: String,
        /// The window, in a window event.
        container: Option<Node>,
        /// The workspace now focused, in a workspace event.
        current: Option<Value>,
    }

    if kind == wire::TICK_EVENT {
        return tick(payload).map_or(Event::Other, Event::Marked);
    }
    let Ok(told) = serde_json::from_str::<Told>(payload) else {
        return Event::Other;
    };
    match (kind, told.change.as_str(), told.container) {
        (wire::WORKSPACE_EVENT, "focus", _) => {
            let name = told.current.as_ref().and_then(|w| w["name"].as_str());
            Event::TabShown(name.filter(|n| is_workspace(n)).map(str::to_string))
        }
        (wire::WINDOW_EVENT, change, Some(window)) => {
            let address = window.id.to_string();
            let class = window.class().unwrap_or_default().to_string();
            match change {
                "new" => Event::WindowOpened { address, class },
                "close" => Event::WindowClosed { address },
                // One that floats no more is tiled somewhere anew.
                "move" | "floating" => Event::WindowMoved { address },
                "focus" => Event::WindowFocused { class },
                _ => Event::Other,
            }
        }
        (wire::BINDING_EVENT, ..) => Event::BindingRan,
        _ => Event::Other,
    }
}

/// Sway's `exec` of a shell command. Sway would replace its own `$variables` in it, and end it at
/// a `;` or `,` where it reads quotes unlike the shell, so the shell decodes what isn't plain.
fn exec(command: &str) -> String {
    let mut encoded = String::new();
    for byte in command.bytes() {
        match byte {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b' ' | b'/' | b'-' | b'.' | b':' => {
                encoded.push(byte.into())
            }
            _ => encoded.push_str(&format!("\\{byte:03o}")),
        }
    }
    format!("exec eval \"$(printf '{encoded}')\"")
}

/// The rule that makes windows of a class float, or not.
fn floating(class: &str, action: &str) -> String {
    format!("for_window {} floating {action}", of_class(class))
}

fn gone(tab: &str) -> String {
    format!("{tab} is gone")
}

/// Sway's criteria for windows of a class.
fn of_class(class: &str) -> String {
    format!(r#"[app_id="^{}$"]"#, class.replace('.', r"\."))
}

/// Switch to a workspace, also if it is the current one: sway can be set to go back then.
fn switch(workspace: &str) -> String {
    format!("workspace --no-auto-back-and-forth {}", quoted(workspace))
}

/// One word of a sway command. Sway has no escapes: a name with both kinds of quotes can't be
/// given.
fn quoted(word: &str) -> String {
    let quote = if word.contains('"') { '\'' } else { '"' };
    format!("{quote}{}{quote}", word.replace('$', "$$"))
}

#[cfg(test)]
mod tests;
