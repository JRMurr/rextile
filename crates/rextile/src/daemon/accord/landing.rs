//! Where the focus lands in a tab that is shown, or gets new windows: on the block Rex has focused
//! there, unless the user picks another meanwhile.
//!
//! The window manager focuses one window as it shows a tab, and each that opens. A pane that gets
//! the focus in any other way is the user's pick.

use std::collections::{BTreeMap, BTreeSet};

use super::{Accord, Focusing, View};
use crate::model::{class_block, workspace};
use crate::wm::Placed;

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

#[cfg(test)]
impl Landing {
    pub(super) fn is_due(&self, block: &str) -> bool {
        self.due.contains(block)
    }
}

/// What to do about a tab whose windows are there.
#[derive(Debug, PartialEq)]
pub(in crate::daemon) enum Land {
    /// Focus the window of this block.
    On(String),
    /// It has the focus already, Rex's block can't be shown, or the focus is the user's.
    Stay,
    /// Rex's block is on its way here, or nothing is to land.
    Wait,
}

impl Accord {
    /// The window of `block` is to open in a tab.
    pub(in crate::daemon) fn opens(&mut self, view: View, tab: &str, block: &str) {
        let Some((_, tab)) = view.sessions.at(tab) else {
            return;
        };
        let landing = self.focus.landings.entry(tab.id.clone()).or_default();
        landing.due.insert(block.into());
    }

    /// Have the focus land on `block`, which the user picked, if its tab's is yet to.
    pub(in crate::daemon) fn pick(&mut self, view: View, block: &str) {
        let Some((_, tab)) = view.sessions.holding(block) else {
            return;
        };
        if let Some(landing) = self.focus.landings.get_mut(&tab.id) {
            landing.pick = Some(block.into());
        }
    }

    /// A tab was shown that hadn't the focus, which is now on `focused`.
    pub(in crate::daemon) fn shows(&mut self, view: View, tab: &str, focused: Option<&Placed>) {
        let Some((_, window)) = view.sessions.at(tab) else {
            return;
        };
        let staying = self.staying();
        let landing = self.focus.landings.entry(window.id.clone()).or_default();
        let chosen = focused.filter(|window| window.hidden.as_deref() == Some(tab));
        let Some(block) = chosen.and_then(|window| class_block(&window.class)) else {
            return;
        };
        landing.due.remove(&block);
        match staying.contains(&block) {
            // The user put it there: it is their pick, not the window manager's.
            true => landing.pick = Some(block.clone()),
            false => drop(landing.passed.insert(block.clone())),
        }
        self.focus.seen = Some(block);
    }

    /// The window manager told that the window of `block` got the focus, maybe not for long.
    pub(in crate::daemon) fn passed(&mut self, block: Option<&String>) {
        for landing in self.focus.landings.values_mut() {
            let due = block.filter(|block| landing.due.remove(*block));
            landing.passed.extend(due.cloned());
        }
    }

    /// Take in that `block` has the focus, and what to tell Rex then: only of a change, as it may
    /// have moved on since it heard of this one.
    pub(in crate::daemon) fn see(&mut self, view: View, block: String) -> Option<Focusing> {
        if self.focus.seen.replace(block.clone()).as_ref() == Some(&block) {
            return None;
        }
        let (_, tab) = view.sessions.holding(&block)?;
        let Some(landing) = self.focus.landings.get_mut(&tab.id) else {
            return self.tell(view, block);
        };

        if landing.due.remove(&block) {
            landing.passed.insert(block);
            return None;
        }
        landing.pick = Some(block.clone());
        self.tell(view, block)
    }

    /// Whether the focus is yet to land somewhere. A window that is dragged keeps it.
    pub(in crate::daemon) fn is_landing(&self) -> bool {
        !self.focus.landings.is_empty() && self.dragged.is_none()
    }

    /// Where the focus goes, now on `focused`, if the windows of its tab are there.
    pub(in crate::daemon) fn land(&mut self, view: View, focused: Option<&Placed>) -> Land {
        let mut landings = std::mem::take(&mut self.focus.landings);
        landings.retain(|tab, _| view.sessions.tab(tab).is_some());
        let opens = |tab: &String| {
            let (_, tab) = view.sessions.tab(tab).expect("retained");
            tab.drawn().any(|block| view.spawning.contains_key(block))
        };
        let (open, mut ready): (Landings, Landings) =
            landings.into_iter().partition(|(tab, _)| opens(tab));
        self.focus.landings = open;

        let place = focused.and_then(|window| window.hidden.as_deref());
        let Some((_, tab)) = place.and_then(|at| view.sessions.at(at)) else {
            return Land::Wait;
        };
        let on = focused.and_then(|window| class_block(&window.class));
        let (Some(landing), Some(on)) = (ready.remove(&tab.id), on) else {
            return Land::Wait;
        };

        match self.landing_place(view, &tab.id, &landing, &on) {
            Land::On(block) => {
                self.focus.agree(&tab.id, &block);
                match block == on {
                    true => Land::Stay,
                    false => Land::On(block),
                }
            }
            Land::Stay => Land::Stay,
            Land::Wait => {
                self.focus.landings.insert(tab.id.clone(), landing);
                Land::Wait
            }
        }
    }

    /// Where the focus goes in a tab, now `on` a block.
    fn landing_place(&self, view: View, tab: &str, landing: &Landing, on: &str) -> Land {
        if !landing.passed.contains(on) {
            return Land::Stay;
        }
        let Some((session, tab)) = view.sessions.tab(tab) else {
            return Land::Stay;
        };
        // Rex zoomed it after any focus it was sent, or it wouldn't be zoomed still.
        let zoomed = tab.zoomed.as_ref();
        let rexs = || zoomed.or_else(|| self.expected_focus(session, tab));
        let there = |block: &&String| tab.drawn().any(|b| b == *block);
        let Some(block) = landing.pick.as_ref().or_else(rexs).filter(there) else {
            return Land::Stay;
        };

        let place = workspace(&session.id, &tab.id);
        match view.window_of(block) {
            Some(window) if window.hidden.as_ref() == Some(&place) => Land::On(block.clone()),
            Some(window) if window.hidden.is_some() => Land::Wait,
            _ => Land::Stay,
        }
    }
}
