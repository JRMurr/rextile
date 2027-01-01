//! The daemon: keeps one window per placed Rex block, places them as Rex lays them out, and serves
//! the CLI.

mod accord;
mod arrange;
mod calls;
mod change;
mod client_actions;
mod customs;
mod endings;
mod float;
mod focus;
mod forwards;
mod hosts;
mod kind;
mod landing;
mod last;
mod launch;
mod leader;
mod notify;
mod open;
mod operate;
mod plan;
mod prompts;
mod reader;
#[cfg(test)]
pub mod rig;
mod send;
mod serve;
mod sessions;
mod settle;
mod state;
mod zoom;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result};
use serde_json::Value;
use tokio::net::UnixListener;
use tokio::sync::{broadcast, mpsc, watch};
use tokio::time::Instant;

use crate::model::{LOCAL, PROMPT_CLASS, Session, block_class, class_block, workspace};
use crate::prompt::Question;
use crate::status::{Report, Reports, Sight};
use crate::wm::{self, Event, Placed, Wm};
use accord::{Accord, Lay, Trees, View};
use arrange::Manner;
use calls::CallOn;
use change::Changes;
use client_actions::Finished;
use endings::Endings;
use float::{Floated, Left};
use forwards::Forwards;
use hosts::{Hosts, Listed};
use landing::Bare;
use last::Last;
pub use launch::Launcher;
use leader::Leader;
use notify::Notifier;
use operate::Operated;
use plan::{Action, Known, Pane, World, adopted, plan};
use prompts::{Prompts, Reply};
use reader::{News, Read, Up};
use rex_client::control::{Control, Lost, unless_lost};
use rex_client::event::Event as RexEvent;
use rextile_ipc as ipc;
use rextile_ipc::call::Call;
use sessions::Sessions;
use settle::Settling;

const TICK: Duration = Duration::from_secs(1);
/// Events a slow follower may fall behind by before it misses some.
const EVENT_BACKLOG: usize = 64;

/// A pane window asked of the window manager that hasn't opened yet.
struct Spawn {
    at: Instant,
    command: String,
}

struct Daemon {
    /// The servers followed. While one is away, what it last said is kept, windows and all,
    /// until it is back.
    hosts: Hosts,
    wm: Arc<dyn Wm>,
    forwards: Forwards,
    launcher: Launcher,
    sessions: Sessions,
    /// What programs report, by block.
    reports: BTreeMap<String, Reports>,
    windows: Vec<Placed>,
    floated: Floated,
    opened: BTreeSet<String>,
    spawning: BTreeMap<String, Spawn>,
    /// The windows asked to close that are there still, by address.
    closing: BTreeSet<String>,
    /// Blocks whose program ran since their tab was last shown, or whose pane kept ending. A
    /// program that quit, or whose window can't be told for its block's, isn't run again until
    /// then.
    ran: BTreeSet<String>,
    endings: Endings,
    prompts: Prompts,
    /// Where actions go once they ran, for what they queued.
    finished: mpsc::UnboundedSender<Finished>,
    operated: Operated,
    leader: Leader,
    /// Tabs on screen now, by workspace.
    shown: BTreeSet<String>,
    /// The state as a JSON line, for the clients that follow it.
    state: watch::Sender<String>,
    told: Option<state::Told>,
    /// Each event as a JSON line, for the clients that follow them.
    events: broadcast::Sender<String>,
    hook: Option<String>,
    /// The command `rextile menu` picks with.
    picker: String,
    /// The tab last shown, which a toggle without a target acts on.
    last: Last,
    /// The host of each block closed and not brought back, the newest last.
    closed: Vec<String>,
    accord: Accord,
    changes: Changes,
    bare: Option<Bare>,
    notifier: Notifier,
    settling: Settling,
}

/// Run against the Rex server at `endpoint`, and the hosts in its `hosts.list`.
pub async fn run(
    endpoint: String,
    launcher: Launcher,
    hook: Option<String>,
    picker: String,
) -> Result<()> {
    let wm = wm::find()?;
    let listener = ipc::listen(&ipc::socket()?)?;
    let around = Around {
        wm,
        last: Last::load()?,
        notifier: Notifier::start(),
        listener,
    };
    run_in(around, endpoint, launcher, hook, picker).await
}

