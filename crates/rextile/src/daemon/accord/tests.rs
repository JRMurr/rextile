//! The rules against a small Rex and window manager, whose news come whenever a test has them come.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use hegel::generators as gs;
use tokio::time::Instant;

use super::*;
use crate::daemon::Spawn;
use crate::daemon::sessions::Sessions;
use crate::model::{
    Direction, LOCAL, Session, Split, Tree, Window, block_class, class_block, workspace,
};
use crate::wm::{Placed, Zoom};

const SESSION: &str = "session:a";
const TABS: [&str; 2] = ["window:1", "window:2"];
const NOBODY: i32 = 0;
/// More deliveries than any case needs to come to rest.
const ENDLESS: usize = 2000;

fn place(tab: usize) -> String {
    workspace(SESSION, TABS[tab])
}

fn leaf(block: &str) -> Tree {
    Tree::Leaf(block.into())
}

fn split(before: Tree, after: Tree) -> Tree {
    Tree::Split(Box::new(Split {
        direction: Direction::Horizontal,
        ratio: 0.5,
        before,
        after,
    }))
}

/// The tree without `block`; `None` if nothing is left.
fn without(tree: Tree, block: &str) -> Option<Tree> {
    match tree {
        Tree::Leaf(own) => (own != block).then_some(Tree::Leaf(own)),
        Tree::Split(sides) => {
            let (before, after) = (without(sides.before, block), without(sides.after, block));
            match (before, after) {
                (Some(before), Some(after)) => Some(split(before, after)),
                (before, after) => before.or(after),
            }
        }
    }
}

fn turned(tree: &Tree) -> Tree {
    match tree {
        Tree::Leaf(_) => tree.clone(),
        Tree::Split(sides) => split(sides.after.clone(), sides.before.clone()),
    }
}

fn tab(id: &str, blocks: [&str; 2]) -> Window {
    Window {
        id: id.into(),
        label: String::new(),
        blocks: blocks.map(String::from).into(),
        tree: Some(split(leaf(blocks[0]), leaf(blocks[1]))),
        floats: vec![],
        minimized: vec![],
        zoomed: None,
        focused: Some(blocks[0].into()),
    }
}

/// What a client has Rex do.
#[derive(Clone, Debug)]
enum Deed {
    Focus(String),
    Zoom(String, Zoom),
    /// Swap the two halves of this tab.
    Turn(usize),
    /// Make a pane in this tab.
    Split(usize),
    /// Move this block to this tab.
    Move(String, usize),
}

/// Rex's own state.
struct Rex {
    session: Session,
    panes: usize,
}

impl Rex {
    fn new() -> Self {
        let session = Session {
            id: SESSION.into(),
            host: LOCAL.into(),
            label: String::new(),
            revision: 1,
            active_window: Some(TABS[0].into()),
            windows: vec![
                tab(TABS[0], ["block:1", "block:2"]),
                tab(TABS[1], ["block:3", "block:4"]),
            ],
            relayed: Default::default(),
            programs: Default::default(),
        };
        Self { session, panes: 4 }
    }

    fn focus(&mut self, block: &str) -> &mut Window {
        let mut tabs = self.session.windows.iter_mut();
        let holds = |tab: &&mut Window| tab.blocks.iter().any(|b| b == block);
        let tab = tabs.find(holds).expect("no pane closes");
        self.session.active_window = Some(tab.id.clone());
        tab.focused = Some(block.into());
        // It ends the zoom of another.
        tab.zoomed.take_if(|zoomed| zoomed != block);
        tab
    }

    /// Whether it takes this. It refuses the focus only on a pane that is gone, and none goes.
    fn takes(&self, deed: &Deed) -> bool {
        let Deed::Move(block, to) = deed else {
            return true;
        };
        let (to, mut tabs) = (TABS[*to], self.session.windows.iter());
        // No tab closes here.
        tabs.any(|tab| tab.id != to && tab.blocks.contains(block) && tab.blocks.len() > 1)
    }

