//! Reads one host beside the daemon's loop, so that a slow one holds up nothing else. It takes
//! what the host's link signals in order, and tells the daemon what it read: events that come
//! during a read are told after it.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use anyhow::Result;
use futures_util::future::join_all;
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::mpsc;

use super::hosts::Listed;
use crate::model::Programs;
use crate::model::{LOCAL, Session, View};
use crate::status::Reports;
use rex_client::control::{Block, Control, lost, refused};
use rex_client::event::Event;
use rex_client::link::{Signal, Signals};

const SESSION_NOT_FOUND: &str = "session_not_found";

/// What a host's reader tells the daemon.
pub enum News {
    /// Connected, for the first time or again, and read anew.
    Up(Up),
    Down,
    /// Connecting failed, for a reason other than the last one given.
    Unreachable(String),
    /// A session is new or changed.
    Session(Read),
    /// A session ended, by ID.
    Ended(String),
    /// Something a block reports, as Rex's event gives it.
    Block(Value),
    /// Something Rex asks of this client, or no longer does, as its event gives it, and the
    /// connection to answer on.
    Asks(Control, Value),
    /// The configured server's `hosts.list`, new or changed.
    Hosts(Vec<Listed>),
}

pub struct Up {
    pub control: Control,
    /// What identifies the machine it runs on, if it says.
    pub machine: Option<String>,
    /// `None` if it refused to list them.
    pub sessions: Option<Sessions>,
    /// The configured server's `hosts.list`.
    pub hosts: Option<Vec<Listed>>,
}

/// All of a host's sessions.
#[derive(Default)]
pub struct Sessions {
    pub read: Vec<Read>,
    /// IDs of those it wouldn't let be read. They are read again at their next change.
    pub unread: Vec<String>,
}

/// A session as last read.
pub struct Read {
    pub session: Session,
    /// What the blocks that were asked about report.
    pub reports: BTreeMap<String, Reports>,
}

/// Where a reader's news go, tagged with its host's key.
pub type Told = mpsc::UnboundedSender<(String, News)>;

struct Reader {
    /// The host's key.
    host: String,
    programs: Arc<Programs>,
    control: Option<Control>,
    /// The sessions told, as they were then.
    held: BTreeMap<String, Session>,
    told: Told,
}

/// The daemon stopped following the host.
struct Unfollowed;

/// Tell what a link signals until either end closes.
pub async fn follow(host: String, programs: Arc<Programs>, mut signals: Signals, told: Told) {
    let mut reader = Reader {
        host,
        programs,
        control: None,
        held: BTreeMap::new(),
        told,
    };
    while let Some(signal) = signals.recv().await {
        if reader.signal(signal).await.is_err() {
            return;
        }
    }
}

impl Reader {
    fn tell(&self, news: News) -> Result<(), Unfollowed> {
        let news = (self.host.clone(), news);
        self.told.send(news).map_err(|_| Unfollowed)
    }

    async fn signal(&mut self, signal: Signal) -> Result<(), Unfollowed> {
        match signal {
            Signal::Up(control) => self.up(control).await,
            Signal::Down => {
                self.control = None;
                self.tell(News::Down)
            }
            Signal::Unreachable(reason) => self.tell(News::Unreachable(reason)),
            Signal::Event(event) => self.event(event).await,
        }
    }

    async fn up(&mut self, control: Control) -> Result<(), Unfollowed> {
        self.control = Some(control.clone());
        self.held.clear();

        match self.read_all(control).await {
            Ok(up) => self.tell(News::Up(up)),
            // Lost: a `Down` follows.
            Err(_) => Ok(()),
        }
    }

    /// Read all the host has. Fails only if the connection closed.
    async fn read_all(&mut self, control: Control) -> Result<Up> {
        let machine = self.unless_failed("its status", machine(&control).await)?;
        let sessions = match self.unless_failed("its sessions", attach(&control).await)? {
            Some(ids) => Some(self.sessions(&control, &ids).await?),
            None => None,
        };
        Ok(Up {
            hosts: self.listed(&control).await?,
            control,
            machine: machine.flatten(),
            sessions,
        })
    }

    async fn sessions(&mut self, control: &Control, ids: &[String]) -> Result<Sessions> {
        let known = BTreeSet::new();
        let reading = ids
            .iter()
            .map(|id| read(control, &self.host, &self.programs, id, &known));
        let mut sessions = Sessions::default();
        for (id, result) in ids.iter().zip(join_all(reading).await) {
            match self.unless_failed(id, result)? {
                Some(Some(read)) => sessions.read.push(read),
                // Ended since it was listed.
                Some(None) => {}
                None => sessions.unread.push(id.clone()),
            }
        }
        let held = sessions.read.iter().map(|r| &r.session);
        self.held = held.map(|s| (s.id.clone(), s.clone())).collect();
        Ok(sessions)
    }

