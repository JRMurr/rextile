//! Rex's own key bindings, after a leader key: a window takes the next keys while the window
//! manager's binds are off.
//!
//! Those come back whatever happens: once the window is done or gone, once the focus is anywhere
//! else, and when a daemon starts, as the last one may have died. If this one does, the window
//! turns them on. Should both be gone, Escape does.

use std::time::Duration;

use anyhow::{Context, Result, bail, ensure};
use rex_client::control::refused;
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::io::{BufReader, Lines};
use tokio::net::unix::{OwnedReadHalf, OwnedWriteHalf};
use tokio::sync::{mpsc, oneshot};
use tokio::time::timeout;

use super::Daemon;
use super::client_actions::Deed;
use super::customs::Origin;
use super::serve::answer;
use super::split::Then;
use crate::model::{LOCAL, block_class};
use crate::wm::Binds;
use rextile_ipc::leader::{Binding, Chosen};
use rextile_ipc::operate::Task;

/// How long Rex may take to tell its bindings: later, the user has gone on.
const PATIENCE: Duration = Duration::from_secs(2);
/// The action of a key bound to a Lua function.
const FORWARD: &str = "client.key.forward";
const NOT_FOUND: &str = "not_found";

pub(super) struct Leader {
    waiting: Option<Waiting>,
    /// What the binds are to be. They may not be yet, if the window manager failed.
    binds: Binds,
    /// How many windows waited so far, which numbers the next.
    count: u64,
    /// Where they tell that they are done.
    led: mpsc::UnboundedSender<Led>,
}

/// The window that takes the keys.
struct Waiting {
    number: u64,
    block: String,
    /// Dropped to end it.
    _stop: oneshot::Sender<()>,
}

/// A window that waited is done.
pub(super) struct Led {
    number: u64,
    block: String,
    /// `None` if it hung up.
    chosen: Option<Chosen>,
    window: OwnedWriteHalf,
}

impl Leader {
    pub fn new(led: mpsc::UnboundedSender<Led>) -> Self {
        Self {
            waiting: None,
            // An earlier daemon may have left them so.
            binds: Binds::Off,
            count: 0,
            led,
        }
    }
}

impl Daemon {
    /// Gives the focused window Rex's bindings, apart from the daemon.
    pub(super) async fn leading(
        &self,
    ) -> Result<impl Future<Output = Result<()>> + 'static + use<>> {
        #[derive(Deserialize)]
        struct Keymap {
            bindings: Option<Vec<Binding>>,
        }

