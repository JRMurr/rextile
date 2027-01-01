//! A stand-in for a window manager. It holds windows and tabs as a real one would, and tells what
//! changes in them.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex, MutexGuard};

use anyhow::{Result, ensure};
use async_trait::async_trait;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

use crate::model::{Area, Tree, block_class};
use crate::wm::{Binds, Event, Events, Manner, Placed, Rearranged, Wm, Zoom};

/// Where a floating window ends up once it goes to another workspace.
const ASTRAY: [f64; 4] = [0.9, 0.9, 1.0, 1.0];
/// The process of a window that has none.
const NOBODY: i32 = 0;

/// When windows open and close.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Speed {
    /// At once.
    #[default]
    Prompt,
    /// Once the test says so, as on a busy machine.
    Held,
}

/// The window manager to act like, where they differ.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Like {
    /// A tab on screen stays once its last window closes. Of windows opened in a hidden tab, the first
    /// gets the focus.
    #[default]
    Sway,
    /// A tab is hidden once its last window closes. Where no window had the focus yet, the mouse
    /// decides: see [`FakeWm::pick`].
    Hyprland,
}

/// A window asked for that hasn't opened yet.
struct Coming {
    class: String,
    tab: String,
}

/// What the user does while the daemon is at something.
type Interruption = Box<dyn FnOnce(&FakeWm) + Send>;

/// Clones share one state: a test keeps one and gives the daemon another.
#[derive(Clone, Default)]
pub struct FakeWm(Arc<Mutex<State>>);

#[derive(Default)]
struct State {
    windows: Vec<Placed>,
    speed: Speed,
    like: Like,
    /// Oldest first.
    coming: Vec<Coming>,
    /// The addresses of windows asked to close that haven't yet, oldest first.
    going: Vec<String>,
    /// Windows opened so far, which numbers the next.
    opened: usize,
    /// The class of each window opened, oldest first.
    spawned: Vec<String>,
    /// The commands of the floating windows opened, oldest first.
    popups: Vec<String>,
    /// Where each floating window is, by address.
    floating: BTreeMap<String, Area>,
    /// The addresses of floating windows, from back to front.
    stack: Vec<String>,
    /// How often windows were floated or moved so.
    floated: usize,
    shown: Option<String>,
    /// Every tab that was on screen so far.
    seen: BTreeSet<String>,
    /// The class of the focused window.
    focused: Option<String>,
    /// The addresses of windows, the one focused last at the end.
    used: Vec<String>,
    /// The addresses of windows that never had the focus, or that Hyprland forgot had it.
    fresh: BTreeSet<String>,
    /// The fresh window that got the focus last, unless one that had it before did since.
    guessed: Option<String>,
    /// Each tab laid out and the tree given, oldest first.
    arranged: Vec<(String, Tree)>,
    /// How many tabs were left.
    forgotten: usize,
    rearranged: Vec<Rearranged>,
    binds: Binds,
    listeners: Vec<UnboundedSender<Event>>,
    /// The command that ends the process of all windows.
    fatal: Option<String>,
    /// What happens once this many more calls were made.
    interruption: Option<(usize, Interruption)>,
}

impl State {
    fn tell(&mut self, event: Event) {
        super::log(|| format!("event {event:?}"));
        self.listeners.retain(|l| l.send(event.clone()).is_ok());
    }

    /// Put the focus on the window that had it last in the tab on screen, or without one, of
    /// those in no tab.
    fn refocus(&mut self) {
        let there = |address: &&String| {
            let window = self.windows.iter().find(|w| w.address == **address);
            window.is_some_and(|w| w.hidden == self.shown)
        };
        let last = self.used.iter().rev().find(there).cloned();
        let guessed = last.clone().filter(|address| self.fresh.contains(address));
        self.focus(last.as_deref());
        self.guessed = guessed;
    }

    fn focus(&mut self, address: Option<&str>) {
        let window = self
            .windows
            .iter()
            .find(|w| Some(w.address.as_str()) == address);
        let class = window.map(|w| w.class.clone());
        self.guessed = None;
        if let Some(address) = address {
            self.fresh.remove(address);
            self.used.retain(|a| a != address);
            self.used.push(address.into());
        }
        if self.focused == class {
            return;
        }
        self.focused = class.clone();
        if let Some(class) = class {
            self.tell(Event::WindowFocused { class });
        }
    }