    async fn event(&mut self, event: Value) -> Result<(), Unfollowed> {
        match Event::of(&event) {
            Event::HostsChanged => self.hosts().await,
            Event::SessionCreated(id) => self.session(id).await,
            Event::SessionDestroyed(id) => {
                self.held.remove(id);
                self.tell(News::Ended(id.into()))
            }
            Event::Block { .. } => self.tell(News::Block(event)),
            Event::Perform { .. }
            | Event::Call { .. }
            | Event::Asked { .. }
            | Event::AskedNoMore(_) => match self.control.clone() {
                Some(control) => self.tell(News::Asks(control, event)),
                None => Ok(()),
            },
            Event::ViewChanged { session, revision } => {
                let held = self.held.get(session).map(|s| s.revision);
                if held.is_some_and(|held| revision <= held) {
                    return Ok(());
                }
                self.session(session).await
            }
            _ => Ok(()),
        }
    }

    /// Read a session, and what blocks new to it report.
    async fn session(&mut self, id: &str) -> Result<(), Unfollowed> {
        let Some(control) = &self.control else {
            return Ok(());
        };
        let known = self.held.values().flat_map(Session::blocks).collect();
        let read = read(control, &self.host, &self.programs, id, &known).await;
        match self.unless_failed(id, read) {
            Ok(Some(Some(read))) => {
                self.held.insert(id.into(), read.session.clone());
                self.tell(News::Session(read))
            }
            Ok(Some(None)) => {
                self.held.remove(id);
                self.tell(News::Ended(id.into()))
            }
            Ok(None) | Err(_) => Ok(()),
        }
    }

    async fn hosts(&self) -> Result<(), Unfollowed> {
        let Some(control) = &self.control else {
            return Ok(());
        };
        match self.listed(control).await {
            Ok(Some(listed)) => self.tell(News::Hosts(listed)),
            Ok(None) | Err(_) => Ok(()),
        }
    }

    /// Read which hosts the configured server lists; other hosts' lists don't count.
    async fn listed(&self, control: &Control) -> Result<Option<Vec<Listed>>> {
        #[derive(Deserialize)]
        struct HostList {
            hosts: Option<Vec<Listed>>,
        }

        if self.host != LOCAL {
            return Ok(None);
        }
        let list = control.call::<HostList>("hosts.list", json!({})).await;
        let list = self.unless_failed("the list of hosts", list)?;
        Ok(list.map(|list| list.hosts.unwrap_or_default()))
    }

    /// Log a failed read and go on without it. Fails only if the connection closed: the link
    /// signals that next, and everything is read again once it is back.
    fn unless_failed<T>(&self, what: &str, read: Result<T>) -> Result<Option<T>> {
        match read {
            Ok(read) => Ok(Some(read)),
            Err(err) if lost(&err) => Err(err),
            Err(err) => {
                eprintln!("rextile: {}: reading {what}: {err:#}", self.host);
                Ok(None)
            }
        }
    }
}

async fn machine(control: &Control) -> Result<Option<String>> {
    #[derive(Deserialize)]
    struct Status {
        host_id: Option<String>,
    }
    let status: Status = control.call("server.status", json!({})).await?;
    Ok(status.host_id)
}

/// Start receiving every session's events. Gives the sessions' IDs.
async fn attach(control: &Control) -> Result<Vec<String>> {
    #[derive(Deserialize)]
    struct Attached {
        sessions: Option<Vec<Value>>,
    }
    let attached: Attached = control
        .call("session.attach_all", json!({"event_scope": "all"}))
        .await?;
    let sessions = attached.sessions.unwrap_or_default();
    let ids = sessions.iter().filter_map(|s| s["session_id"].as_str());
    Ok(ids.map(str::to_string).collect())
}

/// Read a session, and what its blocks report but for the `known` ones. `None` once it ended.
pub async fn read(
    control: &Control,
    host: &str,
    programs: &Programs,
    id: &str,
    known: &BTreeSet<&String>,
) -> Result<Option<Read>> {
    let view = control.call::<View>("session.view", json!({"session_id": id}));
    let view = match view.await {
        Ok(view) => view,
        Err(err) if refused(&err, SESSION_NOT_FOUND) => return Ok(None),
        Err(err) => return Err(err),
    };
    let session = Session {
        host: host.to_string(),
        ..Session::from_view(&view, programs)
    };

    let asked = session.blocks().filter(|b| !known.contains(b));
    let answers = asked.map(async |id| {
        let block = Block {
            session: session.id.clone(),
            id: id.clone(),
        };
        let answer = reports(control, &block).await;
        (block.id, answer)
    });
    let mut reports = BTreeMap::new();
    for (block, answer) in join_all(answers).await {
        match answer {
            Ok(answer) => {
                reports.insert(block, answer);
            }
            Err(err) if lost(&err) => return Err(err),
            Err(err) => eprintln!("rextile: {block}'s status: {err:#}"),
        }
    }
    Ok(Some(Read { session, reports }))
}

