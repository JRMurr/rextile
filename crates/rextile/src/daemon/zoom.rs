//! Zooms a window as Rex did its block, and the other way around, as [`Accord`] tells.
//!
//! [`Accord`]: super::accord::Accord

use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};

use super::Daemon;
use super::accord::Zooming;
use super::change::{After, Outcome, Then};
use crate::model::class_block;
use crate::wm::Zoom;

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
        let (accord, view) = self.accord();
        for (tab, block) in accord.fills(view) {
            match self.fill(&tab, block.as_deref()).await {
                Ok(()) => self.accord.filled(tab, block),
                Err(err) => eprintln!("rextile: {err:#}"),
            }
        }
    }

    /// Have only the window of `block` fill a tab, or none.
    async fn fill(&self, tab: &str, block: Option<&str>) -> Result<()> {
        let view = self.view();
        let filling = view.filling(tab);
        if filling.as_deref() == block {
            return Ok(());
        }
        let (of, zoom) = match (block, &filling) {
            (Some(block), _) => (block, Zoom::In),
            (None, Some(filling)) => (filling.as_str(), Zoom::Out),
            (None, None) => return Ok(()),
        };
        let window = view.within(tab, of).context("its window is gone")?;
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
        Ok(focused.is_some_and(|block| self.view().within(tab, &block).is_some()))
    }

    /// Tell Rex which windows the user zoomed or restored.
    pub(super) async fn zoomed(&mut self) -> Result<()> {
        self.windows = self.wm.windows().await?;
        let (accord, view) = self.accord();
        for zooming in accord.zoomed_by_hand(view) {
            let Zooming {
                session,
                tab,
                block,
                zoom,
            } = zooming;
            self.send_waiting_focus(&session).await;
            let args = args(&session, &block, zoom);
            let after = After::ZoomByHand { tab, block };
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