    fn make(&mut self, deed: &Deed) {
        self.session.revision += 1;
        match deed {
            Deed::Focus(block) => drop(self.focus(block)),
            Deed::Zoom(block, zoom) => {
                self.focus(block).zoomed = (*zoom == Zoom::In).then(|| block.clone());
            }
            Deed::Turn(tab) => {
                let tree = &mut self.session.windows[*tab].tree;
                *tree = tree.as_ref().map(turned);
            }
            Deed::Split(tab) => {
                self.panes += 1;
                let made = format!("block:{}", self.panes);
                let tab = &mut self.session.windows[*tab];
                tab.blocks.push(made.clone());
                tab.tree = tab.tree.take().map(|tree| split(tree, leaf(&made)));
                self.focus(&made);
            }
            Deed::Move(block, to) => {
                let mut tabs = self.session.windows.iter_mut();
                let from = tabs.find(|tab| tab.blocks.contains(block));
                let from = from.expect("no pane closes");
                from.blocks.retain(|own| own != block);
                from.tree = from.tree.take().and_then(|tree| without(tree, block));
                from.zoomed.take_if(|zoomed| zoomed == block);
                let had = from.focused.take_if(|focused| focused == block).is_some();
                from.focused.get_or_insert_with(|| from.blocks[0].clone());

                let to = &mut self.session.windows[*to];
                to.blocks.push(block.clone());
                to.tree = to.tree.take().map(|tree| split(tree, leaf(block)));
                if had {
                    self.focus(block);
                }
            }
        }
    }
}

/// What the window manager tells.
#[derive(Debug)]
enum Told {
    Focused(String),
    Zoomed,
    Turned(usize),
    Opens(String),
    /// Over this tab.
    Dropped(String, usize),
}

/// A change on its way to Rex, or its answer on the way back.
#[derive(Clone, Debug)]
struct Sent {
    change: Change,
    deed: Deed,
}

/// What is on its way, of which the oldest comes first.
#[derive(Clone, Copy, Debug)]
enum Coming {
    Event,
    Request,
    Answer,
    News,
}

const COMING: [Coming; 4] = [Coming::Event, Coming::Request, Coming::Answer, Coming::News];

#[derive(Clone, Debug)]
enum Step {
    Comes(Coming),
    /// The user shows this tab.
    Show(usize),
    Focus(String),
    /// The focused pane, or restore it.
    Zoom,
    Turn(usize),
    Split(usize),
    /// The user drags this block's window to this tab.
    Drop(String, usize),
    Refuse,
    Reconnect,
    /// Another client does this.
    Elsewhere(Deed),
}

/// What the user did last, if nothing may undo it.
#[derive(Clone, Debug, PartialEq)]
enum Last {
    Focused(String),
    Zoomed(String, Zoom),
    /// The pane that Rex makes for this gets the focus.
    Split(Change),
    /// Rex made this pane for a split.
    Made(String),
}

struct World<'a> {
    /// Takes notes, shown of a case that fails.
    tc: Option<&'a hegel::TestCase>,
    rex: Rex,
    requests: VecDeque<Sent>,
    answers: VecDeque<(Sent, Result<u64, ()>)>,
    news: VecDeque<Session>,

    events: VecDeque<Told>,
    windows: Vec<Placed>,
    trees: BTreeMap<String, Tree>,
    /// The blocks that had the focus, the last one at the end.
    used: Vec<String>,
    shown: BTreeSet<String>,

    accord: Accord,
    sessions: Sessions,
    spawning: BTreeMap<String, Spawn>,
    opened: BTreeSet<String>,
    last: Option<Last>,
}

impl<'a> World<'a> {
    fn new(tc: Option<&'a hegel::TestCase>) -> Self {
        let rex = Rex::new();
        let mut sessions = Sessions::default();
        sessions.insert(SESSION.into(), rex.session.clone());
        Self {
            tc,
            rex,
            requests: VecDeque::new(),
            answers: VecDeque::new(),
            news: VecDeque::new(),
            events: VecDeque::new(),
            windows: Vec::new(),
            trees: BTreeMap::new(),
            used: Vec::new(),
            shown: BTreeSet::new(),
            accord: Accord::default(),
            sessions,
            spawning: BTreeMap::new(),
            opened: BTreeSet::new(),
            last: None,
        }
    }

    fn accord(&mut self) -> (&mut Accord, View<'_>) {
        let view = View {
            sessions: &self.sessions,
            windows: &self.windows,
            spawning: &self.spawning,
            shown: &self.shown,
            zooms: Zooms::Can,
        };
        (&mut self.accord, view)
    }

    fn note(&self, what: impl std::fmt::Debug) {
        let what = format!("    {what:?}");
        match self.tc {
            Some(tc) => tc.note(&what),
            None => println!("{what}"),
        }
    }

