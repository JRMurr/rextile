//! Windows of other programs in a Rex tab, sent there and back by hand. Rex isn't told of them.

use anyhow::{Context, Result, ensure};
use serde_json::Value;

use super::Daemon;
use crate::model::class_block;
use rextile_pane::ipc::{Native, Place, SendWindow};

impl Daemon {
    /// The focused window, if it isn't a pane, and where it may go.
    pub(super) async fn native(&self) -> Result<Native> {
        let window = self.wm.focused().await?.context("no focused window")?;
        ensure!(
            class_block(&window.class).is_none(),
            "the focused window is a Rex pane; move-tab moves its tab"
        );

        let tab_at = |name: &str| self.sessions.at(name).map(|(_, tab)| tab.id.clone());
        Ok(Native {
            window: window.address,
            class: window.class,
            tab: window.hidden.as_deref().and_then(tab_at),
            last: self.last.get().and_then(tab_at),
        })
    }

    /// Move a window that isn't a pane into a tab or out of it, and focus it there.
    pub(super) async fn send(&mut self, SendWindow { window, to }: SendWindow) -> Result<Value> {
        let windows = self.wm.windows().await?;
        let class = windows.iter().find(|w| w.address == window);
        let class = &class.context("the window is gone")?.class;
        ensure!(class_block(class).is_none(), "{window} is a Rex pane");

        let done = match to {
            Place::Tab(target) => {
                let tab = self.target(Some(&target))?;
                self.wm.move_to(&window, &tab).await?;
                self.show(tab).await?
            }
            Place::Out => {
                self.wm.release(&window).await?;
                Value::Null
            }
        };
        self.wm.give_focus(&window).await?;
        Ok(done)
    }
}
