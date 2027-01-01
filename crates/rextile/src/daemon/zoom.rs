//! A block zoomed in Rex fills its tab here, and one the user has fill it is zoomed in Rex.

use std::collections::BTreeMap;

use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};

use super::Daemon;
use super::change::{After, Outcome, Then};
use crate::model::{Session, Window, block_class, class_block, workspace};
use crate::wm::{Placed, Zoom};

const METHOD: &str = "session.zoom_block";

fn args(session: &str, block: &str, zoom: Zoom) -> Value {
    json!({"session_id": session, "block_id": block, "zoom": zoom == Zoom::In})
}

impl Daemon {
    /// Zoom the windows whose blocks Rex zoomed, and restore those it restored.
    pub(super) async fn zoom(&mut self) {
        if !self.wm.zooms() {
            return;
        }

        let tabs = self.sessions.tabs();
        let wanted: BTreeMap<String, Option<String>> = tabs
            // A window that opens takes the focus, which ends a zoom.
            .filter(|(_, tab)| !tab.drawn().any(|b| self.spawning.contains_key(b)))
            .map(|(session, tab)| (workspace(&session.id, &tab.id), tab.zoomed.clone()))
            // So does the window focused in a tab that is shown.
            .filter(|(tab, _)| self.shown.contains(tab))
            // The user zoomed one there, which Rex is yet to.
            .filter(|(tab, _)| !self.accord.is_zoomed_by_hand(tab))
            .collect();
        let accord = &self.accord;
        self.zooms
            .retain(|tab, _| wanted.contains_key(tab) || accord.is_zoomed_by_hand(tab));

        for (tab, block) in wanted {
            if self.zooms.get(&tab) == Some(&block) {
                continue;
            }
            // Its program quit, or its window is on its way here.
            if block
                .as_ref()
                .is_some_and(|b| self.within(&tab, b).is_none())
            {
                self.zooms.remove(&tab);
                continue;
            }
            match self.fill(&tab, block.as_deref()).await {
                Ok(()) => drop(self.zooms.insert(tab, block)),
                Err(err) => eprintln!("rextile: {err:#}"),
            }
        }
    }

    /// Have only the window of `block` fill a tab, or none.
    async fn fill(&self, tab: &str, block: Option<&str>) -> Result<()> {
        let filling = self.filling(tab);
        if filling.as_deref() == block {
            return Ok(());
        }
        let (of, zoom) = match (block, &filling) {
            (Some(block), _) => (block, Zoom::In),
            (None, Some(filling)) => (filling.as_str(), Zoom::Out),
            (None, None) => return Ok(()),
        };
        let window = self.within(tab, of).context("its window is gone")?;
        if zoom == Zoom::In && self.has_focus(tab).await? {
            self.wm.give_focus(&window.address).await?;
        }
        self.wm.zoom(&window.address, zoom).await
    }

    /// Whether a pane of the tab has the focus.
    async fn has_focus(&self, tab: &str) -> Result<bool> {
        let focused = self
            .wm
            .focused()
            .await?
            .and_then(|window| class_block(&window.class));
        Ok(focused.is_some_and(|block| self.within(tab, &block).is_some()))
    }

    /// Whether a block that Rex zoomed is yet to fill its tab, and to take the focus there.
    pub(super) fn is_zooming(&self, session: &Session, tab: &Window) -> bool {
        let Some(block) = tab.zoomed.as_ref().filter(|_| self.wm.zooms()) else {
            return false;
        };
        let place = workspace(&session.id, &tab.id);
        let fills = self.zooms.get(&place).and_then(Option::as_ref) == Some(block);
        let comes = self.spawning.contains_key(block) || self.within(&place, block).is_some();
        !fills && comes
    }

    pub(super) fn within(&self, tab: &str, block: &str) -> Option<&Placed> {
        let class = block_class(block);
        let mut windows = self.windows.iter();
        windows.find(|w| w.class == class && w.hidden.as_deref() == Some(tab))
    }

    /// The block whose window fills a tab.
    fn filling(&self, tab: &str) -> Option<String> {
        let mut windows = self.windows.iter();
        let window = windows.find(|w| w.zoom == Zoom::In && w.hidden.as_deref() == Some(tab))?;
        class_block(&window.class)
    }

    /// Tell Rex which windows the user zoomed or restored.
    pub(super) async fn zoomed(&mut self) -> Result<()> {
        self.windows = self.wm.windows().await?;
        for (tab, agreed) in self.zooms.clone() {
            let filling = self.filling(&tab);
            if filling == agreed {
                continue;
            }
            // One whose window went away is zoomed still.
            let gone = |block: &String| self.within(&tab, block).is_none();
            if filling.is_none() && agreed.as_ref().is_some_and(gone) {
                self.zooms.remove(&tab);
                continue;
            }

            let zoom = match filling {
                Some(_) => Zoom::In,
                None => Zoom::Out,
            };
            let (Some(block), Some((session, window))) =
                (filling.clone().or(agreed), self.sessions.at(&tab))
            else {
                continue;
            };
            let (session, window) = (session.id.clone(), window.id.clone());
            // Rex focuses the block either way. One restored may have lost it to another here.
            match zoom {
                Zoom::In => self.accord.waive(&session),
                Zoom::Out => {
                    self.focus.follow(&window, block.clone());
                    self.accord.owed = true;
                }
            }
            // If Rex doesn't take it, the next sync undoes it.
            self.zooms.insert(tab.clone(), filling);
            let args = args(&session, &block, zoom);
            let after = After::ZoomByHand(tab);
            match self.send_change(&session, METHOD, args, after).await {
                Ok(sent) => drop(self.follow_up(Ok(sent), Then::Log(METHOD))),
                Err(err) => eprintln!("rextile: {METHOD}: {err:#}"),
            }
        }
        Ok(())
    }

    /// Zoom a session's block, or restore it if it is zoomed.
    pub(super) async fn toggle_zoom(
        &mut self,
        (session, block): (String, String),
    ) -> Result<Outcome> {
        ensure!(self.wm.zooms(), "zoom works on Hyprland only");
        let (_, tab) = self.sessions.holding(&block).context("its tab is gone")?;
        let zoom = match tab.zoomed.as_ref() == Some(&block) {
            true => Zoom::Out,
            false => Zoom::In,
        };
        let args = args(&session, &block, zoom);
        self.send_change(&session, METHOD, args, After::Nothing)
            .await
    }
}