    // The window manager.

    fn focused(&self) -> Option<Placed> {
        let on_screen = |w: &&Placed| w.hidden.as_ref().is_some_and(|at| self.shown.contains(at));
        let used = |block: &String| self.windows.iter().find(|w| w.class == block_class(block));
        let mut last = self.used.iter().rev().filter_map(used);
        last.find(on_screen).cloned()
    }

    fn on(&self) -> Option<String> {
        class_block(&self.focused()?.class)
    }

    fn give(&mut self, block: &str) {
        self.used.retain(|used| used != block);
        self.used.push(block.into());
        self.events.push_back(Told::Focused(block.into()));
        let class = block_class(block);
        let at = self.windows.iter().find(|w| w.class == class);
        let at = at.expect("it is open").hidden.clone();
        self.end_zoom(at, &class);
    }

    /// Another window than the one of `class` gives up filling the tab.
    fn end_zoom(&mut self, at: Option<String>, class: &str) {
        let others = self.windows.iter_mut();
        for other in others.filter(|w| w.hidden == at && w.class != class) {
            if std::mem::replace(&mut other.zoom, Zoom::Out) == Zoom::In {
                self.events.push_back(Told::Zoomed);
            }
        }
    }

    /// Move a window, which ends its zoom as in Hyprland.
    fn move_to(&mut self, block: &str, at: String) {
        let class = block_class(block);
        let mut windows = self.windows.iter_mut();
        let window = windows.find(|w| w.class == class).expect("it is open");
        window.hidden = Some(at);
        if std::mem::replace(&mut window.zoom, Zoom::Out) == Zoom::In {
            self.events.push_back(Told::Zoomed);
        }
    }

    fn set_zoom(&mut self, block: &str, zoom: Zoom) {
        let class = block_class(block);
        let mut windows = self.windows.iter_mut();
        let window = windows.find(|w| w.class == class).expect("it is open");
        window.zoom = zoom;
        let at = window.hidden.clone();
        self.end_zoom(at, &class);
        self.events.push_back(Told::Zoomed);
    }

    fn open(&mut self, block: String) {
        self.overtakes();
        let (session, tab) = self.sessions.holding(&block).expect("no pane closes");
        let at = workspace(&session.id, &tab.id);
        self.windows.push(Placed {
            address: block.clone(),
            class: block_class(&block),
            hidden: Some(at.clone()),
            pid: NOBODY,
            zoom: Zoom::Out,
        });
        match self.shown.contains(&at) {
            true => {
                // It takes the focus, which ends a zoom.
                self.last.take_if(|last| matches!(last, Last::Zoomed(..)));
                self.give(&block);
            }
            // It is the last to get the focus there.
            false => self.used.insert(0, block),
        }
    }

    // What the daemon does around the rules.

    fn send(&mut self, ask: Ask, deed: Deed) -> Change {
        if matches!(ask, Ask::Split | Ask::Zoom { .. }) {
            let (accord, view) = self.accord();
            let focusing = accord.waiting_focus(view, SESSION);
            self.send_focus(focusing);
        }
        self.note(("sent", &ask));
        let change = self.accord.sent(SESSION, ask);
        self.requests.push_back(Sent { change, deed });
        change
    }

    fn send_focus(&mut self, focusing: Option<Focusing>) {
        if let Some(focusing) = focusing {
            let deed = Deed::Focus(focusing.block.clone());
            self.send(Ask::Focus(focusing), deed);
        }
    }

    fn tell_focus(&mut self) {
        let on = self.on();
        let (accord, view) = self.accord();
        let focusing = accord.tell_focused(view, on);
        self.send_focus(focusing);
    }

    fn give_focus(&mut self, block: &str) {
        self.note(("gives the focus to", block));
        self.give(block);
        self.accord.gave_focus(block);
    }

    fn see(&mut self, block: String) {
        let (accord, view) = self.accord();
        let focusing = accord.see(view, block);
        self.send_focus(focusing);
    }

    fn lay_out(&mut self) {
        let rex = self.sessions[SESSION].windows.iter().enumerate();
        let rex: Trees = rex.map(|(n, tab)| (place(n), tab.tree.clone())).collect();
        for lay in self.accord.lays(rex) {
            if let Lay::Out(tab, Some(tree)) = &lay {
                self.trees.insert(tab.clone(), tree.clone());
            }
            self.accord.laid(lay);
        }
    }