    /// Tell of the focus passing over the other windows of a tab and back, as sway does when it
    /// nests them anew.
    fn pass_over(&mut self, tab: &str) {
        let there = |w: &&Placed| w.hidden.as_deref() == Some(tab);
        let classes = self.windows.iter().filter(there).map(|w| w.class.clone());
        let (on, others): (Vec<_>, Vec<_>) =
            classes.partition(|class| Some(class) == self.focused.as_ref());
        if on.is_empty() {
            return;
        }
        for class in others.into_iter().chain(on) {
            self.tell(Event::WindowFocused { class });
        }
    }

    fn open(&mut self, Coming { class, tab }: Coming) {
        self.opened += 1;
        let address = self.opened.to_string();
        // It takes the focus.
        self.end_zoom(&tab);
        self.windows.push(Placed {
            address: address.clone(),
            class: class.clone(),
            hidden: Some(tab.clone()),
            pid: NOBODY,
            zoom: Zoom::Out,
        });
        self.tell(Event::WindowOpened {
            address: address.clone(),
            class,
        });
        if self.shown.as_ref() == Some(&tab) {
            self.focus(Some(&address));
            return;
        }
        self.unused(address);
    }

    /// The window is the last to get the focus in its tab, as if it never had it.
    fn unused(&mut self, address: String) {
        self.used.retain(|a| *a != address);
        self.used.insert(0, address.clone());
        self.fresh.insert(address);
    }

    /// Hyprland forgets that a window had the focus once it moves without it.
    fn forget_focus(&mut self, address: &str) {
        let focused = |w: &Placed| Some(&w.class) == self.focused.as_ref();
        let moved = self.windows.iter().find(|w| w.address == address);
        if self.like == Like::Hyprland && !moved.is_some_and(focused) {
            self.unused(address.into());
        }
    }

    fn remove(&mut self, address: &str) -> Result<()> {
        let window = self.window(address)?;
        let (class, tab) = (window.class.clone(), window.hidden.clone());
        self.windows.retain(|w| w.address != address);
        self.used.retain(|a| a != address);
        self.stack.retain(|a| a != address);
        self.tell(Event::WindowClosed {
            address: address.into(),
        });
        let empty = self.windows.iter().all(|w| w.hidden != tab);
        if self.like == Like::Hyprland && empty && tab.is_some() && self.shown == tab {
            self.hide();
        }
        if self.focused.as_ref() == Some(&class) {
            self.refocus();
        }
        Ok(())
    }

    fn show(&mut self, tab: &str) {
        // As Hyprland does: the window used last gets the focus, and it tells of that first.
        if self.shown.as_deref() != Some(tab) {
            self.end_zoom(tab);
            self.shown = Some(tab.into());
            self.seen.insert(tab.into());
            self.refocus();
        }
        self.tell(Event::TabShown(Some(tab.into())));
    }

    /// Take the tab on screen off it.
    fn hide(&mut self) {
        self.shown = None;
        self.refocus();
        self.tell(Event::TabShown(None));
    }

    /// What Hyprland does when another window of the tab gets the focus.
    fn end_zoom(&mut self, tab: &str) {
        let mut windows = self.windows.iter_mut();
        let filling = windows.find(|w| w.zoom == Zoom::In && w.hidden.as_deref() == Some(tab));
        if let Some(window) = filling {
            window.zoom = Zoom::Out;
            self.tell(Event::Zoomed);
        }
    }

    /// One window at most fills a tab.
    fn zoom(&mut self, address: &str, zoom: Zoom) -> Result<()> {
        let tab = self.window(address)?.hidden.clone();
        for window in self.windows.iter_mut().filter(|w| w.hidden == tab) {
            window.zoom = Zoom::Out;
        }
        self.window(address)?.zoom = zoom;
        self.tell(Event::Zoomed);
        Ok(())
    }

    fn window(&mut self, address: &str) -> Result<&mut Placed> {
        let window = self.windows.iter_mut().find(|w| w.address == address);
        window.ok_or_else(|| anyhow::anyhow!("no window {address}"))
    }
}

