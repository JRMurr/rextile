//! A block zoomed in Rex fills its tab here, and one the user has fill it is zoomed in Rex.

use std::collections::{BTreeMap, BTreeSet};

use super::{Accord, View, Zooms};
use crate::model::{Session, Window, workspace};
use crate::wm::Zoom;

/// The block that Rex and the window manager last agreed fills each tab on screen, by workspace.
/// A tab with windows yet to open is left out.
pub(super) type Zoomed = BTreeMap<String, Option<String>>;

/// A zoom that the user made here, for Rex to make.
#[derive(Debug, PartialEq)]
pub(in crate::daemon) struct Zooming {
    pub session: String,
    /// By workspace.
    pub tab: String,
    pub block: String,
    pub zoom: Zoom,
}

impl Accord {
    /// The tabs that are to be filled by another block than before, or by none. Each that is
    /// then is to be told with [`Self::filled`].
    pub(in crate::daemon) fn fills(&mut self, view: View) -> Vec<(String, Option<String>)> {
        let mut wanted = BTreeMap::new();
        let mut waits = BTreeSet::new();
        for (session, tab) in view.sessions.tabs() {
            let place = workspace(&session.id, &tab.id);
            // A window that opens takes the focus, which ends a zoom. So does the one focused in a
            // tab that is shown.
            let opens = tab.drawn().any(|b| view.spawning.contains_key(b));
            if opens || !view.shown.contains(&place) {
                continue;
            }
            // The user zoomed one there, or focused another, which Rex's news may not know of.
            if self.unanswered.zooms(&place) || !self.is_settled(session) {
                // One the user zooms meanwhile is told from that.
                self.zoomed.entry(place.clone()).or_default();
                waits.insert(place);
                continue;
            }
            wanted.insert(place, tab.zoomed.clone());
        }
        self.zoomed
            .retain(|tab, _| wanted.contains_key(tab) || waits.contains(tab));

        let mut fills = Vec::new();
        for (tab, block) in wanted {
            if self.zoomed.get(&tab) == Some(&block) {
                continue;
            }
            // Its program quit, or its window is on its way here.
            let away = |block: &String| view.within(&tab, block).is_none();
            if block.as_ref().is_some_and(away) {
                self.zoomed.remove(&tab);
                continue;
            }
            fills.push((tab, block));
        }
        fills
    }

    /// A tab is filled by this block now, or by none.
    pub(in crate::daemon) fn filled(&mut self, tab: String, block: Option<String>) {
        self.zoomed.insert(tab, block);
    }

    /// Whether a block that Rex zoomed is yet to fill its tab, and to take the focus there.
    pub(super) fn is_zooming(&self, view: View, session: &Session, tab: &Window) -> bool {
        let Some(block) = tab.zoomed.as_ref().filter(|_| view.zooms == Zooms::Can) else {
            return false;
        };
        let place = workspace(&session.id, &tab.id);
        let fills = self.zoomed.get(&place).and_then(Option::as_ref) == Some(block);
        let comes = view.spawning.contains_key(block) || view.within(&place, block).is_some();
        !fills && comes
    }

    /// Which windows the user zoomed or restored, for Rex to. If Rex doesn't take one, the next
    /// [`Self::fills`] undoes it.
    pub(in crate::daemon) fn zoomed_by_hand(&mut self, view: View) -> Vec<Zooming> {
        let mut zooms = Vec::new();
        for (tab, agreed) in self.zoomed.clone() {
            let filling = view.filling(&tab);
            if filling == agreed {
                continue;
            }
            // One whose window went away is zoomed still.
            let gone = |block: &String| view.within(&tab, block).is_none();
            if filling.is_none() && agreed.as_ref().is_some_and(gone) {
                self.zoomed.remove(&tab);
                continue;
            }

            let zoom = match filling {
                Some(_) => Zoom::In,
                None => Zoom::Out,
            };
            let (Some(block), Some((session, window))) =
                (filling.clone().or(agreed), view.sessions.at(&tab))
            else {
                continue;
            };
            // Rex focuses the block either way. One restored may have lost it to another here.
            self.focus.agree(&window.id, &block);
            match zoom {
                Zoom::In => self.waive(),
                Zoom::Out => self.owe_focus(),
            }
            self.zoomed.insert(tab.clone(), filling);
            zooms.push(Zooming {
                session: session.id.clone(),
                tab,
                block,
                zoom,
            });
        }
        zooms
    }
}