    fn follow_focus(&mut self) {
        let (accord, view) = self.accord();
        let moves = accord.rex_moved_focus(view);
        let Some(focused) = self.focused().filter(|_| !moves.is_empty()) else {
            return;
        };
        let (accord, view) = self.accord();
        match accord.follow(view, moves, &focused) {
            Follow::To(block) => {
                self.give_focus(&block);
                self.tell_focus();
            }
            Follow::Stay(focusing) => self.send_focus(focusing),
        }
    }

    /// Move the windows to the tabs of their blocks.
    fn send_home(&mut self) {
        let staying = self.accord.staying();
        for n in 0..self.windows.len() {
            let block = class_block(&self.windows[n].class).expect("they all are panes");
            let (session, tab) = self.sessions.holding(&block).expect("no pane closes");
            let home = workspace(&session.id, &tab.id);
            if self.windows[n].hidden.as_ref() == Some(&home) || staying.contains(&block) {
                continue;
            }
            self.note(("goes home", &block));
            // It takes what the user did to it along.
            self.last.take_if(|last| match last {
                Last::Focused(of) | Last::Zoomed(of, _) | Last::Made(of) => *of == block,
                Last::Split(_) => false,
            });
            let on = self.on();
            self.move_to(&block, home);
            if on.as_ref() != Some(&block) {
                // It doesn't take the focus there.
                self.used.retain(|used| *used != block);
                self.used.insert(0, block);
            }
            let now = self.on();
            if now != on {
                self.events.extend(now.clone().map(Told::Focused));
            }
            let (accord, view) = self.accord();
            accord.moved(view, now.as_ref());
        }
    }

    fn land(&mut self) {
        if !self.accord.is_landing() {
            return;
        }
        let focused = self.focused();
        if let Some(on) = self.on() {
            self.see(on);
        }
        let (accord, view) = self.accord();
        match accord.land(view, focused.as_ref()) {
            Land::On(block) => self.give_focus(&block),
            Land::Stay => {}
            Land::Wait => return,
        }
        self.tell_focus();
    }

    fn fill(&mut self) {
        let (accord, view) = self.accord();
        for (tab, block) in accord.fills(view) {
            let (_, view) = self.accord();
            let filling = view.filling(&tab);
            if filling != block {
                let zoom = match block {
                    Some(_) => Zoom::In,
                    None => Zoom::Out,
                };
                let of = block.clone().or(filling).expect("they differ");
                if zoom == Zoom::In && self.shown.contains(&tab) {
                    self.give(&of);
                }
                self.set_zoom(&of, zoom);
            }
            self.accord.filled(tab, block);
        }
    }

    fn sync(&mut self) {
        self.lay_out();
        self.follow_focus();
        self.send_home();

        let tabs = self.sessions.tabs();
        let tabs = tabs.map(|(s, tab)| (workspace(&s.id, &tab.id), tab.blocks.clone()));
        let opened: Vec<_> = tabs.filter(|(at, _)| self.opened.contains(at)).collect();
        for (at, blocks) in opened {
            for block in blocks {
                let (accord, view) = self.accord();
                if view.window_of(&block).is_some() || view.spawning.contains_key(&block) {
                    continue;
                }
                accord.opens(view, &at, &block);
                let spawn = Spawn {
                    at: Instant::now(),
                    command: String::new(),
                };
                self.spawning.insert(block.clone(), spawn);
                self.events.push_back(Told::Opens(block));
            }
        }

        self.land();
        self.fill();
        if self.accord.owes_focus() {
            self.tell_focus();
        }
    }

    /// The daemon hears of something else before what the user did last: either may win. Rex was
    /// sent a split by then.
    fn overtakes(&mut self) {
        if !self.events.is_empty() {
            self.last
                .take_if(|last| matches!(last, Last::Focused(_) | Last::Zoomed(..)));
        }
    }

    fn hold(&mut self, session: Session) {
        self.overtakes();
        if self.sessions[SESSION].revision <= session.revision {
            self.sessions.insert(SESSION.into(), session);
        }
    }

    // What may happen next.