/// What [`run`] finds in the environment.
struct Around {
    wm: Arc<dyn Wm>,
    last: Last,
    notifier: Notifier,
    listener: UnixListener,
}

async fn run_in(
    around: Around,
    endpoint: String,
    launcher: Launcher,
    hook: Option<String>,
    picker: String,
) -> Result<()> {
    let Around {
        wm,
        last,
        notifier,
        listener,
    } = around;
    let mut wm_events = wm.events().await?;
    let (finished, mut runs) = mpsc::unbounded_channel();
    let (led, mut leads) = mpsc::unbounded_channel();
    let (asked, mut requests) = mpsc::unbounded_channel();
    let (hosts, mut news) = Hosts::new(endpoint, launcher.programs.clone());

    let mut daemon = Daemon {
        hosts,
        wm,
        forwards: Forwards::new(launcher.rex.clone()),
        launcher,
        sessions: Sessions::default(),
        reports: BTreeMap::new(),
        windows: Vec::new(),
        floated: Floated::default(),
        opened: BTreeSet::new(),
        spawning: BTreeMap::new(),
        closing: BTreeSet::new(),
        ran: BTreeSet::new(),
        endings: Endings::default(),
        prompts: Prompts::default(),
        finished,
        operated: Operated::default(),
        leader: Leader::new(led),
        shown: BTreeSet::new(),
        state: watch::Sender::default(),
        told: None,
        events: broadcast::Sender::new(EVENT_BACKLOG),
        hook,
        picker,
        last,
        closed: Vec::new(),
        accord: Accord::default(),
        changes: Changes::default(),
        bare: None,
        notifier,
        settling: Settling::default(),
    };
    daemon.check_binds().await;
    daemon.install().await?;
    logged(daemon.replace_terms().await);
    // One on screen may be empty, until an undo brings its panes back.
    daemon.opened.extend(daemon.wm.shown_tabs().await?);
    daemon.publish();

    let mut tick = tokio::time::interval(TICK);
    loop {
        tokio::select! {
            told = news.recv() => {
                match told.context("the hosts' readers stopped")? {
                    (host, News::Marked(mark)) => daemon.settling.host_marked(&host, mark),
                    (host, news) => {
                        daemon.settling.took();
                        logged(daemon.news(&host, news).await);
                    }
                }
            }
            event = wm_events.next() => {
                match event?.context("lost the window manager")? {
                    Event::Marked(mark) => daemon.settling.wm_marked(mark),
                    event => {
                        daemon.settling.took();
                        daemon.check_binds().await;
                        logged(daemon.wm_event(event).await);
                    }
                }
            }
            accepted = listener.accept() => {
                let (stream, _) = accepted?;
                serve::read(stream, asked.clone());
            }
            Some(asked) = requests.recv() => {
                if let Err(err) = daemon.serve(asked).await {
                    eprintln!("rextile: CLI request: {err:#}");
                }
            }
            Some(finished) = runs.recv() => {
                daemon.settling.took();
                daemon.finish(finished).await;
            }
            Some(led) = leads.recv() => {
                daemon.settling.took();
                daemon.led(led).await;
            }
            Some(done) = daemon.changes.next() => {
                daemon.settling.took();
                daemon.changed(done).await;
            }
            Some(block) = daemon.notifier.clicked() => {
                daemon.settling.took();
                logged(daemon.go_to(&block).await);
            }
            // Published below.
            _ = daemon.forwards.changed() => {}
            // It looks below.
            () = daemon.settling.quiet() => daemon.settling.waited(),
            _ = tick.tick() => {
                daemon.check_binds().await;
                daemon.decline_late();
                if daemon.expire() {
                    daemon.settling.took();
                    logged(daemon.sync().await);
                }
            }
        }
        daemon.publish();
        daemon.rest().await;
    }
}

