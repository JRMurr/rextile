//! What Rex is sent that changes a session, for a command or as the user changed the windows. Rex
//! may take long over it: it runs these one at a time, and an action among them. So the daemon goes
//! on, and takes in the outcome once Rex answers.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::pin::Pin;

use anyhow::{Context, Result};
use rex_client::control::unless_lost;
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::net::unix::OwnedWriteHalf;
use tokio::task::JoinSet;
use tokio::time::Instant;

use super::Daemon;
use super::arrange::{Rearranging, Relayed, Taken};
use super::client_actions::Queue;
use super::focus::Change;
use super::landing::MENU_CLOSES;
use super::serve::answer;
use crate::model::{Intent, workspace};

/// How a command went, or what it waits for.
pub(super) enum Outcome {
    Done(Value),
    /// Rex is yet to answer.
    Sent(Sent),
    /// Its session is yet to be as Rex has it after what it was sent before.
    Held(Held),
}

/// A command that goes by how its session is.
pub(super) struct Held {
    pub session: String,
    pub toggle: Toggle,
}

pub(super) enum Toggle {
    /// Of this block.
    Float(String),
    Zoom(String),
    Minimize(String),
    /// The layer minimized last in this tab, by workspace.
    Restore(String),
}

/// A change that Rex was sent.
pub(super) struct Sent {
    host: String,
    session: String,
    after: After,
    answer: Pin<Box<dyn Future<Output = Result<Value>> + Send>>,
}

/// What is to be done once Rex made a change, besides reading its session.
pub(super) enum After {
    Nothing,
    Split(Change),
    Close,
    /// How to tile the block again.
    Float(String, Option<Intent>),
    Tile(String),
    Minimize(String),
    /// Focus the block, if it has a window, once that is back.
    BringBack {
        layer: String,
        returning: Option<String>,
        reveal: Reveal,
    },
    NewTab(OnScreen),
    /// To another session, with the block that had the focus.
    Transfer {
        to: String,
        focused: Option<String>,
        reveal: Reveal,
    },
    UndoClose(OnScreen),
    /// The user moved or resized windows, and Rex is to follow.
    Relay(Relayed),
    Rearrange(Rearranging),
    /// The user zoomed a window of this tab, or restored it.
    ZoomByHand(String),
}

/// A tab to show, by workspace.
pub(super) struct Reveal {
    pub tab: String,
    pub was: OnScreen,
}

/// The tabs on screen as Rex was asked for something to show.
pub(super) struct OnScreen {
    tabs: BTreeSet<String>,
    since: Instant,
}

/// What follows once a command is over.
pub(super) enum Then {
    /// Tell who ran it.
    Answer(OwnedWriteHalf),
    /// Go on with what an action queued.
    Perform(Queue),
    /// Log it if this method failed.
    Log(&'static str),
}

pub(super) struct Done {
    host: String,
    session: String,
    after: After,
    answer: Result<Value>,
    then: Then,
}

/// A block closed and brought back, or a tab.
#[derive(Deserialize)]
struct Reopened {
    session_id: String,
    window_id: String,
}

#[derive(Deserialize)]
struct NewWindow {
    window_id: Option<String>,
}

/// The changes that Rex is yet to answer.
#[derive(Default)]
pub(super) struct Changes {
    sent: JoinSet<Done>,
    /// How many there are of each session.
    due: BTreeMap<String, usize>,
    /// What waits for those, the oldest first.
    held: VecDeque<(Held, Then)>,
    /// The blocks whose window the user dropped where Rex is yet to have them: they are to stay.
    pub(super) dropped: Vec<String>,
    /// The tabs in which the user zoomed or restored a window, by workspace, which Rex is yet to.
    pub(super) zoomed: Vec<String>,
    /// The tabs that the user laid out anew, by workspace, once for each change of it that Rex is
    /// yet to make. They aren't laid out by what Rex has until then.
    pub(super) laid_out: Vec<String>,
    pub(super) rearranging: Rearrangements,
}

/// Those that only the windows told of, which are compared with what Rex has.
#[derive(Default)]
pub(super) struct Rearrangements {
    /// How many changes Rex is yet to answer.
    pub due: usize,
    /// The user may have changed more since.
    pub again: bool,
}

/// Remove one of those equal to `item`.
pub(super) fn remove_one(from: &mut Vec<String>, item: &str) {
    if let Some(at) = from.iter().position(|i| i == item) {
        from.remove(at);
    }
}

impl Changes {
    /// The next that Rex answered; `None` if none is due.
    pub(super) async fn next(&mut self) -> Option<Done> {
        self.sent.join_next().await?.ok()
    }