    fn told(&mut self, told: Told) {
        self.note(("told", &told));
        match told {
            Told::Opens(block) => {
                self.open(block.clone());
                self.spawning.remove(&block);
                self.sync();
            }
            Told::Focused(block) => {
                if let Some(on) = self.on() {
                    self.see(on);
                }
                self.accord.passed(Some(&block));
                let dragged = &mut self.accord.dragged;
                if dragged.take_if(|held| *held != block).is_some() {
                    self.sync();
                }
            }
            Told::Dropped(block, to) => {
                self.accord.dragged = None;
                let (session, tab) = self.sessions.holding(&block).expect("no pane closes");
                let tab = workspace(&session.id, &tab.id);
                let deed = Deed::Move(block.clone(), to);
                self.send(Ask::Drop { tab, block }, deed);
            }
            Told::Zoomed => {
                let (accord, view) = self.accord();
                for zooming in accord.zoomed_by_hand(view) {
                    let Zooming {
                        tab, block, zoom, ..
                    } = zooming;
                    let deed = Deed::Zoom(block.clone(), zoom);
                    self.send(Ask::Zoom { tab, block }, deed);
                }
                self.sync();
            }
            Told::Turned(tab) => drop(self.send(Ask::Arrange(place(tab)), Deed::Turn(tab))),
        }
    }

    fn answered(&mut self, sent: Sent, answer: Result<u64, ()>) {
        self.note(("answered", &sent, &answer));
        self.overtakes();
        let answered = self.accord.answered(sent.change);
        match sent.deed {
            Deed::Focus(block) => {
                let Answered::Last(waiting) = answered else {
                    return;
                };
                if let Ok(revision) = answer {
                    let (_, tab) = self.sessions.holding(&block).expect("no pane closes");
                    let focusing = Focusing {
                        session: SESSION.into(),
                        tab: tab.id.clone(),
                        block,
                    };
                    self.accord.focused_in_rex(focusing, revision);
                }
                self.tell_waiting(waiting);
                if self.accord.owes_focus() {
                    self.tell_focus();
                }
                self.follow_focus();
                self.fill();
            }
            Deed::Split(_) | Deed::Zoom(..) => {
                self.hold(self.rex.session.clone());
                match answered {
                    Answered::Last(Some(block)) => self.tell_waiting(Some(block)),
                    _ if answer.is_err() => self.tell_focus(),
                    _ => {}
                }
                self.sync();
            }
            Deed::Turn(_) => self.lay_out(),
            Deed::Move(..) => {
                self.lay_out();
                self.hold(self.rex.session.clone());
                self.accord.owe_focus();
                self.sync();
            }
        }
    }

    fn tell_waiting(&mut self, waiting: Option<String>) {
        let Some(block) = waiting else {
            return;
        };
        let (accord, view) = self.accord();
        let focusing = accord.tell(view, block);
        self.send_focus(focusing);
        // Another client zoomed since, which outlasts the focus from before.
        if self.accord.owes_focus() {
            self.last = None;
        }
    }

    /// The oldest of one kind comes, if any is on its way.
    fn deliver(&mut self, coming: Coming) -> bool {
        match coming {
            Coming::Event => self.events.pop_front().map(|told| self.told(told)),
            Coming::Request => self.requests.pop_front().map(|sent| {
                if !self.rex.takes(&sent.deed) {
                    self.answers.push_back((sent, Err(())));
                    return;
                }
                self.note(("Rex takes", &sent));
                self.rex.make(&sent.deed);
                if self.last == Some(Last::Split(sent.change)) {
                    self.last = Some(Last::Made(format!("block:{}", self.rex.panes)));
                }
                self.news.push_back(self.rex.session.clone());
                let revision = self.rex.session.revision;
                self.answers.push_back((sent, Ok(revision)));
            }),
            Coming::Answer => {
                let answer = self.answers.pop_front();
                answer.map(|(sent, answer)| self.answered(sent, answer))
            }
            Coming::News => self.news.pop_front().map(|session| {
                self.note(("news", session.revision));
                self.hold(session);
                self.sync();
            }),
        }
        .is_some()
    }

    /// The connection is lost, and back at once: no answer that was due comes.
    fn reconnect(&mut self) {
        self.last = None;
        self.news.clear();
        let due: Vec<Sent> = self.requests.drain(..).collect();
        let due = self.answers.drain(..).map(|(sent, _)| sent).chain(due);
        for sent in due.collect::<Vec<_>>() {
            self.answered(sent, Err(()));
        }
        // What those had sent is lost too.
        for sent in std::mem::take(&mut self.requests) {
            self.accord.answered(sent.change);
        }

        self.hold(self.rex.session.clone());
        let (accord, view) = self.accord();
        accord.forget_focus(view, LOCAL);
        self.sync();
        self.tell_focus();
    }

