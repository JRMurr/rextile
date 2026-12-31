//! Moves made in the window manager, applied to Rex: it then sends the new tree.

use std::collections::VecDeque;

use anyhow::Result;
use rex_client::control::unless_lost;
use serde_json::{Value, json};

use super::Daemon;
use super::change::{After, Then, remove_one};
use crate::changes::changes;
use crate::model::{Direction, Half, Intent, Tree, block_class, workspace};
use crate::wm::{Placed, Rearranged};

pub(super) const BEFORE: &str = "before";
pub(super) const AFTER: &str = "after";

pub(super) fn direction_name(direction: Direction) -> &'static str {
    match direction {
        Direction::Horizontal => "horizontal",
        Direction::Vertical => "vertical",
    }
}

/// The Rex method that makes a change, and its arguments.
pub(super) fn request(intent: &Intent, session: &str) -> (&'static str, Value) {
    match intent {
        Intent::Swap { block, other } => (
            "session.swap_blocks",
            json!({"session_id": session, "block_id": block, "other_block_id": other}),
        ),
        Intent::Resize {
            direction,
            before,
            after,
            ratio,
        } => (
            "session.resize_pane",
            json!({"session_id": session, "direction": direction_name(*direction),
                   "before_block_id": before, "after_block_id": after, "ratio": ratio}),
        ),
        Intent::Move {
            block,
            anchor,
            direction,
            half,
            ratio,
        } => {
            let mut args = json!({"session_id": session, "block_id": block,
                   "anchor_block_id": anchor, "direction": direction_name(*direction),
                   "side": match half { Half::Before => BEFORE, Half::After => AFTER }});
            if let Some(ratio) = ratio {
                args["ratio"] = json!(ratio);
            }
            ("session.move_block", args)
        }
    }
}

/// How the user made a change.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Manner {
    InPlace,
    /// By dropping a window, maybe in another tab.
    Dropped,
}

/// Whether Rex took a change.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Taken {
    Yes,
    No,
}

impl Taken {
    pub(super) fn of<T>(answer: &Result<T>) -> Self {
        match answer {
            Ok(_) => Self::Yes,
            Err(_) => Self::No,
        }
    }
}

/// A change that the user made in the window manager, of a block in this tab of Rex's.
pub(super) struct Relayed {
    tab: String,
    intent: Intent,
    manner: Manner,
}

/// A tab that the user laid out anew.
#[derive(Clone)]
pub(super) struct Rearranging {
    host: String,
    session: String,
    tab: String,
    now: Tree,
    /// What Rex is yet to be sent for that: each may count on the one before it.
    left: VecDeque<Intent>,
}

impl Daemon {
    /// Read what the user changed where the window manager doesn't tell it, and have Rex follow.
    pub(super) async fn rearranged(&mut self) -> Result<()> {
        // What it would be compared with is yet to change.
        if self.changes.rearranging.due > 0 {
            self.changes.rearranging.again = true;
            return Ok(());
        }
        for Rearranged { tab, was, now } in self.wm.rearranged().await? {
            let Some((session, window)) = self.sessions.at(&tab) else {
                continue;
            };
            let Some(rex) = &window.tree else {
                continue;
            };
            let rearranging = Rearranging {
                left: changes(rex, &was, &now).into(),
                host: session.host.clone(),
                session: session.id.clone(),
                tab,
                now,
            };
            self.rearrange(rearranging).await?;
        }
        Ok(())
    }

    /// Send Rex the next change that a new layout takes, if any is left.
    async fn rearrange(&mut self, mut rearranging: Rearranging) -> Result<()> {
        let Some(intent) = rearranging.left.pop_front() else {
            return self.laid_out(rearranging).await;
        };
        let (method, args) = request(&intent, &rearranging.session);
        let session = rearranging.session.clone();
        let after = After::Rearrange(rearranging.clone());
        match self.send_change(&session, method, args, after).await {
            Ok(sent) => {
                self.changes.rearranging.due += 1;
                self.changes.laid_out.push(rearranging.tab);
                self.follow_up(Ok(sent), Then::Log(method));
                Ok(())
            }
            Err(err) => {
                eprintln!("rextile: {method}: {err:#}");
                self.lay_out_again(&rearranging.tab).await;
                self.laid_out(rearranging).await
            }
        }
    }

    /// Rex answered one change of a new layout.
    pub(super) async fn rearranged_one(
        &mut self,
        rearranging: Rearranging,
        taken: Taken,
    ) -> Result<()> {
        self.changes.rearranging.due -= 1;
        remove_one(&mut self.changes.laid_out, &rearranging.tab);
        let done = match taken {
            Taken::Yes => self.rearrange(rearranging).await,
            Taken::No => {
                self.lay_out_again(&rearranging.tab).await;
                self.laid_out(rearranging).await
            }
        };

        let rearrangements = &mut self.changes.rearranging;
        if rearrangements.due == 0 && std::mem::take(&mut rearrangements.again) {
            self.rearranged().await?;
        }
        done
    }