    fn is_due(&self, session: &str) -> bool {
        self.due.contains_key(session)
    }

    fn answered(&mut self, session: &str) {
        let Some(due) = self.due.get_mut(session) else {
            return;
        };
        *due -= 1;
        if *due == 0 {
            self.due.remove(session);
        }
    }

    /// The oldest that waits for nothing by now.
    fn ready(&mut self) -> Option<(Held, Then)> {
        let ready = |(held, _): &(Held, Then)| !self.due.contains_key(&held.session);
        let at = self.held.iter().position(ready)?;
        self.held.remove(at)
    }
}

impl Daemon {
    /// Have Rex change a session. [`Self::follow_up`] takes it from there.
    pub(super) async fn send_change(
        &mut self,
        session: &str,
        method: &str,
        args: Value,
        after: After,
    ) -> Result<Outcome> {
        let host = self.host_of(session);
        self.send_to(host, session, method, args, after).await
    }

    /// The same, for a session that may be another than the change is to.
    pub(super) async fn send_to(
        &mut self,
        host: String,
        session: &str,
        method: &str,
        args: Value,
        after: After,
    ) -> Result<Outcome> {
        let answer = self.rex(&host)?.send(method, args).await?;
        Ok(Outcome::Sent(Sent {
            host,
            session: session.into(),
            after,
            answer: Box::pin(answer),
        }))
    }

    /// Run a command that goes by how its session is, or have it wait for that.
    pub(super) async fn toggle(&mut self, session: String, toggle: Toggle) -> Result<Outcome> {
        if self.changes.is_due(&session) {
            return Ok(Outcome::Held(Held { session, toggle }));
        }
        match toggle {
            Toggle::Float(block) => self.toggle_float((session, block)).await,
            Toggle::Zoom(block) => self.toggle_zoom((session, block)).await,
            Toggle::Minimize(block) => self.minimize((session, block)).await,
            Toggle::Restore(tab) => self.restore(&tab).await,
        }
    }

    pub(super) async fn on_screen(&self) -> Result<OnScreen> {
        Ok(OnScreen {
            tabs: self.wm.shown_tabs().await?,
            since: Instant::now(),
        })
    }

    /// Have a command followed up once it is over. Gives it back if it is.
    pub(super) fn follow_up(
        &mut self,
        outcome: Result<Outcome>,
        then: Then,
    ) -> Option<(Result<Value>, Then)> {
        let sent = match outcome {
            Ok(Outcome::Done(value)) => return Some((Ok(value), then)),
            Err(err) => return Some((Err(err), then)),
            Ok(Outcome::Held(held)) => {
                self.changes.held.push_back((held, then));
                return None;
            }
            Ok(Outcome::Sent(sent)) => sent,
        };

        *self.changes.due.entry(sent.session.clone()).or_default() += 1;
        self.changes.sent.spawn(async move {
            Done {
                host: sent.host,
                session: sent.session,
                after: sent.after,
                answer: sent.answer.await,
                then,
            }
        });
        None
    }

    /// Tell who ran a command how it went, or go on with the queue it is of.
    pub(super) async fn end(&mut self, made: Result<Value>, then: Then) {
        match then {
            // Whoever ran it may be gone.
            Then::Answer(mut client) => drop(answer(&mut client, made).await),
            Then::Perform(queue) => self.perform_queued(queue, made.map(drop)).await,
            Then::Log(method) => {
                if let Err(err) = made {
                    eprintln!("rextile: {method}: {err:#}");
                }
            }
        }
    }