    fn show(&mut self, tab: usize) {
        self.last = None;
        let at = place(tab);
        if self.shown.contains(&at) {
            return;
        }
        self.end_zoom(Some(at.clone()), "");
        self.shown = BTreeSet::from([at.clone()]);
        let focused = self.focused();
        if let Some(on) = self.on() {
            self.events.push_back(Told::Focused(on));
        }
        let (accord, view) = self.accord();
        accord.shows(view, &at, focused.as_ref());
        self.opened.insert(at);
        self.sync();
    }

    /// The blocks with a window in the tab on screen.
    fn there(&self) -> Vec<String> {
        let there = self.windows.iter().filter(|w| {
            let at = w.hidden.as_ref();
            at.is_some_and(|at| self.shown.contains(at))
        });
        there.filter_map(|w| class_block(&w.class)).collect()
    }

    /// What may happen next; `None` if what was drawn can't.
    fn draw(&self, tc: &hegel::TestCase) -> Option<Step> {
        let tab = || tc.draw_silent(gs::integers::<usize>().max_value(1));
        Some(match tc.draw_silent(gs::integers::<u8>().max_value(17)) {
            kind @ 0..=7 => Step::Comes(COMING[usize::from(kind) % COMING.len()]),
            8 => Step::Show(tab()),
            9 | 10 => {
                let there = self.there();
                if there.is_empty() {
                    return None;
                }
                Step::Focus(tc.draw_silent(gs::sampled_from(there)))
            }
            11 => Step::Zoom,
            12 => Step::Turn(tab()),
            13 => Step::Split(tab()),
            14 => Step::Refuse,
            15 => Step::Reconnect,
            16 => {
                let there = self.there();
                if there.is_empty() {
                    return None;
                }
                Step::Drop(tc.draw_silent(gs::sampled_from(there)), tab())
            }
            _ => {
                let blocks: Vec<String> = self.rex.session.blocks().cloned().collect();
                let block = tc.draw_silent(gs::sampled_from(blocks));
                let deed = match tc.draw_silent(gs::integers::<u8>().max_value(4)) {
                    0 => Deed::Focus(block),
                    1 => Deed::Zoom(block, Zoom::In),
                    2 => Deed::Zoom(block, Zoom::Out),
                    3 => Deed::Turn(tab()),
                    _ => Deed::Split(tab()),
                };
                Step::Elsewhere(deed)
            }
        })
    }

    fn take(&mut self, step: Step) {
        self.note(&step);
        match step {
            Step::Comes(coming) => drop(self.deliver(coming)),
            Step::Show(tab) => self.show(tab),
            Step::Focus(block) => self.user_focuses(block),
            Step::Zoom => self.user_zooms(),
            Step::Turn(tab) => {
                if let Some(tree) = self.trees.get_mut(&place(tab)) {
                    *tree = turned(tree);
                    self.events.push_back(Told::Turned(tab));
                }
            }
            Step::Split(tab) => {
                let change = self.send(Ask::Split, Deed::Split(tab));
                // What the daemon is yet to hear of may come after this.
                let seen = self.shown.contains(&place(tab)) && self.events.is_empty();
                self.last = seen.then_some(Last::Split(change));
            }
            Step::Drop(block, to) => self.user_drops(block, to),
            Step::Refuse => {
                let refused = self.requests.front();
                if refused.is_some_and(|sent| !matches!(sent.deed, Deed::Focus(_))) {
                    let sent = self.requests.pop_front().expect("seen");
                    self.last = None;
                    self.answers.push_back((sent, Err(())));
                }
            }
            Step::Reconnect => self.reconnect(),
            Step::Elsewhere(deed) => {
                self.last = None;
                if !self.rex.takes(&deed) {
                    return;
                }
                self.rex.make(&deed);
                self.news.push_back(self.rex.session.clone());
            }
        }
    }

