//! What `ls --json` and `watch` give: every session and tab, and an overview ready to draw, so
//! that a bar or shell needs no logic of its own.

use std::cmp::Reverse;

use serde::{Deserialize, Serialize};

use crate::status::{Kind, Record, State, Status};

/// Rex's name for a tab nobody named, besides [`UNNAMED_PREFIX`] and an ID's tail.
const UNNAMED: &str = "Shell";
const UNNAMED_PREFIX: &str = "Window ";
const UNNAMED_TAIL: usize = 8;
/// The configured server, among hosts.
const LOCAL_HEADER: &str = "local";
/// The listing's shape: it changes when a field goes or changes meaning, not when one is added.
pub const VERSION: u32 = 1;

#[derive(Clone, Debug, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct Listing {
    pub version: u32,
    /// Whether the configured server is reachable.
    pub connected: bool,
    pub hosts: Vec<HostEntry>,
    /// Every session's tabs and blocks. Its fields can change between releases.
    #[cfg_attr(test, ts(type = "unknown[]"))]
    pub sessions: Vec<SessionEntry>,
    pub forwards: Vec<ForwardEntry>,
    pub overview: Overview,
}

/// A forward the daemon keeps.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct ForwardEntry {
    /// The port on this machine.
    pub local: u16,
    /// The host it leads to, by label.
    pub host: String,
    pub port: u16,
}

#[derive(Clone, Debug, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct HostEntry {
    pub label: String,
    pub connected: bool,
}

#[derive(Clone, Debug, Serialize)]
pub struct SessionEntry {
    pub session_id: String,
    pub label: String,
    /// Where its programs run; `None` on the configured server.
    pub host: Option<String>,
    /// The configured server holds it, though its programs run on `host`.
    pub relayed: bool,
    pub windows: Vec<TabEntry>,
}

#[derive(Clone, Debug, Serialize)]
pub struct TabEntry {
    pub window_id: String,
    pub label: String,
    /// The label, or for an unnamed tab what its programs call themselves.
    pub name: String,
    pub workspace: String,
    pub blocks: Vec<BlockEntry>,
    pub status: Status,
    /// The status in words; `None` when no program reports.
    pub notice: Option<Notice>,
    pub active: bool,
    pub opened: bool,
    pub shown: bool,
    pub unseen_done: bool,
    /// Its minimized panes, the one in front first.
    pub minimized: Vec<MinimizedEntry>,
}

/// A minimized layer, which Rex restores as one.
#[derive(Clone, Debug, Serialize)]
pub struct MinimizedEntry {
    pub layer_id: String,
    pub name: String,
    pub notice: Option<Notice>,
    pub blocks: Vec<BlockEntry>,
}

#[derive(Clone, Debug, Serialize)]
pub struct BlockEntry {
    pub block_id: String,
    pub title: String,
    pub records: Vec<Record>,
}

/// How much a notice matters: what to colour it by.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum Level {
    NeedsUser,
    Error,
    Working,
    /// Finished, and not seen since.
    Done,
    Quiet,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct Notice {
    pub level: Level,
    pub text: String,
}

/// The state at a glance.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct Overview {
    /// The shown tab; of several, the last one shown.
    pub current: Option<Current>,
    /// The session a list offers changes to, by ID: the current tab's, else the last shown
    /// tab's, else the first.
    pub focused: Option<String>,
    pub counts: Counts,
    pub rows: Vec<Row>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct Current {
    pub session: String,
    /// `None` for an unnamed tab without a title.
    pub tab: Option<String>,
    pub target: String,
}