impl FakeWm {
    fn state(&self) -> MutexGuard<'_, State> {
        self.0.lock().expect("no panic holds it")
    }

    /// The state, for a call of this method of [`Wm`].
    fn called(&self, method: &str) -> MutexGuard<'_, State> {
        super::log(|| format!("window manager call: {method}"));
        let mut state = self.state();
        let due = state.interruption.take_if(|(calls, _)| *calls == 0);
        if let Some((calls, _)) = &mut state.interruption {
            *calls -= 1;
        }
        let Some((_, interrupt)) = due else {
            return state;
        };
        drop(state);
        interrupt(self);
        self.state()
    }

    /// Have something happen between two calls of the daemon, after `calls` more.
    pub fn interrupt(&self, calls: usize, with: impl FnOnce(&FakeWm) + Send + 'static) {
        self.state().interruption = Some((calls, Box::new(with)));
    }

    /// Nothing happens that is yet to by [`Self::interrupt`]. Whether something was.
    pub fn let_be(&self) -> bool {
        self.state().interruption.take().is_some()
    }

    /// The user shows a tab.
    pub fn show_by_hand(&self, tab: &str) {
        self.state().show(tab);
    }

    /// From now on, windows open and close at `speed`.
    pub fn set_speed(&self, speed: Speed) {
        self.state().speed = speed;
    }

    /// From now on, act like `like`.
    pub fn set_like(&self, like: Like) {
        self.state().like = like;
    }

    /// Whether the focus went to a window that never had it, where Hyprland goes by the mouse.
    pub fn guessed(&self) -> bool {
        let state = self.state();
        state.like == Like::Hyprland && state.guessed.is_some()
    }

    /// The mouse was over the window of `class`, not over the one [guessed](Self::guessed).
    pub fn pick(&self, class: &str) {
        let mut state = self.state();
        if state.focused.as_deref() == Some(class) {
            return;
        }
        if let Some(guessed) = state.guessed.take() {
            state.unused(guessed);
        }
        let mut windows = state.windows.iter();
        let picked = windows.find(|w| w.class == class).expect("it is open");
        let address = picked.address.clone();
        state.focus(Some(&address));
    }

    /// How many windows were asked for that haven't opened.
    pub fn coming(&self) -> usize {
        self.state().coming.len()
    }

    /// How many windows were asked to close and haven't.
    pub fn going(&self) -> usize {
        self.state().going.len()
    }

    /// The `n`th window that is coming opens.
    pub fn arrive(&self, n: usize) {
        let mut state = self.state();
        let coming = state.coming.remove(n);
        state.open(coming);
    }

    /// The `n`th window that is coming never opens, as when its terminal crashes.
    pub fn lose(&self, n: usize) {
        self.state().coming.remove(n);
    }

    /// The `n`th window that is going closes.
    pub fn depart(&self, n: usize) {
        let mut state = self.state();
        let address = state.going.remove(n);
        state.remove(&address).expect("it is open");
    }

    /// The class of each window that is open.
    pub fn open(&self) -> Vec<String> {
        let state = self.state();
        state.windows.iter().map(|w| w.class.clone()).collect()
    }

    /// Whether a tab was ever on screen.
    pub fn has_shown(&self, tab: &str) -> bool {
        self.state().seen.contains(tab)
    }

    /// Forget which tabs were on screen, as a new daemon has.
    pub fn unsee(&self) {
        let mut state = self.state();
        state.seen = state.shown.iter().cloned().collect();
    }

    /// The user moves the window of `block` out of every tab.
    pub fn take_out(&self, block: &str) {
        let mut state = self.state();
        let class = block_class(block);
        let mut windows = state.windows.iter_mut();
        let window = windows.find(|w| w.class == class).expect("it is open");
        window.hidden = None;
        let address = window.address.clone();
        state.tell(Event::WindowMoved { address });
    }

    /// The tab on screen.
    pub fn shown(&self) -> Option<String> {
        self.state().shown.clone()
    }

    /// Send an event to who listens.
    pub fn tell(&self, event: Event) {
        self.state().tell(event);
    }

    /// Turn the binds on or off, as the user or another daemon does.
    pub fn turn_binds(&self, binds: Binds) {
        let mut state = self.state();
        state.binds = binds;
        state.tell(Event::Other);
    }

    pub fn has_binds(&self) -> bool {
        self.state().binds == Binds::On
    }

    /// The user lays a tab out anew, and only a binding's event hints at it.
    pub fn rearrange(&self, rearranged: Rearranged) {
        let mut state = self.state();
        // Told once, as from the first to the last.
        let mut told = state.rearranged.iter_mut();
        match told.find(|earlier| earlier.tab == rearranged.tab) {
            Some(earlier) => earlier.now = rearranged.now,
            None => state.rearranged.push(rearranged),
        }
        state.rearranged.retain(|told| told.was != told.now);
        state.tell(Event::BindingRan);
    }

    /// The tree a tab was laid out by last.
    pub fn laid_out(&self, tab: &str) -> Option<Tree> {
        let state = self.state();
        let mut arranged = state.arranged.iter().rev();
        let (_, tree) = arranged.find(|(name, _)| name == tab)?;
        Some(tree.clone())
    }

    /// The trees tabs were laid out by, oldest first.
    pub fn arranged(&self) -> Vec<Tree> {
        let state = self.state();
        state
            .arranged
            .iter()
            .map(|(_, tree)| tree.clone())
            .collect()
    }

    /// The commands floating windows were opened with, oldest first.
    pub fn popups(&self) -> Vec<String> {
        self.state().popups.clone()
    }

    /// The classes and places of the floating windows, from back to front.
    pub fn floats(&self) -> Vec<(String, Area)> {
        let state = self.state();
        let placed = state.stack.iter().filter_map(|address| {
            let window = state.windows.iter().find(|w| w.address == *address)?;
            Some((window.class.clone(), *state.floating.get(address)?))
        });
        placed.collect()
    }

    /// The class of the window in front of the other floating ones.
    pub fn front(&self) -> Option<String> {
        let state = self.state();
        let address = state.stack.last()?;
        let window = state.windows.iter().find(|w| w.address == *address)?;
        Some(window.class.clone())
    }

    /// How many tabs were left so far.
    pub fn forgotten(&self) -> usize {
        self.state().forgotten
    }

    /// How often windows were given a place to float in.
    pub fn floated(&self) -> usize {
        self.state().floated
    }

    /// The user drags the floating window of `block` to `area`, in front of the others.
    pub fn drag(&self, block: &str, area: Area) {
        let mut state = self.state();
        let class = block_class(block);
        let mut windows = state.windows.iter();
        let window = windows.find(|w| w.class == class).expect("it is open");
        let address = window.address.clone();
        state.floating.insert(address.clone(), area);
        state.stack.retain(|a| *a != address);
        state.stack.push(address);
        state.tell(Event::FloatDropped {
            block: block.into(),
        });
    }

    /// The user has the window of `block` fill its tab, or puts it back.
    pub fn zoom_by_hand(&self, block: &str, zoom: Zoom) {
        let mut state = self.state();
        let class = block_class(block);
        let mut windows = state.windows.iter();
        let window = windows.find(|w| w.class == class).expect("it is open");
        let address = window.address.clone();
        state.zoom(&address, zoom).expect("it is open");
    }

    /// As [`Self::zoom_by_hand`], but the daemon isn't told: it took the event for something
    /// else, or was yet to know the tab.
    pub fn zoom_untold(&self, block: &str, zoom: Zoom) {
        let mut state = self.state();
        let class = block_class(block);
        let mut windows = state.windows.iter_mut();
        let window = windows.find(|w| w.class == class).expect("it is open");
        window.zoom = zoom;
    }

    /// The class of the window that fills a tab.
    pub fn filling(&self, tab: &str) -> Option<String> {
        let state = self.state();
        let mut within = state
            .windows
            .iter()
            .filter(|w| w.hidden.as_deref() == Some(tab));
        let filling = within.find(|w| w.zoom == Zoom::In)?;
        Some(filling.class.clone())
    }

    /// The user holds the window of `block` over `tab`, which is on screen then, or over a plain
    /// workspace. It has the focus.
    pub fn hold(&self, block: &str, tab: Option<&str>) {
        let mut state = self.state();
        state.tell(Event::PaneHeld {
            block: block.into(),
        });
        let class = block_class(block);
        let mut windows = state.windows.iter_mut();
        let window = windows.find(|w| w.class == class).expect("it is open");
        window.hidden = tab.map(str::to_string);
        let address = window.address.clone();
        if tab.is_some() && state.shown.as_deref() != tab {
            state.shown = tab.map(str::to_string);
            state.seen.extend(tab.map(str::to_string));
            state.tell(Event::TabShown(tab.map(str::to_string)));
        }
        state.focus(Some(&address));
        state.tell(Event::WindowMoved { address });
    }

    /// The workspace that holds the window of `block`.
    pub fn home(&self, block: &str) -> Option<String> {
        let class = block_class(block);
        let state = self.state();
        let window = state.windows.iter().find(|w| w.class == class)?;
        window.hidden.clone()
    }

    /// The user focuses a window, or none. One of another program opens for it, in no tab.
    pub fn focus(&self, class: Option<&str>) {
        let mut state = self.state();
        if let Some(class) = class.filter(|class| state.windows.iter().all(|w| w.class != *class)) {
            state.opened += 1;
            let address = state.opened.to_string();
            state.windows.push(Placed {
                address,
                class: class.into(),
                hidden: None,
                pid: NOBODY,
                zoom: Zoom::Out,
            });
        }
        let mut windows = state.windows.iter();
        let window = windows.find(|w| Some(w.class.as_str()) == class);
        let Some(window) = window.cloned() else {
            state.focused = None;
            return;
        };
        if let Some(tab) = window.hidden.filter(|_| window.zoom == Zoom::Out) {
            state.end_zoom(&tab);
        }
        state.focus(Some(&window.address));
    }

    pub fn focused_class(&self) -> Option<String> {
        self.state().focused.clone()
    }

    /// How many windows of `class` were opened so far.
    pub fn spawns(&self, class: &str) -> usize {
        self.state().spawned.iter().filter(|c| *c == class).count()
    }

    /// The user closes the windows of `class`.
    pub async fn quit(&self, class: &str) {
        let windows = self.windows().await.expect("the fake lists its windows");
        for window in windows.iter().filter(|w| w.class == class) {
            self.close(&window.address).await.expect("it is open");
        }
    }

    /// All windows are of one process, which `command` ends.
    pub fn end_by(&self, command: &str) {
        self.state().fatal = Some(command.into());
    }

    /// The classes of the windows in a tab.
    pub fn classes(&self, tab: &str) -> BTreeSet<String> {
        let state = self.state();
        let within = state
            .windows
            .iter()
            .filter(|w| w.hidden.as_deref() == Some(tab));
        within.map(|w| w.class.clone()).collect()
    }
}