    fn user_focuses(&mut self, block: String) {
        if self.on().as_ref() == Some(&block) {
            return;
        }
        self.give(&block);
        // There and back before the daemon looked is no change.
        let accord = &self.accord;
        let changes = accord.focus.seen.as_ref() != Some(&block)
            // Nor is back to the one that Rex was sent.
            && accord.unanswered.focused(SESSION) != Some(&block);
        // A zoom that waits for an answer comes after this.
        let zooms = self.sessions.holding(&block).is_some_and(|(session, tab)| {
            let at = workspace(&session.id, &tab.id);
            self.accord.zoomed.get(&at) != Some(&tab.zoomed)
        });
        // Nothing tells it from the focus its window got as it opened.
        let mut landings = self.accord.focus.landings.values();
        let opens = landings.any(|landing| landing.is_due(&block));
        self.last = (changes && !zooms && !opens).then_some(Last::Focused(block));
    }

    /// A drag takes long enough for the daemon to hear of it.
    fn user_drops(&mut self, block: String, to: usize) {
        self.last = None;
        while self.deliver(Coming::Event) {}
        self.accord.dragged = Some(block.clone());
        let at = place(to);
        self.move_to(&block, at.clone());
        self.shown = BTreeSet::from([at.clone()]);
        self.opened.insert(at);
        self.give(&block);
        while self.deliver(Coming::Event) {}
        self.sync();
        self.events.push_back(Told::Dropped(block, to));
    }

    /// As the key does, of the focused window.
    fn user_zooms(&mut self) {
        let Some(window) = self.focused() else {
            return;
        };
        let block = class_block(&window.class).expect("they all are panes");
        let zoom = match window.zoom {
            Zoom::In => Zoom::Out,
            Zoom::Out => Zoom::In,
        };
        self.set_zoom(&block, zoom);
        let at = window.hidden.expect("it is in a tab");
        let filled = (zoom == Zoom::In).then(|| block.clone());
        let changes = self.accord.zoomed.get(&at) != Some(&filled);
        self.last = changes.then_some(Last::Zoomed(block, zoom));
    }

    fn is_quiet(&self) -> bool {
        self.events.is_empty()
            && self.requests.is_empty()
            && self.answers.is_empty()
            && self.news.is_empty()
    }

    /// The daemon looks at everything anew once nothing is on its way, as if no event had told
    /// of it.
    fn look(&mut self) {
        self.told(Told::Zoomed);
    }

    /// Everything that is on its way comes, what comes `first` before all else.
    fn settle(&mut self, first: usize) {
        for _ in 0..ENDLESS {
            let mut order = (0..COMING.len()).map(|n| COMING[(first + n) % COMING.len()]);
            if order.any(|coming| self.deliver(coming)) {
                continue;
            }
            self.look();
            if self.is_quiet() {
                return;
            }
        }
        panic!("it never comes to rest");
    }

    fn check(&mut self) {
        for (n, tab) in self.rex.session.windows.iter().enumerate() {
            if let Some(tree) = self.trees.get(&place(n)) {
                assert_eq!(Some(tree), tab.tree.as_ref(), "the layout of {}", tab.id);
            }
        }

        for window in &self.windows {
            let block = class_block(&window.class).expect("they all are panes");
            let mut tabs = self.rex.session.windows.iter();
            let home = tabs.position(|tab| tab.blocks.contains(&block)).map(place);
            assert_eq!(window.hidden, home, "the tab of {block}");
        }

        let Some(at) = self.shown.first().cloned() else {
            return;
        };
        let on = self.on();
        let (_, view) = self.accord();
        let filling = view.filling(&at);
        let tab = usize::from(at != place(0));
        let rex = &self.rex.session.windows[tab];
        assert_eq!(filling, rex.zoomed, "what fills the tab on screen");
        assert_eq!(on, rex.focused, "the focus in the tab on screen");

        match &self.last {
            Some(Last::Focused(block)) => assert_eq!(on.as_ref(), Some(block), "the user's focus"),
            Some(Last::Made(block)) => assert_eq!(on.as_ref(), Some(block), "the pane made"),
            Some(Last::Zoomed(block, zoom)) => {
                let filled = (*zoom == Zoom::In).then_some(block);
                assert_eq!(filling.as_ref(), filled, "the user's zoom");
            }
            Some(Last::Split(_)) => unreachable!("Rex took it or refused"),
            None => {}
        }
    }
}

