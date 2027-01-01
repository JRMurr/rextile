//! Where the focus lands in a tab that is shown, or gets new windows: on the block Rex has focused
//! there, unless the user picks another meanwhile.
//!
//! The window manager focuses one window as it shows a tab, and each that opens. A pane that gets
//! the focus in any other way is the user's pick.

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use anyhow::Result;
use tokio::time::Instant;

use super::Daemon;
use crate::model::{class_block, workspace};

/// How soon after a tab is shown a menu that closes can take the screen from it.
pub(super) const MENU_CLOSES: Duration = Duration::from_secs(1);

/// A tab shown before it had a window to focus, by workspace, until one gets the focus.
pub(super) struct Bare {
    tab: String,
    since: Instant,
}

/// The tabs whose focus is yet to land, by ID.
pub(super) type Landings = BTreeMap<String, Landing>;

#[derive(Default)]
pub(super) struct Landing {
    /// Blocks whose window the window manager focuses by itself, and hasn't yet.
    due: BTreeSet<String>,
    /// Those it focused.
    passed: BTreeSet<String>,
    /// The block the user focused since.
    pick: Option<String>,
}

/// What to do about a tab whose windows are there.
enum Land {
    /// Focus the window of this block.
    On(String),
    /// Rex's block can't be shown, or the focus is the user's.
    Stay,
    /// Rex's block is on its way here.
    Wait,
}

impl Daemon {
    /// The window of `block` is to open in a tab.
    pub(super) fn land_new(&mut self, tab: &str, block: &str) {
        let Some((_, tab)) = self.sessions.at(tab) else {
            return;
        };
        let landing = self.focus.landings.entry(tab.id.clone()).or_default();
        landing.due.insert(block.into());
    }

    /// Have the focus land on `block`, which the user picked, if its tab's is yet to.
    pub(super) fn pick(&mut self, block: &str) {
        let Some((_, tab)) = self.sessions.holding(block) else {
            return;
        };
        if let Some(landing) = self.focus.landings.get_mut(&tab.id) {
            landing.pick = Some(block.into());
        }
    }

    /// Show a tab, whose focus is to land then. One that has the focus keeps it as it is.
    pub(super) async fn show_landing(&mut self, tab: &str) -> Result<()> {
        let here = self.wm.focused().await?.and_then(|window| window.hidden);
        self.wm.show(tab).await?;
        if here.as_deref() == Some(tab) {
            return Ok(());
        }

        let Some((_, window)) = self.sessions.at(tab) else {
            return Ok(());
        };
        let id = window.id.clone();
        let focused = self.wm.focused().await?;
        let chosen = focused.filter(|window| window.hidden.as_deref() == Some(tab));
        let landing = self.focus.landings.entry(id).or_default();
        if let Some(block) = chosen.and_then(|window| class_block(&window.class)) {
            landing.due.remove(&block);
            landing.passed.insert(block.clone());
            self.focus.seen = Some(block);
        }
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

    /// Look where the focus is, once the window manager told that a window of `class` got it: that
    /// may be past, and sway passes over other windows when it nests a tab's anew.
    pub(super) async fn focused(&mut self, class: &str) -> Result<()> {
        let focused = self.wm.focused().await?;
        match focused.and_then(|window| class_block(&window.class)) {
            Some(block) => {
                self.notifier.clear(block.clone());
                self.see(block).await?;
            }
            None => self.focus.seen = None,
        }

        let told = class_block(class);
        let tab = told
            .as_deref()
            .and_then(|block| self.sessions.holding(block))
            .map(|(session, tab)| workspace(&session.id, &tab.id));
        self.bare.take_if(|bare| Some(&bare.tab) == tab.as_ref());

        for landing in self.focus.landings.values_mut() {
            landing
                .passed
                .extend(told.clone().filter(|block| landing.due.remove(block)));
        }
        Ok(())
    }

    /// A window was moved, maybe off the screen with the focus, which no event tells: once it has
    /// that again, that is news.
    pub(super) async fn look_again(&mut self) -> Result<()> {
        let focused = self.wm.focused().await?;
        let on = focused.and_then(|window| class_block(&window.class));
        self.focus.seen.take_if(|seen| on.as_ref() != Some(seen));
        Ok(())
    }

    /// Take in that `block` has the focus. Rex is told only of a change: it may have moved on
    /// since it heard of this one.
    async fn see(&mut self, block: String) -> Result<()> {
        if self.focus.seen.replace(block.clone()).as_ref() == Some(&block) {
            return Ok(());
        }
        let Some((_, tab)) = self.sessions.holding(&block) else {
            return Ok(());
        };
        let Some(landing) = self.focus.landings.get_mut(&tab.id) else {
            return self.tell_block(block).await;
        };

        if landing.due.remove(&block) {
            landing.passed.insert(block);
            return Ok(());
        }
        landing.pick = Some(block.clone());
        self.tell_block(block).await
    }

    /// Give the focus to Rex's block in each tab whose windows are there by now.
    pub(super) async fn land(&mut self) -> Result<()> {
        // A window that is dragged keeps it.
        if self.focus.landings.is_empty() || self.held.is_some() {
            return Ok(());
        }
        let focused = self.wm.focused().await?;
        let on = focused
            .as_ref()
            .and_then(|window| class_block(&window.class));
        if let Some(on) = &on {
            self.see(on.clone()).await?;
        }

        let mut landings = std::mem::take(&mut self.focus.landings);
        landings.retain(|tab, _| self.sessions.tab(tab).is_some());
        let opens = |tab: &String| {
            let (_, tab) = self.sessions.tab(tab).expect("retained");
            tab.drawn().any(|block| self.spawning.contains_key(block))
        };
        let (open, mut ready): (Landings, Landings) =
            landings.into_iter().partition(|(tab, _)| opens(tab));
        self.focus.landings = open;

        let place = focused.and_then(|window| window.hidden);
        let within = place.and_then(|at| self.sessions.at(&at));
        let Some(tab) = within.map(|(_, tab)| tab.id.clone()) else {
            return Ok(());
        };
        let (Some(landing), Some(on)) = (ready.remove(&tab), on) else {
            return Ok(());
        };

        match self.landing_place(&tab, &landing, &on) {
            Land::On(block) => {
                self.focus.follow(&tab, block.clone());
                if block != on {
                    self.give_focus(&block).await?;
                }
            }
            Land::Stay => {}
            Land::Wait => {
                self.focus.landings.insert(tab, landing);
                return Ok(());
            }
        }
        self.tell_focus().await
    }

    /// Where the focus goes in a tab, now `on` a block.
    fn landing_place(&self, tab: &str, landing: &Landing, on: &str) -> Land {
        if !landing.passed.contains(on) {
            return Land::Stay;
        }
        let Some((session, tab)) = self.sessions.tab(tab) else {
            return Land::Stay;
        };
        // Rex zoomed it after any focus it was sent, or it wouldn't be zoomed still.
        let zoomed = tab.zoomed.as_deref();
        let latest = || self.focus.latest(&self.accord, session, tab);
        let rexs = || zoomed.or_else(latest).map(str::to_string);
        let there = |block: &String| tab.drawn().any(|b| b == block);
        let Some(block) = landing.pick.clone().or_else(rexs).filter(there) else {
            return Land::Stay;
        };

        let place = workspace(&session.id, &tab.id);
        match self.window_of(&block) {
            Some(window) if window.hidden.as_ref() == Some(&place) => Land::On(block),
            Some(window) if window.hidden.is_some() => Land::Wait,
            _ => Land::Stay,
        }
    }
}