/// Tabs at each level, on reachable servers.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct Counts {
    pub needs_user: usize,
    pub error: usize,
    pub working: usize,
    pub done: usize,
    /// Minimized panes, rather than tabs.
    pub minimized: usize,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum RowKind {
    /// A server's header.
    Host,
    Session,
    /// A tab of the session above.
    Tab,
    /// A minimized pane of the tab above. Showing it brings it back.
    Minimized,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct Row {
    pub kind: RowKind,
    pub name: String,
    pub host: Option<String>,
    /// What `rextile show` takes; `None` for a header.
    pub target: Option<String>,
    pub shown: bool,
    /// Its server is unreachable.
    pub away: bool,
    pub notice: Option<Notice>,
    /// The tab's most urgent program, as it names itself, such as `claude-code`.
    pub app: Option<String>,
    /// What that program says it is doing or asking, on one line.
    pub message: Option<String>,
}

impl Listing {
    /// `last` is the workspace shown last.
    pub fn new(
        connected: bool,
        hosts: Vec<HostEntry>,
        sessions: Vec<SessionEntry>,
        forwards: Vec<ForwardEntry>,
        last: Option<&str>,
    ) -> Self {
        let mut listing = Listing {
            version: VERSION,
            connected,
            hosts,
            sessions,
            forwards,
            overview: Overview::default(),
        };
        listing.overview = listing.overview(last);
        listing
    }

    fn overview(&self, last: Option<&str>) -> Overview {
        let mut counts = Counts::default();
        let reachable = self.sessions.iter().filter(|s| !self.away(s));
        for tab in reachable.flat_map(|s| &s.windows) {
            counts.add(tab);
        }

        let urgent = self.sessions.iter().filter(|s| self.urgent(s));
        let mut rows: Vec<Row> = urgent.flat_map(|s| rows_of(s, false)).collect();
        rows.extend(self.grouped());
        Overview {
            current: self.current(last),
            focused: self.focused(last),
            counts,
            rows,
        }
    }

    fn current(&self, last: Option<&str>) -> Option<Current> {
        let shown: Vec<_> = self
            .sessions
            .iter()
            .flat_map(|s| s.windows.iter().map(move |w| (s, w)))
            .filter(|(_, w)| w.shown)
            .collect();
        let (session, tab) = shown
            .iter()
            .find(|(_, w)| Some(w.workspace.as_str()) == last)
            .or(shown.first())?;
        Some(Current {
            session: session.label.clone(),
            tab: tab.own_name(),
            target: tab.window_id.clone(),
        })
    }

    fn focused(&self, last: Option<&str>) -> Option<String> {
        let current = self.current(last).map(|c| c.target);
        let shows = |s: &&SessionEntry| {
            s.windows
                .iter()
                .any(|w| Some(&w.window_id) == current.as_ref())
        };
        let showed =
            |s: &&SessionEntry| s.windows.iter().any(|w| Some(w.workspace.as_str()) == last);

        let mut sessions = self.sessions.iter();
        let session = sessions
            .clone()
            .find(shows)
            .or_else(|| sessions.clone().find(showed))
            .or_else(|| sessions.next())?;
        Some(session.session_id.clone())
    }

    /// The rows of every session not put first, under a header per server, the configured one first.
    fn grouped(&self) -> Vec<Row> {
        let local = (None, LOCAL_HEADER, self.connected);
        let others = self
            .hosts
            .iter()
            .map(|h| (Some(h.label.as_str()), h.label.as_str(), h.connected));

        let mut rows = Vec::new();
        for (host, label, connected) in std::iter::once(local).chain(others) {
            let reach = Reach::of(connected);
            rows.push(Row::header(label, host, reach));
            rows.extend(self.session_rows(host, reach));
        }
        rows
    }

    /// The rows of a host's sessions, without those put first. `header` is what the header above
    /// them says.
    fn session_rows(&self, host: Option<&str>, header: Reach) -> Vec<Row> {
        let held = self
            .sessions
            .iter()
            .filter(|s| s.host.as_deref() == host && !self.urgent(s));
        held.flat_map(|session| {
            let away = self.away(session);
            let mut rows = rows_of(session, away);
            if away
                && header == Reach::Up
                && let Some(row) = rows.first_mut()
            {
                row.notice = Some(Notice::disconnected());
            }
            rows
        })
        .collect()
    }

    /// Whether the session goes first: a tab of it needs the user, who can reach it.
    fn urgent(&self, session: &SessionEntry) -> bool {
        !self.away(session) && session.windows.iter().any(TabEntry::needs_user)
    }

    /// Whether a server the session needs is unreachable.
    pub fn away(&self, session: &SessionEntry) -> bool {
        let Some(label) = &session.host else {
            return !self.connected;
        };
        let host_away = self.hosts.iter().any(|h| h.label == *label && !h.connected);
        host_away || session.relayed && !self.connected
    }
}

/// Whether a server can be reached.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Reach {
    Up,
    Away,
}

impl Reach {
    fn of(connected: bool) -> Self {
        if connected { Reach::Up } else { Reach::Away }
    }
}

/// A session's row and its tabs'.
fn rows_of(session: &SessionEntry, away: bool) -> Vec<Row> {
    let tabs = session.windows.iter().flat_map(|tab| {
        let minimized = tab
            .minimized
            .iter()
            .map(|pane| Row::minimized(session, pane));
        std::iter::once(Row::tab(session, tab)).chain(minimized)
    });
    let mut rows: Vec<Row> = std::iter::once(Row::session(session)).chain(tabs).collect();
    for row in &mut rows {
        row.away = away;
        if away {
            row.message = None;
        }
    }
    rows
}

impl Row {
    fn header(label: &str, host: Option<&str>, reach: Reach) -> Self {
        let away = reach == Reach::Away;
        Row {
            kind: RowKind::Host,
            name: label.into(),
            host: host.map(String::from),
            target: None,
            shown: false,
            away,
            notice: away.then(Notice::disconnected),
            app: None,
            message: None,
        }
    }

    fn session(session: &SessionEntry) -> Self {
        Row {
            kind: RowKind::Session,
            name: session.label.clone(),
            host: session.host.clone(),
            target: Some(session.session_id.clone()),
            shown: false,
            away: false,
            notice: None,
            app: None,
            message: None,
        }
    }