    /// Take in what Rex answered, and run what waited for that.
    pub(super) async fn changed(&mut self, done: Done) {
        self.changes.answered(&done.session);
        let made = match done.after {
            After::Split(change) => {
                self.take_in_split(&done.host, &done.session, change, done.answer)
                    .await
            }
            After::Relay(relayed) => {
                let taken_in = self.relayed(relayed, Taken::of(&done.answer)).await;
                done.answer.and_then(|made| taken_in.map(|()| made))
            }
            After::Rearrange(rearranging) => {
                let taken_in = self
                    .rearranged_one(rearranging, Taken::of(&done.answer))
                    .await;
                done.answer.and_then(|made| taken_in.map(|()| made))
            }
            After::ZoomByHand(tab) => {
                remove_one(&mut self.changes.zoomed, &tab);
                // If Rex didn't take it, this undoes it.
                let taken_in = match &done.answer {
                    Ok(_) => self.take_in(&done.host, &done.session).await,
                    Err(_) => self.sync().await,
                };
                done.answer.and_then(|made| taken_in.map(|()| made))
            }
            after => {
                self.take_in_change(&done.host, &done.session, after, done.answer)
                    .await
            }
        };
        self.end(made, done.then).await;

        while let Some((held, then)) = self.changes.ready() {
            let outcome = self.toggle(held.session, held.toggle).await;
            if let Some((made, then)) = self.follow_up(outcome, then) {
                self.end(made, then).await;
            }
        }
    }

    async fn take_in_change(
        &mut self,
        host: &str,
        session: &str,
        after: After,
        answer: Result<Value>,
    ) -> Result<Value> {
        let answer = match (&after, answer) {
            (_, Ok(answer)) => answer,
            (After::Close, Err(err)) => {
                if let Some(at) = self.closed.iter().rposition(|h| h == host) {
                    self.closed.remove(at);
                }
                return Err(err);
            }
            (After::UndoClose(_), Err(err)) => return Err(err.context("the closed pane is gone")),
            (_, Err(err)) => return Err(err),
        };

        match after {
            After::Split(_) | After::Relay(_) | After::Rearrange(_) | After::ZoomByHand(_) => {
                unreachable!("taken in apart")
            }
            After::Nothing | After::Close => self.take_in(host, session).await?,
            After::Float(block, home) => {
                self.take_in(host, session).await?;
                self.floated.homes.extend(home.map(|home| (block, home)));
            }
            After::Tile(block) => {
                self.take_in(host, session).await?;
                self.floated.homes.remove(&block);
            }
            After::Minimize(layer) => {
                self.take_in(host, session).await?;
                self.floated.minimized.retain(|l| *l != layer);
                self.floated.minimized.push(layer);
            }
            After::BringBack {
                layer,
                returning,
                reveal,
            } => {
                self.floated.minimized.retain(|l| *l != layer);
                self.floated.returning = returning;
                return self.reveal(host, &[session], reveal).await;
            }
            After::NewTab(was) => {
                let created = NewWindow::deserialize(&answer)?.window_id;
                let created = created.context("session.new_window returned no window")?;
                let tab = workspace(session, &created);
                return self.reveal(host, &[session], Reveal { tab, was }).await;
            }
            After::Transfer {
                to,
                focused,
                reveal,
            } => {
                let home = reveal.tab.clone();
                let shown = self.reveal(host, &[session, &to], reveal).await?;
                if shown["shown"] == json!(true) {
                    self.refocus(&home, focused).await?;
                }
            }
            After::UndoClose(was) => {
                let reopened = Reopened::deserialize(&answer)?;
                let session = &reopened.session_id;
                let tab = workspace(session, &reopened.window_id);
                return self.reveal(host, &[session], Reveal { tab, was }).await;
            }
        }
        Ok(answer)
    }

    /// The new pane has the focus, unless the user focused another since asking for it.
    async fn take_in_split(
        &mut self,
        host: &str,
        session: &str,
        change: Change,
        answer: Result<Value>,
    ) -> Result<Value> {
        // First, or the focus would be compared with where Rex had it before.
        let read = self.refresh(host, session).await;
        let waiting = self.focus.answered(session, change);
        unless_lost(read)?;

        match waiting {
            Some(block) => self.tell_block(block).await?,
            // It superseded what the user focused before.
            None if answer.is_err() => self.tell_focus().await?,
            None => {}
        }
        self.sync().await?;
        answer
    }

    /// Take in changed sessions, and show a tab of one before its windows open, unless the user
    /// went to another since asking for it.
    async fn reveal(&mut self, host: &str, changed: &[&str], reveal: Reveal) -> Result<Value> {
        for session in changed {
            self.refresh(host, session).await?;
        }
        let Reveal { tab, was } = reveal;
        // Before, it may be a menu that closed.
        let late = was.since.elapsed() > MENU_CLOSES;
        if late && self.wm.shown_tabs().await? != was.tabs {
            self.sync().await?;
            return Ok(json!({"workspace": tab, "shown": false}));
        }
        self.show(tab).await
    }
}