async fn reports(control: &Control, block: &Block) -> Result<Reports> {
    let title: Value = control.terminal(block, "title", json!({})).await?;
    let status: Value = control.terminal(block, "program_status", json!({})).await?;
    Ok(Reports::read(&title, &status))
}

#[cfg(test)]
mod tests {
    use tokio::time::timeout;

    use super::super::rig::{BLOCK, SESSION, one_session};
    use super::*;
    use crate::testing::{Answer, PATIENCE, fake_rex, scratch};
    use rex_client::Server;
    use rex_client::control::Role;

    const OTHER: &str = "session:other";

    fn two_sessions(method: &str, payload: &Value) -> Answer {
        match method {
            "session.attach_all" => Answer::Ok(json!({"sessions": [
                {"session_id": SESSION}, {"session_id": OTHER},
            ]})),
            _ => one_session(method, payload),
        }
    }

    /// What the configured server's reader tells of an `Up`, and then of `events`.
    async fn told(
        name: &str,
        handler: impl Fn(&str, &Value) -> Answer + Send + Sync + 'static,
        events: Vec<Value>,
    ) -> Vec<News> {
        let endpoint = fake_rex(&scratch(name), handler);
        let server = Server::parse(&endpoint);
        let (control, _events) = Control::subscribe(&server, Role::App).await.unwrap();
        let (link, signals) = mpsc::unbounded_channel();
        let events = events.into_iter().map(Signal::Event);
        for signal in std::iter::once(Signal::Up(control)).chain(events) {
            assert!(link.send(signal).is_ok());
        }
        drop(link);

        let (told, mut news) = mpsc::unbounded_channel();
        let reading = timeout(
            PATIENCE,
            follow(LOCAL.into(), Arc::default(), signals, told),
        )
        .await;
        reading.expect("the reader to finish");
        std::iter::from_fn(|| news.try_recv().ok().map(|(_, news)| news)).collect()
    }

    #[tokio::test]
    async fn events_during_a_read_are_told_after_it() {
        let event = json!({"type": "session_event", "payload": {
            "session_id": SESSION, "event": {"type": "block_event", "payload": {
                "block_id": BLOCK, "creator_name": "com.superlogical.terminal",
                "name": "title_changed", "payload": {"title": "vim"},
            }},
        }});
        let news = told("read-order", one_session, vec![event]).await;
        assert!(matches!(news.as_slice(), [News::Up(_), News::Block(_)]));
    }

    /// Told in part, the sessions left out would seem to have ended.
    #[tokio::test]
    async fn a_read_cut_short_tells_nothing() {
        let handler = |method: &str, payload: &Value| match method {
            "session.view" if payload["session_id"] == OTHER => Answer::HangUp,
            _ => two_sessions(method, payload),
        };
        assert!(told("read-cut", handler, vec![]).await.is_empty());
    }

    #[tokio::test]
    async fn a_session_that_cant_be_read_is_told_apart_from_one_that_ended() {
        for (code, unread) in [("internal", vec![OTHER]), (SESSION_NOT_FOUND, vec![])] {
            let handler = move |method: &str, payload: &Value| match method {
                "session.view" if payload["session_id"] == OTHER => Answer::Refuse(code),
                _ => two_sessions(method, payload),
            };
            let news = told(&format!("read-{code}"), handler, vec![]).await;
            let [News::Up(up)] = news.as_slice() else {
                panic!("expected one Up");
            };
            let sessions = up.sessions.as_ref().unwrap();
            assert_eq!(sessions.unread, unread, "{code}");
            assert_eq!(sessions.read.len(), 1, "{code}");
        }
    }

    /// Else the daemon would take itself to know every host before it hears of the others, and
    /// close their windows.
    #[tokio::test]
    async fn the_hosts_listed_come_with_the_first_read() {
        let news = told("read-hosts", one_session, vec![]).await;
        let [News::Up(up)] = news.as_slice() else {
            panic!("expected one Up");
        };
        assert_eq!(up.hosts, Some(vec![]));
    }
}