#[async_trait]
impl Wm for FakeWm {
    async fn arrange(&self, tab: &str, tree: &Tree) -> Result<()> {
        let mut state = self.called("arrange");
        state.arranged.push((tab.into(), tree.clone()));
        state.pass_over(tab);
        Ok(())
    }

    async fn rearranged(&self) -> Result<Vec<Rearranged>> {
        Ok(std::mem::take(&mut self.called("rearranged").rearranged))
    }

    async fn forget(&self, _tab: &str) -> Result<()> {
        self.called("forget").forgotten += 1;
        Ok(())
    }

    async fn exec(&self, command: &str) -> Result<()> {
        let mut state = self.called("exec");
        if state.fatal.as_deref() != Some(command) {
            return Ok(());
        }
        let windows: Vec<_> = state.windows.iter().map(|w| w.address.clone()).collect();
        windows.iter().try_for_each(|window| state.remove(window))
    }

    async fn spawn(&self, _command: &str, class: &str, tab: &str, _manner: Manner) -> Result<()> {
        let mut state = self.called("spawn");
        state.spawned.push(class.into());
        let coming = Coming {
            class: class.into(),
            tab: tab.into(),
        };
        match state.speed {
            Speed::Prompt => state.open(coming),
            Speed::Held => state.coming.push(coming),
        }
        Ok(())
    }