/// Whatever comes late, is refused or lost: once all is answered, both sides agree, and what the
/// user did last stands.
#[hegel::test(test_cases = 2000)]
fn both_sides_agree_in_the_end(tc: hegel::TestCase) {
    let mut world = World::new(Some(&tc));
    world.take(Step::Show(0));
    for _ in 0..tc.draw_silent(gs::integers::<usize>().max_value(40)) {
        if let Some(step) = world.draw(&tc) {
            world.take(step);
        }
    }
    world.settle(tc.draw_silent(gs::integers::<usize>().max_value(COMING.len() - 1)));
    world.check();
}

/// Orders that went wrong once, and are rarely drawn.
#[test]
fn both_sides_agree_after() {
    use Coming::{Answer, Event, News, Request};
    use Step::{
        Comes, Drop, Elsewhere, Focus, Reconnect, Refuse, Show, Split, Turn, Zoom as Zooms,
    };

    let one = || String::from("block:1");
    let two = || String::from("block:2");
    // Its windows open, and block 1 gets the focus.
    let open = || vec![Comes(Event), Comes(Event)];
    let quiet = || vec![Comes(Event); 5];
    let cases = [
        (
            "the same change on both sides, which Rex makes twice",
            vec![
                open(),
                quiet(),
                vec![Turn(0), Comes(Event), Elsewhere(Deed::Turn(0))],
                vec![Comes(Request), Comes(News), Comes(News)],
            ],
        ),
        (
            "a focus that was looked up, and moves back",
            vec![open(), vec![Focus(two()), Reconnect, Focus(one())]],
        ),
        (
            "a focus that Rex moved there too, and moves back",
            vec![
                vec![Comes(Event), Elsewhere(Deed::Focus(two())), Comes(Event)],
                vec![Focus(two()), Comes(News), Focus(one())],
            ],
        ),
        (
            "a zoom as a window opened that ends the one before",
            vec![
                vec![Comes(Event), Zooms, Comes(Event), Comes(Event)],
                vec![Focus(two()), Zooms],
            ],
        ),
        (
            "news of a zoom that a focus ended since",
            vec![
                vec![Elsewhere(Deed::Zoom(one(), Zoom::In))],
                open(),
                vec![Focus(two())],
                quiet(),
                vec![Comes(Request), Comes(Answer)],
            ],
        ),
        (
            "a split in another tab while a focus waits",
            vec![open(), vec![Focus(two()), Split(1), Comes(Event), Split(1)]],
        ),
        (
            "a focus that Rex took and another client undid",
            vec![
                open(),
                vec![Elsewhere(Deed::Focus(two())), Reconnect, Comes(Request)],
                vec![Elsewhere(Deed::Focus(two()))],
            ],
        ),
        (
            "a zoom while a focus is unanswered",
            vec![
                vec![Elsewhere(Deed::Split(1)), Comes(Event), Comes(News)],
                vec![Comes(Event), Zooms],
            ],
        ),
        (
            "a split as Rex took a drop and is yet to answer",
            vec![
                open(),
                quiet(),
                vec![Drop(one(), 1)],
                quiet(),
                vec![Comes(Request), Split(1), Comes(Answer)],
                quiet(),
            ],
        ),
        (
            "a drop, and a split in the tab it is from",
            vec![
                open(),
                quiet(),
                vec![Drop(one(), 1)],
                quiet(),
                vec![Split(0), Comes(Request), Comes(Answer)],
            ],
        ),
        (
            "a zoom of a pane dropped into a tab shown since, before Rex took the drop",
            vec![
                vec![Comes(Event), Drop(one(), 1), Show(0)],
                vec![Comes(Event), Comes(Event), Show(1), Zooms],
            ],
        ),
        (
            "a split in the tab of a drop that Rex refuses",
            vec![
                open(),
                quiet(),
                vec![Show(1)],
                open(),
                quiet(),
                vec![Drop(String::from("block:3"), 0)],
                quiet(),
                vec![Comes(Request), Refuse, Split(0), Comes(Answer)],
                vec![Comes(Answer), Comes(Event)],
            ],
        ),
    ];

    for (name, steps) in cases {
        for (first, coming) in COMING.iter().enumerate() {
            println!("{name}, {coming:?} first");
            let mut world = World::new(None);
            world.take(Step::Show(0));
            for step in steps.iter().flatten() {
                world.take(step.clone());
            }
            world.settle(first);
            world.check();
        }
    }
}
