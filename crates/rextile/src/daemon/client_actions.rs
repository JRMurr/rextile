//! The actions Rex has its clients perform, by the names that key bindings use too: those that an
//! action of a server's configuration file queues, and those another client asks for.

use std::collections::VecDeque;

use anyhow::{Context, Result, bail, ensure};
use serde::Deserialize;
use serde_json::Value;
use tokio::net::unix::OwnedWriteHalf;

use super::Daemon;
use super::change::{Outcome, Then, Toggle};
use super::serve::answer;
use rex_client::control::unless_lost;
use rextile_ipc::copying::Operation;
use rextile_ipc::operate::{Task, operation};
use rextile_ipc::{Request, Side};

/// What the names of copy mode's actions start with.
const COPY_MODE: &str = "pane.copy_mode.";

/// An action of the configuration file that ran.
pub struct Ran {
    /// The key of the host its calls went to, unless it named another.
    pub host: String,
    /// The session and block it ran on, if any.
    pub pane: Option<(String, String)>,
    /// What `client.action` answered.
    pub reply: Value,
}

/// An action that ran, and who waits for it.
pub struct Finished {
    pub ran: Ran,
    pub client: OwnedWriteHalf,
}

/// What an action queued that is yet to be performed, and who waits for that.
pub(super) struct Queue {
    ran: Ran,
    left: VecDeque<Queued>,
    /// The name of the one performed last.
    last: String,
    client: OwnedWriteHalf,
}

#[derive(Deserialize)]
struct Queued {
    action: String,
    #[serde(default)]
    args: Value,
}

/// What a client action does here.
#[derive(Debug, PartialEq)]
pub(super) enum Deed {
    Select(Select),
    /// Something to the pane that the action ran on.
    Pane(PaneDeed),
    /// The same as a command of the CLI.
    Command(Request),
}

#[derive(Debug, PartialEq)]
pub(super) enum PaneDeed {
    Split(Side),
    Close,
    Zoom,
    Float,
    /// A step of its window's copy mode.
    Copying(Operation),
}

/// Show a session's tab: its active one, unless one is named.
#[derive(Debug, Deserialize, PartialEq)]
pub(super) struct Select {
    session_id: String,
    window_id: Option<String>,
}

#[derive(Deserialize)]
struct Split {
    direction: String,
}

impl Deed {
    /// What the client action `name` does, with its arguments as Rex documents them. `None` if
    /// rextile doesn't have it.
    pub(super) fn of(name: &str, args: &Value) -> Result<Option<Self>> {
        let pane = match name {
            "session.select" => return Ok(Some(Self::Select(read(name, args)?))),
            "session.undo_close" => return Ok(Some(Self::Command(Request::UndoClose))),
            "pane.split" => PaneDeed::Split(side(&read::<Split>(name, args)?.direction)?),
            "pane.split.left" => PaneDeed::Split(Side::Left),
            "pane.split.right" => PaneDeed::Split(Side::Right),
            "pane.split.up" => PaneDeed::Split(Side::Up),
            "pane.split.down" => PaneDeed::Split(Side::Down),
            "pane.close" => PaneDeed::Close,
            "pane.zoom" => PaneDeed::Zoom,
            "pane.float" => PaneDeed::Float,
            "pane.copy" => PaneDeed::Copying(Operation::Copy),
            _ => match name.strip_prefix(COPY_MODE) {
                Some(step) => PaneDeed::Copying(operation(step, args)?),
                None => return Ok(None),
            },
        };
        Ok(Some(Self::Pane(pane)))
    }
}

fn read<'a, T: Deserialize<'a>>(name: &str, args: &'a Value) -> Result<T> {
    T::deserialize(args).with_context(|| format!("the arguments of {name}"))
}

fn side(direction: &str) -> Result<Side> {
    Ok(match direction {
        "left" => Side::Left,
        "right" => Side::Right,
        "up" => Side::Up,
        "down" => Side::Down,
        _ => bail!("rextile can't split {direction}"),
    })
}

impl Daemon {
    /// Perform what an action queued once it ran, and answer who ran it. The daemon goes on
    /// meanwhile: an action can wait on the user.
    pub(super) fn finish_later(
        &self,
        mut client: OwnedWriteHalf,
        running: impl Future<Output = Result<Ran>> + Send + 'static,
    ) {
        let finished = self.finished.clone();
        tokio::spawn(async move {
            match running.await {
                Ok(ran) => drop(finished.send(Finished { ran, client })),
                Err(err) => drop(answer(&mut client, Err(err)).await),
            }
        });
    }

    /// Perform what an action queued, then answer who ran it.
    pub(super) async fn finish(&mut self, finished: Finished) {
        #[derive(Deserialize)]
        struct Reply {
            client_actions: Option<VecDeque<Queued>>,
        }

        let Finished { ran, mut client } = finished;
        let left = match Reply::deserialize(&ran.reply) {
            Ok(reply) => reply.client_actions.unwrap_or_default(),
            Err(err) => return drop(answer(&mut client, Err(err.into())).await),
        };
        let queue = Queue {
            ran,
            left,
            last: String::new(),
            client,
        };
        self.perform_queued(queue, Ok(())).await;
    }

