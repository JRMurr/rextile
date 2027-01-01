//! Has Rex's focused block and the focused window follow each other, as [`Accord`] tells.
//!
//! [`Accord`]: super::accord::Accord

use anyhow::Result;
use rex_client::control::{lost, refused};
use serde::Deserialize;
use serde_json::{Value, json};

use super::Daemon;
use super::accord::{Answered, Focusing, Follow};
use super::change::{After, Then};
use crate::model::class_block;

const METHOD: &str = "session.focus_block";
const NOT_FOUND: &str = "not_found";

#[derive(Deserialize)]
struct Focused {
    #[serde(default)]
    revision: u64,
}

impl Daemon {
    /// The focused window's block.
    async fn focused_pane(&self) -> Result<Option<String>> {
        let focused = self.wm.focused().await?;
        Ok(focused.and_then(|window| class_block(&window.class)))
    }

    /// Have Rex focus the focused window's block. While its host is away, that waits until it is
    /// back.
    pub(super) async fn tell_focus(&mut self) -> Result<()> {
        let on = self.focused_pane().await?;
        let (accord, view) = self.accord();
        let focusing = accord.tell_focused(view, on);
        self.send_focus(focusing).await;
        Ok(())
    }

    pub(super) async fn tell_owed(&mut self) -> Result<()> {
        match self.accord.owes_focus() {
            true => self.tell_focus().await,
            false => Ok(()),
        }
    }

    pub(super) async fn send_focus(&mut self, focusing: Option<Focusing>) {
        let Some(focusing) = focusing else {
            return;
        };
        let session = focusing.session.clone();
        let args = json!({"session_id": session, "block_id": focusing.block});
        let after = After::Focus(focusing);
        // Without its host, it waits until that is back.
        if let Ok(sent) = self.send_change(&session, METHOD, args, after).await {
            self.follow_up(Ok(sent), Then::Log(METHOD));
        }
    }

    /// Send the focus that waits for an answer: what moves it otherwise is to come after.
    pub(super) async fn send_waiting_focus(&mut self, session: &str) {
        let (accord, view) = self.accord();
        let focusing = accord.waiting_focus(view, session);
        self.send_focus(focusing).await;
    }

    /// Take in Rex's answer, and what waited for it.
    pub(super) async fn focus_told(
        &mut self,
        answered: Answered,
        focusing: Focusing,
        answer: Result<Value>,
    ) -> Result<()> {
        // Another came after it, which Rex has answered by now or will.
        let Answered::Last(waiting) = answered else {
            return Ok(());
        };
        match answer.and_then(|answer| Ok(Focused::deserialize(answer)?)) {
            Ok(Focused { revision }) => self.accord.focused_in_rex(focusing, revision),
            // Its host went away, or the block did.
            Err(err) if lost(&err) || refused(&err, NOT_FOUND) => {}
            Err(err) => eprintln!("rextile: {METHOD}: {err:#}"),
        }

        if let Some(block) = waiting {
            self.tell_block(block).await;
        }
        self.tell_owed().await?;
        self.follow_focus().await?;
        // It may have waited for that.
        self.zoom().await;
        Ok(())
    }

    /// Have Rex focus `block`.
    pub(super) async fn tell_block(&mut self, block: String) {
        let (accord, view) = self.accord();
        let focusing = accord.tell(view, block);
        self.send_focus(focusing).await;
    }

    /// Where Rex moved the focus since, move it here too, if it is on the block Rex moved it from.
    pub(super) async fn follow_focus(&mut self) -> Result<()> {
        let (accord, view) = self.accord();
        let moves = accord.rex_moved_focus(view);
        if moves.is_empty() {
            return Ok(());
        }
        let Some(focused) = self.wm.focused().await? else {
            return Ok(());
        };
        let (accord, view) = self.accord();
        match accord.follow(view, moves, &focused) {
            Follow::To(block) => {
                self.give_focus(&block).await?;
                self.tell_focus().await
            }
            Follow::Stay(focusing) => {
                self.send_focus(focusing).await;
                Ok(())
            }
        }
    }

    /// Focus the window of a block, which hasn't got the focus.
    pub(super) async fn give_focus(&mut self, block: &str) -> Result<()> {
        let Some(window) = self.window_of(block) else {
            return Ok(());
        };
        let Some(tab) = &window.hidden else {
            return Ok(());
        };
        self.wm.focus_within(tab, &window.address).await?;
        self.accord.gave_focus(block);
        Ok(())
    }

    /// A window was moved, maybe off the screen with the focus, which no event tells.
    pub(super) async fn look_again(&mut self) -> Result<()> {
        let on = self.focused_pane().await?;
        let (accord, view) = self.accord();
        accord.moved(view, on.as_ref());
        Ok(())
    }

    /// Look where the focus is, once the window manager told that a window of `class` got it: that
    /// may be past, and sway passes over other windows when it nests a tab's anew.
    pub(super) async fn focused(&mut self, class: &str) -> Result<()> {
        match self.focused_pane().await? {
            Some(block) => {
                self.notifier.clear(block.clone());
                self.see(block).await;
            }
            None => self.accord.look_again(None),
        }

        let told = class_block(class);
        self.uncover(told.as_deref());
        self.accord.passed(told.as_ref());
        Ok(())
    }

    /// Take in that `block` has the focus.
    pub(super) async fn see(&mut self, block: String) {
        let (accord, view) = self.accord();
        let focusing = accord.see(view, block);
        self.send_focus(focusing).await;
    }
}