impl Daemon {
    fn view(&self) -> View<'_> {
        let (sessions, windows) = (&self.sessions, &self.windows);
        View::new(sessions, windows, &self.spawning, &self.shown, &*self.wm)
    }

    /// The rules, with what they go by.
    fn accord(&mut self) -> (&mut Accord, View<'_>) {
        let (sessions, windows) = (&self.sessions, &self.windows);
        let view = View::new(sessions, windows, &self.spawning, &self.shown, &*self.wm);
        (&mut self.accord, view)
    }

    /// The connection to a host; a [`Lost`] error while it is away.
    fn rex(&self, host: &str) -> Result<&Control> {
        let host = self.hosts.hosts.get(host).ok_or(Lost)?;
        Ok(host.control.as_ref().ok_or(Lost)?)
    }

    /// The host that holds `session`.
    fn host_of(&self, session: &str) -> String {
        self.sessions
            .get(session)
            .map_or(LOCAL, |s| s.host.as_str())
            .to_string()
    }

    /// The connection to the host that holds `session`.
    fn rex_for(&self, session: &str) -> Result<&Control> {
        self.rex(&self.host_of(session))
    }

    fn name(&self, host: &str) -> String {
        let label = self.hosts.hosts.get(host).and_then(|h| h.label.clone());
        label.unwrap_or_else(|| "Rex".into())
    }

    /// Take in what a host's reader told.
    async fn news(&mut self, host: &str, news: News) -> Result<()> {
        // Told before the daemon stopped following it.
        if !self.hosts.hosts.contains_key(host) {
            return Ok(());
        }

        match news {
            News::Up(up) => {
                self.up(host, up);
                let (accord, view) = self.accord();
                accord.forget_focus(view, host);
                self.sync().await?;
                self.look().await?;
                self.tell_focus().await?;
                let held = self.sessions.values().filter(|s| s.host == host).count();
                eprintln!("rextile: connected to {}, {held} sessions", self.name(host));
                return Ok(());
            }
            News::Down => {
                eprintln!(
                    "rextile: lost {}; keeping its windows until it is back",
                    self.name(host)
                );
                if let Some(followed) = self.hosts.hosts.get_mut(host) {
                    followed.control = None;
                    followed.away = true;
                }
                self.prompts.forget(host);
                return Ok(());
            }
            News::Unreachable(reason) => {
                eprintln!("rextile: can't reach {}: {reason}", self.name(host));
                if let Some(followed) = self.hosts.hosts.get_mut(host) {
                    followed.away = true;
                }
                return Ok(());
            }
            News::Marked(_) => return Ok(()),
            News::Block(event) => {
                if let RexEvent::Block { block, .. } = RexEvent::of(&event) {
                    self.report(block.raw);
                    self.notify(host, &block).await?;
                }
                return Ok(());
            }
            News::Asks(event) => {
                self.asks(host, &event).await;
                return Ok(());
            }
            News::Session(_) | News::Ended(_) if self.hosts.is_local(host) => return Ok(()),
            News::Session(read) => self.hold(read),
            News::Ended(id) => {
                self.sessions.remove(&id);
            }
            News::Hosts(listed) => self.follow(&listed),
        }
        self.sync().await
    }

    /// Take in what a host asks of this client.
    async fn asks(&mut self, host: &str, event: &Value) {
        let Ok(control) = self.rex(host).cloned() else {
            return;
        };
        let event = RexEvent::of(event);
        if let Some(call) = Call::of(&event) {
            if !call.opens() {
                let done = self.perform(host, &call.action, &call.args).await;
                tokio::spawn(async move { call.reply(&control, done).await });
                return;
            }
            let opening = call.open(None).and_then(|open| self.opening(open));
            tokio::spawn(async move {
                let done = async { opening?.run().await }.await;
                call.reply(&control, done).await;
            });
            return;
        }

        match event {
            RexEvent::Call {
                call_id,
                server,
                method,
                args,
            } => {
                let request = CallOn {
                    call_id,
                    server,
                    method,
                    args,
                };
                self.call_on(host, control, request);
            }
            RexEvent::AskedNoMore(call_id) => self.prompts.end(host, call_id),
            // The configured server asks on its own connection too.
            RexEvent::Asked { .. } if self.hosts.is_local(host) => {}
            RexEvent::Asked {
                call_id,
                action,
                prompt,
            } => {
                let reply = Reply {
                    control,
                    call_id: call_id.into(),
                };
                self.ask(host, action, prompt, reply).await;
            }
            _ => {}
        }
    }

    /// Open a window that asks an action's question.
    async fn ask(&mut self, host: &str, action: &str, prompt: &Value, reply: Reply) {
        let prompt = match serde_json::from_value(prompt.clone()) {
            Ok(prompt) => prompt,
            Err(err) => {
                tokio::spawn(reply.decline(format!("unknown kind of prompt: {err}")));
                return;
            }
        };
        let question = Question {
            action: action.into(),
            prompt,
        };
        let height = question.height();
        let key = self.prompts.hold(host, question, reply);
        let command = self.launcher.prompt(&key, height);
        // Declined once it is late.
        if let Err(err) = self.wm.popup(&command, PROMPT_CLASS).await {
            eprintln!("rextile: opening a prompt: {err:#}");
        }
    }

    /// Decline the questions whose window didn't open.
    fn decline_late(&mut self) {
        let timeout = self.launcher.spawn_timeout;
        for reply in self.prompts.untaken(timeout) {
            let why = format!("its window didn't open in {}s", timeout.as_secs());
            tokio::spawn(reply.decline(why));
        }
    }

    /// A host is back, or here for the first time: hold what it has now. Sessions that ended
    /// while it was away are dropped.
    fn up(&mut self, host: &str, up: Up) {
        let Some(followed) = self.hosts.hosts.get_mut(host) else {
            return;
        };
        followed.control = Some(up.control);
        followed.away = false;
        followed.machine = up.machine;
        followed.loaded |= up.sessions.is_some();
        // Before any window is judged: one may belong to a host not read yet.
        if let Some(listed) = up.hosts {
            self.follow(&listed);
        }

        let Some(sessions) = up.sessions.filter(|_| !self.hosts.is_local(host)) else {
            return;
        };
        for read in &sessions.read {
            self.welcome_left_alone(&read.session);
        }
        self.sessions
            .retain(|id, s| s.host != host || sessions.unread.contains(id));
        // Its programs may have changed what they report, or restarted.
        self.forget_reports();
        for read in sessions.read {
            self.hold(read);
        }
    }

    /// Follow the hosts in the configured server's `hosts.list`, as it is now.
    fn follow(&mut self, listed: &[Listed]) {
        let changes = self.hosts.changes(listed);
        for key in changes.drop {
            self.hosts.hosts.remove(&key);
            self.sessions.retain(|_, s| s.host != key);
        }
        for host in changes.follow {
            let endpoints = host.endpoints.unwrap_or_default();
            eprintln!(
                "rextile: following {} at {}",
                host.label,
                endpoints.join(", ")
            );
            self.hosts.follow(host.id, Some(host.label), endpoints);
        }
    }

    /// Hold a session as read, unless a later read of it came first.
    fn hold(&mut self, read: Read) {
        let session = read.session;
        let held = self.sessions.get(&session.id);
        if held.is_some_and(|held| held.revision > session.revision) {
            return;
        }

        self.welcome_left_alone(&session);
        self.sessions.insert(session.id.clone(), session);
        // Events keep the reports held current.
        for (block, reports) in read.reports {
            self.reports.entry(block).or_insert(reports);
        }
        self.forget_reports();
    }

    /// Have a minimized block focused that Rex brought back since as its tab, on screen, had
    /// nothing else left to show: the focus went with what was there.
    fn welcome_left_alone(&mut self, is: &Session) {
        let Some(was) = self.sessions.get(&is.id) else {
            return;
        };
        let alone = is.windows.iter().find_map(|tab| {
            let before = was.windows.iter().find(|before| before.id == tab.id)?;
            let stays = tab.drawn().any(|block| before.drawn().any(|b| b == block));
            if stays || !self.shown.contains(&workspace(&is.id, &tab.id)) {
                return None;
            }
            tab.drawn().find(|block| before.is_minimized(block))
        });
        if let Some(block) = alone.cloned() {
            self.welcome_back(block);
        }
    }

    /// Forget what blocks that are gone reported.
    fn forget_reports(&mut self) {
        let held: BTreeSet<&String> = self.sessions.values().flat_map(Session::blocks).collect();
        self.reports.retain(|block, _| held.contains(block));
    }

    /// Read a session now, after a change made here. The host's reader reads it too, but later.
    async fn refresh(&mut self, host: &str, session: &str) -> Result<()> {
        let host = if self.hosts.is_local(host) {
            LOCAL
        } else {
            host
        };
        let known = self.reports.keys().collect();
        match reader::read(self.rex(host)?, host, &self.hosts.programs, session, &known).await? {
            Some(read) => self.hold(read),
            None => {
                self.sessions.remove(session);
            }
        }
        Ok(())
    }

    /// Apply a block's event to what its programs report.
    fn report(&mut self, event: &Value) {
        let Some((block, report)) = Report::parse(event) else {
            return;
        };
        let sight = if self.shown_blocks().contains(block) {
            Sight::Shown
        } else {
            Sight::Hidden
        };
        if let Some(reports) = self.reports.get_mut(block) {
            reports.apply(report, sight);
        }
    }

    /// Read which tabs are on screen; what finished in them has been seen.
    async fn look(&mut self) -> Result<()> {
        self.shown = self.wm.shown_tabs().await?;
        for block in self.shown_blocks() {
            if let Some(reports) = self.reports.get_mut(&block) {
                reports.unseen_done = false;
            }
        }
        Ok(())
    }

    fn shown_blocks(&self) -> BTreeSet<String> {
        self.sessions
            .tabs()
            .filter(|(s, w)| self.shown.contains(&workspace(&s.id, &w.id)))
            .flat_map(|(_, w)| w.drawn().cloned())
            .collect()
    }

    async fn wm_event(&mut self, event: Event) -> Result<()> {
        match event {
            Event::WindowOpened { .. } | Event::WindowClosed { .. } => {}
            Event::WindowMoved { .. } => {
                // First, so that a window in the wrong tab isn't taken for a change to it.
                self.sync().await?;
                return self.rearranged().await;
            }
            Event::BindingRan => return self.rearranged().await,
            Event::PaneHeld { block } => {
                self.accord.dragged = Some(block);
                return Ok(());
            }
            Event::PaneDropped { block } => {
                self.accord.dragged = None;
                self.send_home(&block).await?;
            }
            Event::Arranged(intent) => {
                let manner = match self.accord.dragged.take() {
                    Some(_) => Manner::Dropped,
                    None => Manner::InPlace,
                };
                return self.relay(intent, manner).await;
            }
            Event::FloatDropped { block } => {
                self.accord.dragged = None;
                if self.dropped(&block).await? == Left::Inside {
                    return Ok(());
                }
            }
            // One that is dragged keeps the focus.
            Event::WindowFocused { class } => {
                self.focused(&class).await?;
                let held = self
                    .accord
                    .dragged
                    .take_if(|held| block_class(held) != class);
                if held.is_none() {
                    return Ok(());
                }
            }
            Event::Zoomed => self.zoomed().await?,
            Event::ConfigReloaded => self.install().await?,
            Event::TabShown(name) => {
                self.look().await?;
                // Its own event follows.
                if name.is_some() && self.show_bare_again().await? {
                    return Ok(());
                }
                // On an empty workspace, no window is told to have the focus.
                if self.wm.focused().await?.is_none() {
                    self.accord.look_again(None);
                }
                // A tab shown some other way, such as by hand, gets its windows too.
                if let Some(name) = name.filter(|n| self.sessions.at(n).is_some()) {
                    self.last.set(&name);
                    self.rerun(&name);
                    self.opened.insert(name);
                }
            }
            _ => return Ok(()),
        }
        self.sync().await
    }

    /// Read the windows and bring them in line with Rex. A host that is away is taken to
    /// hold what it last said.
    async fn sync(&mut self) -> Result<()> {
        self.windows = self.wm.windows().await?;
        self.opened.extend(adopted(&self.windows));

        let open: BTreeSet<_> = self
            .windows
            .iter()
            .filter_map(|c| class_block(&c.class))
            .collect();
        self.spawning.retain(|block, _| !open.contains(block));
        let windows = &self.windows;
        self.closing
            .retain(|address| windows.iter().any(|w| w.address == *address));
        self.give_up(&open);

        let sessions: Vec<Session> = self.sessions.values().cloned().collect();
        // An earlier daemon may have run these.
        self.ran.extend(
            sessions
                .iter()
                .flat_map(|s| s.programs.keys())
                .filter(|block| open.contains(*block))
                .cloned(),
        );
        // Its program is to run again once it is back.
        for window in sessions.iter().flat_map(|s| &s.windows) {
            self.ran.retain(|block| !window.is_minimized(block));
        }
        let spawning: BTreeSet<String> = self.spawning.keys().chain(&self.ran).cloned().collect();
        let known = if self.hosts.hosts.values().all(|h| h.loaded) {
            Known::All
        } else {
            Known::Partly
        };
        let laid_out = self.accord.laid_out();
        let held = self.accord.staying();
        let actions = plan(&World {
            sessions: &sessions,
            laid_out: &laid_out,
            known,
            windows: &self.windows,
            opened: &self.opened,
            spawning: &spawning,
            held: &held,
        });

        // Before the trees, which are of what is left tiled.
        self.float().await;
        // Trees first, so that each window lands in place as it opens.
        self.push().await;
        // While the window that Rex moved the focus from is there.
        logged(self.follow_focus().await);
        let heir = self.heir(&actions).await?;
        for action in actions {
            if let Err(err) = self.act(action).await {
                eprintln!("rextile: {err:#}");
            }
        }
        if let Some((tab, address)) = heir
            && let Err(err) = self.pass_focus(&tab, &address).await
        {
            eprintln!("rextile: {err:#}");
        }
        logged(self.land().await);
        // Last, so that it knows which windows are yet to open.
        self.zoom().await;
        self.tell_owed().await
    }

    /// The tab with the focus and the address of a window about to come into it, if any.
    async fn heir(&self, actions: &[Action]) -> Result<Option<(String, String)>> {
        let moves = actions.iter().filter_map(|action| match action {
            Action::Move { address, workspace } => Some((workspace, address)),
            _ => None,
        });
        let moves: Vec<_> = moves.collect();
        if moves.is_empty() {
            return Ok(None);
        }

        let focused = self.wm.focused().await?;
        let Some(tab) = focused.and_then(|window| window.hidden) else {
            return Ok(None);
        };
        let heir = moves.into_iter().find(|(to, _)| **to == tab);
        Ok(heir.map(|(_, address)| (tab, address.clone())))
    }

    /// Focus the window that came into `tab` if the one that had the focus left before: none
    /// gets it by moving into a tab on screen.
    async fn pass_focus(&self, tab: &str, address: &str) -> Result<()> {
        let focused = self.wm.focused().await?;
        if focused.is_some_and(|window| window.hidden.as_deref() == Some(tab)) {
            return Ok(());
        }
        self.wm.focus_on_screen(tab, address).await
    }

    /// Leave panes closed that keep ending right after they open, until their tab is next shown.
    fn give_up(&mut self, open: &BTreeSet<String>) {
        let held: BTreeSet<&String> = self.sessions.values().flat_map(Session::blocks).collect();
        self.endings.retain(|block| held.contains(block));
        for block in self.endings.note(open, Instant::now()) {
            eprintln!("rextile: {block}'s window keeps closing; show its tab again to retry");
            self.ran.insert(block);
        }
    }

    /// Let the programs of a tab's blocks that have no window run again.
    fn rerun(&mut self, tab: &str) {
        let Some((_, window)) = self.sessions.at(tab) else {
            return;
        };
        let open: BTreeSet<_> = self
            .windows
            .iter()
            .filter_map(|w| class_block(&w.class))
            .collect();
        self.ran.retain(|block| {
            !window.blocks.contains(block)
                || open.contains(block)
                || self.spawning.contains_key(block)
        });
    }

    async fn install(&mut self) -> Result<()> {
        self.wm.install().await?;
        self.accord.forget_layouts();
        Ok(())
    }

    /// End the `rextile-term` of another build, as before an update: its windows open again in the
    /// one configured now.
    async fn replace_terms(&mut self) -> Result<()> {
        // First, or the tabs whose windows close wouldn't be known as open.
        self.opened.extend(adopted(&self.wm.windows().await?));
        self.wm.exec(&self.launcher.replace()).await
    }

    /// Give the window manager each tab's tree, where it changed.
    async fn push(&mut self) {
        for lay in self.accord.lays(self.trees()) {
            let done = match &lay {
                Lay::Forget(tab) => self.wm.forget(tab).await,
                Lay::Out(tab, Some(tree)) => self.wm.arrange(tab, tree).await,
                Lay::Out(_, None) => Ok(()),
            };
            match done {
                Ok(()) => self.accord.laid(lay),
                Err(err) => eprintln!("rextile: {err:#}"),
            }
        }
    }

    /// Each tab's split tree, as far as the window manager can lay it out, by workspace.
    fn trees(&self) -> Trees {
        let mut open: BTreeMap<&str, BTreeSet<String>> = BTreeMap::new();
        for window in &self.windows {
            let (Some(tab), Some(block)) = (&window.hidden, class_block(&window.class)) else {
                continue;
            };
            open.entry(tab).or_default().insert(block);
        }

        let none = BTreeSet::new();
        self.sessions
            .tabs()
            .filter_map(|(s, w)| {
                let tab = workspace(&s.id, &w.id);
                let open = open.get(tab.as_str()).unwrap_or(&none);
                // One with floating blocks only is a tab still.
                if w.blocks.is_empty() {
                    return None;
                }
                let tree = w.tree.as_ref();
                let tree = tree.and_then(|tree| self.wm.arrangeable(tree, open));
                Some((tab, tree))
            })
            .collect()
    }

    async fn act(&mut self, action: Action) -> Result<()> {
        match action {
            Action::Spawn(pane) => self.launch(pane).await?,
            Action::Close { address } => {
                self.wm.close(&address).await?;
                self.closing.insert(address);
            }
            Action::Move { address, workspace } => {
                self.wm.move_to(&address, &workspace).await?;
                self.look_again().await?;
            }
            Action::Release { address } => self.wm.release(&address).await?,
        }
        Ok(())
    }

    /// Open a pane's window in its tab's workspace.
    async fn launch(&mut self, pane: Pane) -> Result<()> {
        let endpoints = self
            .hosts
            .hosts
            .get(&pane.host)
            .map(|h| h.endpoints.clone())
            .unwrap_or_default();
        let command = self.launcher.command(&pane, &endpoints);
        self.wm
            .spawn(
                &command,
                &block_class(&pane.block),
                &pane.workspace,
                pane.manner,
            )
            .await?;
        if pane.program.is_some() {
            self.ran.insert(pane.block.clone());
        }
        let spawn = Spawn {
            at: Instant::now(),
            command,
        };
        let (accord, view) = self.accord();
        accord.opens(view, &pane.workspace, &pane.block);
        self.spawning.insert(pane.block, spawn);
        Ok(())
    }

    /// Forget spawns that never opened, so they are tried again. True if any were.
    fn expire(&mut self) -> bool {
        let timeout = self.launcher.spawn_timeout;
        let before = self.spawning.len();
        self.spawning.retain(|block, spawn| {
            if spawn.at.elapsed() < timeout {
                return true;
            }
            eprintln!(
                "rextile: {block}'s window didn't open in {}s; ran: {}",
                timeout.as_secs(),
                spawn.command
            );
            false
        });
        self.spawning.len() != before
    }
}

/// Log a handler's failure: the daemon goes on with what it could do, and only losing the
/// window manager ends it. Rex going away mid-request is no failure: a `Down` follows, then an `Up`, which
/// reads everything again.
fn logged(handled: Result<()>) {
    if let Err(err) = unless_lost(handled) {
        eprintln!("rextile: {err:#}");
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod leader_tests;

#[cfg(test)]
mod model_tests;