    /// Perform what is left of a queue, in order, up to one that fails: the next may count on it.
    /// `done` is how the last went.
    pub(super) async fn perform_queued(&mut self, mut queue: Queue, mut done: Result<()>) {
        while done.is_ok()
            && let Some(Queued { action, args }) = queue.left.pop_front()
        {
            queue.last = action;
            let ran = &queue.ran;
            done = match Deed::of(&queue.last, &args) {
                Ok(Some(deed)) => match self.do_deed(deed, &ran.host, ran.pane.as_ref()).await {
                    Ok(Outcome::Done(_)) => Ok(()),
                    Err(err) => Err(err),
                    later => return drop(self.follow_up(later, Then::Perform(queue))),
                },
                Ok(None) => {
                    let action = &queue.last;
                    eprintln!("rextile: an action queued {action}, which rextile doesn't have");
                    Ok(())
                }
                Err(err) => Err(err),
            };
        }

        let done = done.with_context(|| queue.last);
        // Whoever ran it may be gone.
        let _ = answer(&mut queue.client, done.map(|()| queue.ran.reply)).await;
    }

    pub(super) async fn do_deed(
        &mut self,
        deed: Deed,
        host: &str,
        pane: Option<&(String, String)>,
    ) -> Result<Outcome> {
        match deed {
            Deed::Select(select) => {
                self.select(host, select).await?;
                Ok(Outcome::Done(Value::Null))
            }
            Deed::Pane(deed) => self.act_on(pane.context("it ran on no pane")?, deed).await,
            Deed::Command(request) => self.handle(request).await,
        }
    }

    /// Perform what a client asks for with `client.perform`.
    ///
    /// Only what changes nothing on Rex: when an action asks, Rex holds this connection's changes
    /// until that ends, and it waits for the answer.
    pub(super) async fn perform(&mut self, host: &str, name: &str, args: &Value) -> Result<()> {
        match Deed::of(name, args)? {
            Some(Deed::Select(select)) => self.select(host, select).await,
            Some(Deed::Pane(_) | Deed::Command(_)) => {
                bail!("rextile does {name} only for rex.client.queue")
            }
            None => bail!("rextile has no {name}"),
        }
    }

    /// Do something to the pane an action ran on, wherever the focus is by now.
    async fn act_on(
        &mut self,
        (session, block): &(String, String),
        deed: PaneDeed,
    ) -> Result<Outcome> {
        // The action may have changed or closed it.
        let host = self.host_of(session);
        unless_lost(self.refresh(&host, session).await)?;
        let (session, _) = self
            .sessions
            .holding(block)
            .with_context(|| format!("the pane the action ran on is gone: {block}"))?;

        let (session, block) = (session.id.clone(), block.clone());
        match deed {
            PaneDeed::Split(side) => self.split((session, block), side).await,
            PaneDeed::Close => self.close((session, block)).await,
            PaneDeed::Zoom => self.toggle(session, Toggle::Zoom(block)).await,
            PaneDeed::Float => self.toggle(session, Toggle::Float(block)).await,
            PaneDeed::Copying(step) => {
                self.operated.send(&block, Task::Copying(step))?;
                Ok(Outcome::Done(Value::Null))
            }
        }
    }

    /// Show a session's tab. One not known yet is on `host`.
    async fn select(&mut self, host: &str, select: Select) -> Result<()> {
        let Select {
            session_id: id,
            window_id: tab,
        } = select;
        let host = match self.sessions.get(&id) {
            Some(session) => session.host.clone(),
            None => host.to_string(),
        };
        // It may be newer than what the host's reader told.
        unless_lost(self.refresh(&host, &id).await)?;

        let session = self
            .sessions
            .get(&id)
            .with_context(|| format!("no session {id}"))?;
        if let Some(tab) = &tab {
            let holds = session.windows.iter().any(|w| w.id == *tab);
            ensure!(holds, "{id} has no tab {tab}");
        }
        let target = self.target(Some(tab.as_ref().unwrap_or(&id)))?;
        self.show(target).await.map(drop)
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn names_what_rextile_does_already() {
        let pane = |deed| Some(Deed::Pane(deed));
        let cases = [
            ("pane.split.left", pane(PaneDeed::Split(Side::Left))),
            ("pane.split.right", pane(PaneDeed::Split(Side::Right))),
            ("pane.split.up", pane(PaneDeed::Split(Side::Up))),
            ("pane.split.down", pane(PaneDeed::Split(Side::Down))),
            ("pane.close", pane(PaneDeed::Close)),
            ("pane.zoom", pane(PaneDeed::Zoom)),
            ("pane.float", pane(PaneDeed::Float)),
            ("pane.copy", pane(PaneDeed::Copying(Operation::Copy))),
            (
                "pane.copy_mode.yank",
                pane(PaneDeed::Copying(Operation::Yank)),
            ),
            (
                "session.undo_close",
                Some(Deed::Command(Request::UndoClose)),
            ),
            ("client.sidebar.toggle", None),
        ];
        for (name, deed) in cases {
            assert_eq!(Deed::of(name, &Value::Null).unwrap(), deed, "{name}");
        }
    }

    #[test]
    fn a_split_goes_where_its_argument_says() {
        let split = |args| Deed::of("pane.split", &args);
        let down = Deed::Pane(PaneDeed::Split(Side::Down));
        assert_eq!(split(json!({"direction": "down"})).unwrap(), Some(down));
        assert!(split(json!({"direction": "auto"})).is_err());
        assert!(split(Value::Null).is_err());
    }

    #[test]
    fn a_session_is_selected_by_id() {
        let select = |args| Deed::of("session.select", &args);
        let session = Deed::Select(Select {
            session_id: "session:1".into(),
            window_id: None,
        });
        let args = json!({"session_id": "session:1"});
        assert_eq!(select(args).unwrap(), Some(session));
        assert!(select(json!({"window_id": "window:1"})).is_err());
    }
}