    /// Rex was sent all that a new layout takes, or refused some.
    async fn laid_out(&mut self, rearranging: Rearranging) -> Result<()> {
        let Rearranging {
            host,
            session,
            tab,
            now,
            ..
        } = rearranging;
        self.refresh(&host, &session).await?;
        // Laid out so already, unless Rex made something else of it. The user may be moving on:
        // sizing the windows again would fight them.
        if self.trees().get(&tab) == Some(&Some(now.clone())) {
            self.pushed.insert(tab, Some(now));
        }
        self.push().await;
        Ok(())
    }

    /// Undo a change that Rex didn't take: the windows were moved at once.
    async fn lay_out_again(&mut self, tab: &str) {
        self.pushed.remove(tab);
        self.push().await;
    }

    /// Put a window back in its tab, wherever it is.
    pub(super) async fn send_home(&mut self, block: &str) -> Result<()> {
        let Some((session, tab)) = self.sessions.holding(block) else {
            return Ok(());
        };
        let home = workspace(&session.id, &tab.id);
        let windows = self.wm.windows().await?;
        let class = block_class(block);
        let away = |w: &&Placed| w.class == class && w.hidden.as_ref() != Some(&home);
        match windows.iter().find(away) {
            Some(window) => {
                self.wm.move_to(&window.address, &home).await?;
                self.look_again().await
            }
            None => Ok(()),
        }
    }

    /// Read the session that a change was for.
    pub(super) async fn reread(&mut self, intent: &Intent) -> Result<()> {
        let Some((session, _)) = self.sessions.holding(intent.blocks()[0]) else {
            return Ok(());
        };
        let (host, session) = (session.host.clone(), session.id.clone());
        self.refresh(&host, &session).await
    }

    /// Have Rex make a change that the user made in the window manager.
    pub(super) async fn relay(&mut self, intent: Intent, manner: Manner) -> Result<()> {
        let block = intent.blocks()[0].to_string();
        if manner == Manner::Dropped {
            self.changes.dropped.push(block.clone());
        }
        let Some((session, tab)) = self.sessions.holding(&block) else {
            return self.settle(&intent, manner).await;
        };

        let (method, args) = request(&intent, &session.id);
        let (session, tab) = (session.id.clone(), workspace(&session.id, &tab.id));
        let relayed = || Relayed {
            tab: tab.clone(),
            intent: intent.clone(),
            manner,
        };
        let after = After::Relay(relayed());
        match self.send_change(&session, method, args, after).await {
            Ok(sent) => {
                self.changes.laid_out.push(tab);
                self.follow_up(Ok(sent), Then::Log(method));
                Ok(())
            }
            Err(err) => {
                eprintln!("rextile: {method}: {err:#}");
                self.undo_relayed(relayed()).await
            }
        }
    }

    /// Rex answered a change that the user made in the window manager. It sends the new tree by
    /// itself, maybe before this.
    pub(super) async fn relayed(&mut self, relayed: Relayed, taken: Taken) -> Result<()> {
        remove_one(&mut self.changes.laid_out, &relayed.tab);
        if taken == Taken::No {
            return self.undo_relayed(relayed).await;
        }
        self.push().await;
        self.settle(&relayed.intent, relayed.manner).await
    }

    async fn undo_relayed(&mut self, relayed: Relayed) -> Result<()> {
        self.lay_out_again(&relayed.tab).await;
        self.settle(&relayed.intent, relayed.manner).await
    }

    /// Have a window that was dropped go where Rex has its block: another tab by now, or its own if
    /// Rex didn't take it.
    async fn settle(&mut self, intent: &Intent, manner: Manner) -> Result<()> {
        if manner == Manner::InPlace {
            return Ok(());
        }
        remove_one(&mut self.changes.dropped, intent.blocks()[0]);
        unless_lost(self.reread(intent).await)?;
        self.focus.owe();
        self.sync().await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rex_requests() {
        let resize = Intent::Resize {
            direction: Direction::Vertical,
            before: "block:b".into(),
            after: "block:c".into(),
            ratio: 0.25,
        };
        assert_eq!(
            request(&resize, "session:s"),
            (
                "session.resize_pane",
                json!({"session_id": "session:s", "direction": "vertical",
                       "before_block_id": "block:b", "after_block_id": "block:c", "ratio": 0.25})
            )
        );

        let moved = Intent::Move {
            block: "block:c".into(),
            anchor: "block:a".into(),
            direction: Direction::Horizontal,
            half: Half::After,
            ratio: Some(0.25),
        };
        assert_eq!(
            request(&moved, "session:s"),
            (
                "session.move_block",
                json!({"session_id": "session:s", "block_id": "block:c", "anchor_block_id": "block:a",
                       "direction": "horizontal", "side": "after", "ratio": 0.25})
            )
        );

        let swap = Intent::Swap {
            block: "block:a".into(),
            other: "block:b".into(),
        };
        assert_eq!(
            request(&swap, "session:s"),
            (
                "session.swap_blocks",
                json!({"session_id": "session:s", "block_id": "block:a", "other_block_id": "block:b"})
            )
        );
    }
}
