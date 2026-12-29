//! The actions Rex has its clients perform, by the names that key bindings use too: those that an
//! action of a server's configuration file queues, and those another client asks for.

use anyhow::{Context, Result, bail, ensure};
use serde::Deserialize;
use serde_json::Value;
use tokio::net::unix::OwnedWriteHalf;

use super::Daemon;
use super::serve::answer;
use rex_client::control::unless_lost;
use rextile_pane::ipc::{Request, Side};

/// An action of the configuration file that ran, and who waits for it.
pub struct Finished {
    /// The key of the host it ran on.
    pub host: String,
    /// What `client.action` answered.
    pub reply: Value,
    pub client: OwnedWriteHalf,
}

/// What a client action does here.
#[derive(Debug, PartialEq)]
enum Deed {
    Select(Select),
    /// The same as a command of the CLI.
    Command(Request),
}

/// Show a session's tab: its active one, unless one is named.
#[derive(Debug, Deserialize, PartialEq)]
struct Select {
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
    fn of(name: &str, args: &Value) -> Result<Option<Self>> {
        let command = match name {
            "session.select" => return Ok(Some(Self::Select(read(name, args)?))),
            "session.undo_close" => Request::UndoClose,
            "pane.split" => Request::Split(side(&read::<Split>(name, args)?.direction)?),
            "pane.split.left" => Request::Split(Side::Left),
            "pane.split.right" => Request::Split(Side::Right),
            "pane.split.up" => Request::Split(Side::Up),
            "pane.split.down" => Request::Split(Side::Down),
            "pane.close" => Request::Close,
            "pane.zoom" => Request::Zoom,
            "pane.float" => Request::Float,
            _ => return Ok(None),
        };
        Ok(Some(Self::Command(command)))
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
    /// Perform what an action queued, then answer who ran it.
    pub(super) async fn finish(&mut self, finished: Finished) {
        let Finished {
            host,
            reply,
            mut client,
        } = finished;
        let done = self.perform_queued(&host, &reply).await;
        // Whoever ran it may be gone.
        let _ = answer(&mut client, done.map(|()| reply)).await;
    }

    /// Perform the client actions in a reply, in order, up to one that fails: the next may count
    /// on it.
    async fn perform_queued(&mut self, host: &str, reply: &Value) -> Result<()> {
        #[derive(Deserialize)]
        struct Reply {
            client_actions: Option<Vec<Queued>>,
        }
        #[derive(Deserialize)]
        struct Queued {
            action: String,
            #[serde(default)]
            args: Value,
        }

        let queued = Reply::deserialize(reply)?.client_actions;
        for Queued { action, args } in queued.unwrap_or_default() {
            match Deed::of(&action, &args)? {
                Some(Deed::Select(select)) => self.select(host, select).await?,
                Some(Deed::Command(request)) => drop(self.handle(request).await?),
                None => eprintln!("rextile: an action queued {action}, which rextile doesn't have"),
            }
        }
        Ok(())
    }

    /// Perform what a client asks for with `client.perform`.
    ///
    /// Only what changes nothing on Rex: when an action asks, Rex holds this connection's changes
    /// until that ends, and it waits for the answer.
    pub(super) async fn perform(&mut self, host: &str, name: &str, args: &Value) -> Result<()> {
        match Deed::of(name, args)? {
            Some(Deed::Select(select)) => self.select(host, select).await,
            Some(Deed::Command(_)) => bail!("rextile does {name} only for rex.client.queue"),
            None => bail!("rextile has no {name}"),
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
        let command = |request| Some(Deed::Command(request));
        let cases = [
            ("pane.split.left", command(Request::Split(Side::Left))),
            ("pane.split.right", command(Request::Split(Side::Right))),
            ("pane.split.up", command(Request::Split(Side::Up))),
            ("pane.split.down", command(Request::Split(Side::Down))),
            ("pane.close", command(Request::Close)),
            ("pane.zoom", command(Request::Zoom)),
            ("pane.float", command(Request::Float)),
            ("session.undo_close", command(Request::UndoClose)),
            ("client.sidebar.toggle", None),
        ];
        for (name, deed) in cases {
            assert_eq!(Deed::of(name, &Value::Null).unwrap(), deed, "{name}");
        }
    }

    #[test]
    fn a_split_goes_where_its_argument_says() {
        let split = |args| Deed::of("pane.split", &args);
        let down = Deed::Command(Request::Split(Side::Down));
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