    fn tab(session: &SessionEntry, tab: &TabEntry) -> Self {
        let report = tab.report();
        Row {
            kind: RowKind::Tab,
            name: tab.name.clone(),
            target: Some(tab.window_id.clone()),
            shown: tab.shown,
            notice: tab.notice.clone(),
            app: report.and_then(|r| r.app.clone()),
            message: report.and_then(|r| one_line(r.msg.as_deref()?)),
            ..Row::session(session)
        }
    }

    fn minimized(session: &SessionEntry, pane: &MinimizedEntry) -> Self {
        let report = report(&pane.blocks);
        Row {
            kind: RowKind::Minimized,
            name: pane.name.clone(),
            target: Some(pane.layer_id.clone()),
            notice: pane.notice.clone(),
            app: report.and_then(|r| r.app.clone()),
            message: report.and_then(|r| one_line(r.msg.as_deref()?)),
            ..Row::session(session)
        }
    }
}

impl Counts {
    fn add(&mut self, tab: &TabEntry) {
        self.minimized += tab.minimized.len();
        let Some(notice) = &tab.notice else { return };
        match notice.level {
            Level::NeedsUser => self.needs_user += 1,
            Level::Error => self.error += 1,
            Level::Working => self.working += 1,
            Level::Done => self.done += 1,
            Level::Quiet => {}
        }
    }
}

impl TabEntry {
    fn needs_user(&self) -> bool {
        self.notice
            .as_ref()
            .is_some_and(|n| n.level == Level::NeedsUser)
    }

    /// The record its status comes from; of equals, the first.
    pub(crate) fn report(&self) -> Option<&Record> {
        report(&self.blocks)
    }

    /// Its name, unless that is only Rex's for an unnamed tab.
    fn own_name(&self) -> Option<String> {
        (!unnamed(&self.name)).then(|| self.name.clone())
    }
}

/// The most urgent record; of equals, the first.
fn report(blocks: &[BlockEntry]) -> Option<&Record> {
    let records = blocks.iter().flat_map(|b| &b.records);
    records.min_by_key(|r| Reverse(Status::of([*r])))
}

/// `None` for a blank text.
fn one_line(text: &str) -> Option<String> {
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    (!line.is_empty()).then_some(line)
}

/// Whether a tab's label is Rex's, for one nobody named.
pub fn unnamed(label: &str) -> bool {
    let tail = |tail: &str| {
        tail.len() == UNNAMED_TAIL && tail.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    };
    label.is_empty() || label == UNNAMED || label.strip_prefix(UNNAMED_PREFIX).is_some_and(tail)
}

/// A tab's name: its label, or if nobody named it, the title of its reporting program, or else
/// of its first titled one.
pub fn tab_name(label: &str, blocks: &[BlockEntry]) -> String {
    if !unnamed(label) {
        return label.to_string();
    }

    let titled = || blocks.iter().filter(|b| !b.title.is_empty());
    titled()
        .find(|b| !b.records.is_empty())
        .or(titled().next())
        .map_or(label, |b| &b.title)
        .to_string()
}

impl MinimizedEntry {
    pub fn new(layer: &str, blocks: Vec<BlockEntry>, unseen_done: bool) -> Self {
        let status = Status::of(blocks.iter().flat_map(|b| &b.records));
        MinimizedEntry {
            layer_id: layer.into(),
            name: tab_name(UNNAMED, &blocks),
            notice: Notice::of(status, unseen_done, &blocks),
            blocks,
        }
    }
}

impl Notice {
    fn new(level: Level, text: &str) -> Self {
        Notice {
            level,
            text: text.into(),
        }
    }

    fn disconnected() -> Self {
        Notice::new(Level::Quiet, "Disconnected")
    }

    /// `None` for an idle tab where no program reports.
    pub fn of(status: Status, unseen_done: bool, blocks: &[BlockEntry]) -> Option<Self> {
        let notice = match status.state {
            State::Blocked => Notice::new(
                Level::NeedsUser,
                match status.kind {
                    Some(Kind::Permission) => "Needs approval",
                    Some(Kind::Question) => "Question",
                    Some(Kind::Auth) => "Needs sign-in",
                    None => "Needs input",
                },
            ),
            State::Error => Notice::new(Level::Error, "Error"),
            State::Working => Notice::new(Level::Working, "Working"),
            State::Done | State::Idle if unseen_done => Notice::new(Level::Done, "Done"),
            State::Done => Notice::new(Level::Quiet, "Done"),
            State::Idle => {
                if blocks.iter().all(|b| b.records.is_empty()) {
                    return None;
                }
                Notice::new(Level::Quiet, "Idle")
            }
        };
        Some(notice)
    }
}

#[cfg(test)]
pub(crate) mod tests;