    async fn float(&self, address: &str, _tab: &str, area: Area) -> Result<()> {
        let mut state = self.called("float");
        state.window(address)?;
        state.floated += 1;
        state.floating.insert(address.into(), area);
        // In front, as sway puts one that it floats.
        state.stack.retain(|a| a != address);
        state.stack.push(address.into());
        Ok(())
    }

    async fn moved(&self, address: &str, area: Area) -> Result<Option<Area>> {
        let is = self.called("moved").floating.get(address).copied();
        Ok(is.filter(|is| *is != area))
    }

    async fn tile(&self, address: &str) -> Result<()> {
        let mut state = self.called("tile");
        ensure!(
            state.floating.remove(address).is_some(),
            "{address} is tiled"
        );
        state.stack.retain(|a| a != address);
        Ok(())
    }

    async fn stack(&self, _tab: &str, addresses: &[String]) -> Result<()> {
        let mut state = self.called("stack");
        state.stack.retain(|a| !addresses.contains(a));
        state.stack.extend_from_slice(addresses);
        Ok(())
    }

    fn zooms(&self) -> bool {
        true
    }

    async fn zoom(&self, address: &str, zoom: Zoom) -> Result<()> {
        self.called("zoom").zoom(address, zoom)
    }

    async fn give_focus(&self, address: &str) -> Result<()> {
        let mut state = self.called("give_focus");
        let tab = state.window(address)?.hidden.clone();
        if let Some(tab) = tab.filter(|tab| state.shown.as_ref() != Some(tab)) {
            state.show(&tab);
        }
        state.focus(Some(address));
        Ok(())
    }