        let (_, block) = self.focused_block().await?;
        let window = self.operated.window(&block)?;
        let control = self.rex(LOCAL).context("Rex is away")?.clone();
        Ok(async move {
            let own = json!({"server_actions": "none"});
            let keymap = timeout(PATIENCE, control.call::<Keymap>("client.keymap", own));
            let keymap = keymap.await.context("Rex doesn't tell its bindings")??;
            let bindings = keymap.bindings.unwrap_or_default().into_iter();
            let bindings = bindings.filter(|binding| binding.mode.is_none()).collect();
            window
                .send(Task::Lead { bindings })
                .ok()
                .context("the window is gone")
        })
    }

    /// Turn the binds off for a window that takes the keys now.
    pub(super) async fn wait(
        &mut self,
        block: String,
        mut lines: Lines<BufReader<OwnedReadHalf>>,
        mut window: OwnedWriteHalf,
    ) -> Result<()> {
        if let Err(err) = self.turn_off(&block).await {
            self.end_wait().await;
            return answer(&mut window, Err(err)).await;
        }

        let (stop, stopped) = oneshot::channel();
        self.leader.count += 1;
        let number = self.leader.count;
        self.leader.waiting = Some(Waiting {
            number,
            block: block.clone(),
            _stop: stop,
        });
        let led = self.leader.led.clone();
        tokio::spawn(async move {
            let line = tokio::select! {
                line = lines.next_line() => line.ok().flatten(),
                _ = stopped => {
                    let _ = answer(&mut window, Ok(Value::Null)).await;
                    return;
                }
            };
            let _ = led.send(Led {
                number,
                block,
                chosen: line.and_then(|line| serde_json::from_str(&line).ok()),
                window,
            });
        });
        Ok(())
    }

    async fn turn_off(&mut self, block: &str) -> Result<()> {
        ensure!(self.is_focused(block).await?, "the focus is elsewhere");
        self.leader.binds = Binds::Off;
        self.wm.set_binds(Binds::Off).await
    }

    async fn is_focused(&self, block: &str) -> Result<bool> {
        let focused = self.wm.focused().await?;
        Ok(focused.is_some_and(|window| window.class == block_class(block)))
    }

    /// See that the binds are off only while the window that takes the keys has the focus. Someone
    /// else may have turned them on.
    pub(super) async fn check_binds(&mut self) {
        if self.leader.binds == Binds::On {
            return;
        }
        if let Some(waiting) = &self.leader.waiting
            && self.is_focused(&waiting.block).await.unwrap_or(false)
            && self.wm.binds().await.is_ok_and(|binds| binds == Binds::Off)
        {
            return;
        }
        self.end_wait().await;
    }

    /// Turn the binds on. If that fails, it is tried again with the next tick.
    async fn end_wait(&mut self) {
        self.leader.waiting = None;
        match self.turn_on().await {
            Ok(()) => self.leader.binds = Binds::On,
            Err(err) => eprintln!("rextile: turning your binds on again: {err:#}"),
        }
    }

    async fn turn_on(&self) -> Result<()> {
        match self.wm.binds().await? {
            // Maybe in another submap or mode, of the user's own.
            Binds::On => Ok(()),
            Binds::Off => self.wm.set_binds(Binds::On).await,
        }
    }

    /// Do what the user chose, and tell the window how that went.
    pub(super) async fn led(&mut self, led: Led) {
        let Led {
            number,
            block,
            chosen,
            mut window,
        } = led;
        let waiting = self.leader.waiting.as_ref();
        if waiting.is_some_and(|waiting| waiting.number == number) {
            self.end_wait().await;
        }
        let Some(chosen) = chosen else {
            return;
        };

        let Some((session, _)) = self.sessions.holding(&block) else {
            return;
        };
        let pane = (session.id.clone(), block);
        if chosen.action == FORWARD {
            let forwarding = self.forwarding(pane, chosen);
            tokio::spawn(async move {
                let done = async { forwarding?.await }.await;
                answer(&mut window, done).await
            });
            return;
        }

        let Chosen { action, args, .. } = chosen;
        match Deed::of(&action, &args) {
            Ok(Some(deed)) => {
                let done = match self.do_deed(deed, LOCAL, Some(&pane)).await {
                    Ok(Some(split)) => return self.await_split(split, Then::Answer(window)),
                    done => done.map(|_| Value::Null),
                };
                let _ = answer(&mut window, done).await;
            }
            Ok(None) => {
                let running = self.starting(LOCAL, (&action, args), Origin::Key, Some(pane));
                self.finish_later(window, async move {
                    let ran = running?.await;
                    ran.map_err(|err| match refused(&err, NOT_FOUND) {
                        true => err.context(format!("rextile doesn't have {action}")),
                        false => err,
                    })
                });
            }
            Err(err) => drop(answer(&mut window, Err(err)).await),
        }
    }

    /// Gives a key to the Lua functions bound to it, apart from the daemon.
    fn forwarding(
        &self,
        (session, block): (String, String),
        chosen: Chosen,
    ) -> Result<impl Future<Output = Result<Value>> + use<>> {
        if self.host_of(&session) != LOCAL {
            bail!("a key bound to a Lua function does nothing in another host's panes");
        }
        let control = self.rex(LOCAL).context("Rex is away")?.clone();
        let key = json!({
            "session_id": session,
            "block_id": block,
            "key": chosen.key,
            "prefix": chosen.prefix,
        });
        Ok(async move { control.call("client.key", key).await })
    }
}
