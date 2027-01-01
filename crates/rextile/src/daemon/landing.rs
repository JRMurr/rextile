//! Shows a tab, and has the focus land there.

use std::time::Duration;

use anyhow::Result;
use tokio::time::Instant;

use super::Daemon;
use super::accord::Land;
use crate::model::{class_block, workspace};

/// How soon after a tab is shown a menu that closes can take the screen from it.
pub(super) const MENU_CLOSES: Duration = Duration::from_secs(1);

/// A tab shown before it had a window to focus, by workspace, until one gets the focus.
pub(super) struct Bare {
    tab: String,
    since: Instant,
}

impl Daemon {
    /// Show a tab, whose focus is to land then. One that has the focus keeps it as it is.
    pub(super) async fn show_landing(&mut self, tab: &str) -> Result<()> {
        let here = self.wm.focused().await?.and_then(|window| window.hidden);
        self.wm.show(tab).await?;
        if here.as_deref() == Some(tab) || self.sessions.at(tab).is_none() {
            return Ok(());
        }

        let focused = self.wm.focused().await?;
        let (accord, view) = self.accord();
        accord.shows(view, tab, focused.as_ref());
        Ok(())
    }

    /// Take note of a tab just shown, if it has no window yet.
    pub(super) fn note_bare(&mut self, tab: &str) {
        let has_window = self
            .windows
            .iter()
            .any(|w| w.hidden.as_deref() == Some(tab));
        self.bare = (!has_window).then(|| Bare {
            tab: tab.into(),
            since: Instant::now(),
        });
    }

    /// The window of `block` got the focus: its tab has one to keep it from here on.
    pub(super) fn uncover(&mut self, block: Option<&str>) {
        let tab = block
            .and_then(|block| self.sessions.holding(block))
            .map(|(session, tab)| workspace(&session.id, &tab.id));
        self.bare.take_if(|bare| Some(&bare.tab) == tab.as_ref());
    }

    /// Show a tab again that had no window to keep the focus: as a menu gives up the keyboard,
    /// Hyprland focuses the window from before, which shows that one's tab. Whether it did.
    pub(super) async fn show_bare_again(&mut self) -> Result<bool> {
        self.bare.take_if(|bare| bare.since.elapsed() > MENU_CLOSES);
        let covered = self.bare.as_ref().map(|bare| bare.tab.clone());
        let Some(tab) = covered.filter(|tab| !self.shown.contains(tab)) else {
            return Ok(false);
        };
        self.show_landing(&tab).await?;
        Ok(true)
    }

    /// Give the focus to Rex's block in each tab whose windows are there by now.
    pub(super) async fn land(&mut self) -> Result<()> {
        if !self.accord.is_landing() {
            return Ok(());
        }
        let focused = self.wm.focused().await?;
        let on = focused.as_ref().and_then(|w| class_block(&w.class));
        if let Some(on) = on {
            self.see(on).await;
        }

        let (accord, view) = self.accord();
        match accord.land(view, focused.as_ref()) {
            Land::On(block) => self.give_focus(&block).await?,
            Land::Stay => {}
            Land::Wait => return Ok(()),
        }
        self.tell_focus().await
    }
}
