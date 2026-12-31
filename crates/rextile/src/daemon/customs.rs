//! The actions that servers' configuration files define, with `rex.action`.

use std::time::Duration;

use anyhow::{Context, Result};
use futures_util::future::join_all;
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::time::timeout;

use super::Daemon;
use super::client_actions::Ran;
use crate::actions::CustomAction;
use crate::model::LOCAL;
use rex_client::control::Control;
use rextile_ipc::RunAction;

/// How long a host may take to list its actions.
const PATIENCE: Duration = Duration::from_secs(2);
/// What the names of the actions of blocks have, and those of the configuration file don't.
const BLOCK_ACTION: char = '.';

/// What an action is told it was run from. Many queue what the client is to do only for this or a
/// key, and call `client.perform` otherwise.
#[derive(Clone, Copy)]
pub(super) enum Origin {
    Palette,
    Key,
}

impl Origin {
    fn name(self) -> &'static str {
        match self {
            Self::Palette => "palette",
            Self::Key => "key",
        }
    }
}

impl Daemon {
    /// Asks every host for its actions, apart from the daemon. One that doesn't answer in time is
    /// left out.
    pub(super) fn customs(&self) -> impl Future<Output = Vec<CustomAction>> + 'static {
        let hosts = self.hosts.hosts.iter();
        let own = hosts.filter(|(key, _)| !self.hosts.is_local(key));
        let asked = own.filter_map(|(key, host)| {
            let label = (key != LOCAL).then(|| self.name(key));
            Some(timeout(PATIENCE, listed(host.control.clone()?, label)))
        });
        let asked: Vec<_> = asked.collect();
        async {
            join_all(asked)
                .await
                .into_iter()
                .flatten()
                .flatten()
                .collect()
        }
    }

    /// Runs an action on the focused pane, if its server has that, apart from the daemon.
    pub(super) async fn running(
        &self,
        RunAction { name, host }: RunAction,
    ) -> Result<impl Future<Output = Result<Ran>> + 'static> {
        let host = match &host {
            None => LOCAL,
            Some(label) => {
                let found = self.hosts.find(label);
                found.with_context(|| format!("no host {label}"))?
            }
        };
        // Without one, it runs on nothing in particular.
        let focused = self.focused_block().await.ok();
        self.starting(host, (&name, Value::Null), Origin::Palette, focused)
    }

    /// Runs an action with its arguments on a pane, apart from the daemon. An action of the
    /// configured server's file reaches the panes of every host; another host's, only its own.
    pub(super) fn starting(
        &self,
        host: &str,
        (name, args): (&str, Value),
        origin: Origin,
        pane: Option<(String, String)>,
    ) -> Result<impl Future<Output = Result<Ran>> + use<>> {
        let holder = pane.as_ref().map(|(session, _)| self.host_of(session));
        let holder = holder.unwrap_or_else(|| host.to_string());
        // Rex runs a block's action only on the server that has the block.
        let host = match name.contains(BLOCK_ACTION) {
            true => &holder,
            false => host,
        };
        let away = |host| format!("{} is away", self.name(host));
        let runner = self.runner(host).with_context(|| away(host))?;

        let mut args = json!({"action": name, "args": args, "origin": origin.name()});
        if host == LOCAL {
            args["servers"] = json!(self.servers());
        }
        if host == LOCAL && holder != LOCAL {
            self.rex(&holder).with_context(|| away(&holder))?;
            args["server"] = json!(self.name(&holder));
        }
        let pane = pane.filter(|_| host == LOCAL || holder == host);
        if let Some((session, block)) = &pane {
            args["session_id"] = json!(session);
            args["block_id"] = json!(block);
        }
        let focused = self
            .focus
            .answered(pane.as_ref().map(|(session, _)| session.as_str()));
        let host = match &pane {
            Some(_) => holder,
            None => host.to_string(),
        };
        Ok(async move {
            focused.await;
            let reply = runner.run("client.action", args).await?;
            Ok(Ran { host, pane, reply })
        })
    }
}

async fn listed(control: Control, host: Option<String>) -> Vec<CustomAction> {
    #[derive(Deserialize)]
    struct Keymap {
        actions: Option<Vec<Listed>>,
    }
    #[derive(Deserialize)]
    struct Listed {
        name: String,
        title: String,
    }

    let configured = json!({"server_actions": "configured"});
    let Ok(keymap) = control.call::<Keymap>("client.keymap", configured).await else {
        return Vec::new();
    };
    let listed = keymap.actions.unwrap_or_default().into_iter();
    let customs = listed.map(|action| CustomAction {
        name: action.name,
        title: action.title,
        host: host.clone(),
    });
    customs.collect()
}