    async fn focus_on_screen(&self, tab: &str, address: &str) -> Result<()> {
        let mut state = self.called("focus_on_screen");
        let at = state.window(address)?.hidden.clone();
        if at.as_deref() == Some(tab) && state.shown == at {
            state.focus(Some(address));
        }
        Ok(())
    }

    async fn focus_within(&self, tab: &str, address: &str) -> Result<()> {
        let mut state = self.called("focus_within");
        let mut windows = state.windows.iter();
        let on = windows.find(|w| Some(&w.class) == state.focused.as_ref());
        if on.is_some_and(|w| w.hidden.as_deref() == Some(tab)) {
            state.window(address)?;
            state.focus(Some(address));
        }
        Ok(())
    }

    async fn popup(&self, command: &str, class: &str) -> Result<()> {
        let mut state = self.called("popup");
        state.popups.push(command.into());
        state.opened += 1;
        let address = state.opened.to_string();
        let hidden = state.shown.clone();
        state.stack.push(address.clone());
        state.windows.push(Placed {
            address: address.clone(),
            class: class.into(),
            hidden,
            pid: NOBODY,
            zoom: Zoom::Out,
        });
        state.tell(Event::WindowOpened {
            address,
            class: class.into(),
        });
        Ok(())
    }

    async fn show(&self, tab: &str) -> Result<()> {
        self.called("show").show(tab);
        Ok(())
    }

    async fn hide(&self, tab: &str) -> Result<()> {
        let mut state = self.called("hide");
        if state.shown.as_deref() == Some(tab) {
            state.hide();
        }
        Ok(())
    }

    async fn move_to(&self, address: &str, tab: &str) -> Result<()> {
        let mut state = self.called("move_to");
        let window = state.window(address)?;
        let class = window.class.clone();
        if window.hidden.replace(tab.into()).as_deref() != Some(tab) {
            state.forget_focus(address);
        }
        if state.focused == Some(class) && state.shown.as_deref() != Some(tab) {
            state.refocus();
        }
        // Another workspace can be on another monitor, which moves a floating one.
        if let Some(area) = state.floating.get_mut(address) {
            *area = ASTRAY.into();
        }
        state.tell(Event::WindowMoved {
            address: address.into(),
        });
        Ok(())
    }

    async fn release(&self, address: &str) -> Result<()> {
        let mut state = self.called("release");
        let window = state.window(address)?;
        if window.hidden.take().is_none() {
            return Ok(());
        }
        let class = window.class.clone();
        state.forget_focus(address);
        if state.focused == Some(class) && state.shown.is_some() {
            state.refocus();
        }
        state.tell(Event::WindowMoved {
            address: address.into(),
        });
        Ok(())
    }

    async fn close(&self, address: &str) -> Result<()> {
        let mut state = self.called("close");
        if state.speed == Speed::Prompt {
            return state.remove(address);
        }
        state.window(address)?;
        if !state.going.iter().any(|a| a == address) {
            state.going.push(address.into());
        }
        Ok(())
    }

    async fn windows(&self) -> Result<Vec<Placed>> {
        Ok(self.called("windows").windows.clone())
    }

    async fn focused(&self) -> Result<Option<Placed>> {
        let state = self.called("focused");
        let mut windows = state.windows.iter();
        Ok(windows
            .find(|w| Some(&w.class) == state.focused.as_ref())
            .cloned())
    }

    async fn shown_tabs(&self) -> Result<BTreeSet<String>> {
        Ok(self.called("shown_tabs").shown.iter().cloned().collect())
    }

    async fn binds(&self) -> Result<Binds> {
        Ok(self.called("binds").binds)
    }

    async fn set_binds(&self, binds: Binds) -> Result<()> {
        self.turn_binds(binds);
        Ok(())
    }

    async fn events(&self) -> Result<Box<dyn Events>> {
        let (listener, events) = unbounded_channel();
        self.state().listeners.push(listener);
        Ok(Box::new(Told(events)))
    }

    async fn mark(&self, mark: u64) -> Result<()> {
        self.state().tell(Event::Marked(mark));
        Ok(())
    }
}

struct Told(UnboundedReceiver<Event>);

#[async_trait]
impl Events for Told {
    async fn next(&mut self) -> Result<Option<Event>> {
        Ok(self.0.recv().await)
    }
}
