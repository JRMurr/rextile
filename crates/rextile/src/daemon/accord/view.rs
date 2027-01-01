//! What the daemon knows of Rex and of the windows, for the rules to go by.

use std::collections::{BTreeMap, BTreeSet};

use crate::daemon::Spawn;
use crate::daemon::sessions::Sessions;
use crate::model::{block_class, class_block};
use crate::wm::{Placed, Wm, Zoom};

/// Whether the window manager can have a window fill its tab.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(in crate::daemon) enum Zooms {
    Can,
    Cannot,
}

#[derive(Clone, Copy)]
pub(in crate::daemon) struct View<'a> {
    /// As Rex last told.
    pub sessions: &'a Sessions,
    /// As of the last look.
    pub windows: &'a [Placed],
    /// The blocks whose window is to open.
    pub spawning: &'a BTreeMap<String, Spawn>,
    /// The tabs on screen, by workspace.
    pub shown: &'a BTreeSet<String>,
    pub zooms: Zooms,
}

impl<'a> View<'a> {
    pub fn new(
        sessions: &'a Sessions,
        windows: &'a [Placed],
        spawning: &'a BTreeMap<String, Spawn>,
        shown: &'a BTreeSet<String>,
        wm: &dyn Wm,
    ) -> Self {
        Self {
            sessions,
            windows,
            spawning,
            shown,
            zooms: match wm.zooms() {
                true => Zooms::Can,
                false => Zooms::Cannot,
            },
        }
    }

    pub fn window_of(&self, block: &str) -> Option<&'a Placed> {
        let class = block_class(block);
        self.windows.iter().find(|w| w.class == class)
    }

    /// The window of a block in this tab.
    pub fn within(&self, tab: &str, block: &str) -> Option<&'a Placed> {
        let class = block_class(block);
        let mut windows = self.windows.iter();
        windows.find(|w| w.class == class && w.hidden.as_deref() == Some(tab))
    }

    /// The block whose window fills a tab.
    pub fn filling(&self, tab: &str) -> Option<String> {
        let mut windows = self.windows.iter();
        let window = windows.find(|w| w.zoom == Zoom::In && w.hidden.as_deref() == Some(tab))?;
        class_block(&window.class)
    }
}
