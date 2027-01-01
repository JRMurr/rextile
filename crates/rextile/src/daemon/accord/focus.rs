//! Rex's focused block and the focused window follow each other.
//!
//! The window goes first: the user may have moved on since Rex's news was sent. So the focus moves
//! here only from the block that Rex had focused before, and not while an answer is due.

use std::collections::BTreeMap;

use super::landing::Landings;
use super::{Accord, View};
use crate::model::{Session, Window, class_block, workspace};
use crate::wm::Placed;

#[derive(Default)]
pub(super) struct Focus {
    /// The block Rex had focused in each tab, by the tab's ID, as far as the windows followed, or
    /// was told to.
    agreed: BTreeMap<String, String>,
    /// What Rex last answered for each session.
    told: BTreeMap<String, Told>,
    /// The block to tell each session of once it answered what moves its focus.
    waiting: BTreeMap<String, String>,
    /// The focused window is yet to be told.
    owed: bool,
    /// The block that had the focus as of the last look.
    pub(super) seen: Option<String>,
    pub(super) landings: Landings,
}

/// A block that Rex focused when asked, as of this revision of its session.
struct Told {
    revision: u64,
    tab: String,
    block: String,
}

/// A block for Rex to focus.
#[derive(Clone, Debug, PartialEq)]
pub(in crate::daemon) struct Focusing {
    pub session: String,
    /// By ID.
    pub tab: String,
    pub block: String,
}

/// Where Rex moved the focus in a tab, by workspace.
#[derive(Debug, PartialEq)]
pub(in crate::daemon) struct Moved {
    place: String,
    was: String,
    now: String,
}

/// What to do about where Rex moved the focus.
#[derive(Debug, PartialEq)]
pub(in crate::daemon) enum Follow {
    /// Focus the window of this block.
    To(String),
    /// The user is elsewhere, which Rex is to be told if it is news.
    Stay(Option<Focusing>),
}

impl Focus {
    /// What Rex answered, where that is of a later state of the session than the one held.
    fn ahead(&self, session: &Session) -> Option<&Told> {
        let told = self.told.get(&session.id);
        told.filter(|told| told.revision > session.revision)
    }

    /// Whether Rex has `block` focused, in the active tab.
    fn is_on(&self, session: &Session, tab: &Window, block: &str) -> bool {
        match self.ahead(session) {
            Some(told) => told.tab == tab.id && told.block == block,
            None => {
                session.active_window.as_ref() == Some(&tab.id)
                    && tab.focused.as_deref() == Some(block)
            }
        }
    }

    /// Have a tab's focus on `block` as in Rex.
    pub(super) fn agree(&mut self, tab: &str, block: &str) {
        self.agreed.insert(tab.into(), block.into());
    }

    /// The block to tell a session of now.
    pub(super) fn next(&mut self, session: &str) -> Option<String> {
        self.waiting.remove(session)
    }
}

impl Accord {
    /// Have the focused window told once the windows are in line with Rex: it has the focus still,
    /// but in another tab, or Rex moved it for something else that was asked.
    pub(in crate::daemon) fn owe_focus(&mut self) {
        self.focus.owed = true;
    }

    pub(in crate::daemon) fn owes_focus(&self) -> bool {
        self.focus.owed
    }

    /// Rex is to have the last word on the focus.
    pub(super) fn waive(&mut self) {
        self.focus.owed = false;
    }

    /// The focus that waits for an answer, to be sent before something else that moves it: Rex is
    /// to hear of both in order.
    pub(in crate::daemon) fn waiting_focus(
        &mut self,
        view: View,
        session: &str,
    ) -> Option<Focusing> {
        let block = self.focus.next(session)?;
        let (session, tab) = view.sessions.holding(&block)?;
        Some(Focusing {
            session: session.id.clone(),
            tab: tab.id.clone(),
            block,
        })
    }

    /// What to tell Rex now that `on` is the focused block.
    pub(in crate::daemon) fn tell_focused(
        &mut self,
        view: View,
        on: Option<String>,
    ) -> Option<Focusing> {
        self.focus.owed = false;
        let on = on?;
        let (session, tab) = view.sessions.holding(&on)?;
        // One yet to land is told then.
        if self.focus.landings.contains_key(&tab.id) {
            return None;
        }
        // This was a look too: once another gets the focus, that is news.
        let seen = self.focus.seen.replace(on.clone());
        // No news, and the pane that Rex is yet to make may get the focus.
        if seen.as_ref() == Some(&on) && self.unanswered.splits(&session.id) {
            self.focus.owed = true;
            return None;
        }
        self.tell(view, on)
    }

    /// What to tell Rex to have it focus `block`. It may have to wait.
    pub(in crate::daemon) fn tell(&mut self, view: View, block: String) -> Option<Focusing> {
        let (session, tab) = view.sessions.holding(&block)?;
        if self.unanswered.focuses(&session.id) {
            self.focus.waiting.insert(session.id.clone(), block);
            return None;
        }
        if self.is_zooming(view, session, tab) {
            self.focus.owed = true;
            return None;
        }
        if self.focus.is_on(session, tab, &block) {
            return None;
        }
        Some(Focusing {
            session: session.id.clone(),
            tab: tab.id.clone(),
            block,
        })
    }

    /// Rex focused a block when asked, as of this revision of its session.
    pub(in crate::daemon) fn focused_in_rex(&mut self, focusing: Focusing, revision: u64) {
        let Focusing {
            session,
            tab,
            block,
        } = focusing;
        let told = Told {
            revision,
            tab,
            block,
        };
        self.focus.told.insert(session, told);
    }

    /// Whether what Rex told of a session is of after all it was sent that moves its focus.
    pub(super) fn is_settled(&self, session: &Session) -> bool {
        !self.unanswered.focuses(&session.id) && self.focus.ahead(session).is_none()
    }

    /// Where Rex moved the focus since to a block whose window is there. One yet to come is
    /// followed then.
    pub(in crate::daemon) fn rex_moved_focus(&mut self, view: View) -> Vec<Moved> {
        // A window that is dragged keeps it.
        if self.dragged.is_some() {
            return Vec::new();
        }
        let agreed = &mut self.focus.agreed;
        agreed.retain(|tab, _| view.sessions.tab(tab).is_some());
        let told = &mut self.focus.told;
        told.retain(|session, _| view.sessions.contains_key(session));

        let mut moves = Vec::new();
        for (session, tab) in view.sessions.tabs() {
            if !self.is_settled(session) || self.focus.landings.contains_key(&tab.id) {
                continue;
            }
            let Some(now) = &tab.focused else {
                continue;
            };
            let place = workspace(&session.id, &tab.id);
            let was = self.focus.agreed.get(&tab.id).cloned();
            let there = was.is_none() || view.within(&place, now).is_some();
            if was.as_ref() == Some(now) || !there {
                continue;
            }

            self.focus.agree(&tab.id, now);
            moves.extend(was.map(|was| Moved {
                place,
                was,
                now: now.clone(),
            }));
        }
        moves
    }

    /// Follow Rex if the focused window is the one it moved the focus from.
    pub(in crate::daemon) fn follow(
        &mut self,
        view: View,
        moves: Vec<Moved>,
        focused: &Placed,
    ) -> Follow {
        let Some(on) = class_block(&focused.class) else {
            return Follow::Stay(None);
        };
        let from_here = |m: &Moved| focused.hidden.as_ref() == Some(&m.place) && m.was == on;
        match moves.into_iter().find(from_here) {
            Some(to) => Follow::To(to.now),
            // The user may have moved it since the last look.
            None => Follow::Stay(self.see(view, on)),
        }
    }

    /// The window of `block` has the focus, which it was given here.
    pub(in crate::daemon) fn gave_focus(&mut self, block: &str) {
        self.focus.seen = Some(block.into());
    }

    /// A window was moved, and the focus is on that of `on` by now, which the window manager may
    /// have passed it to.
    pub(in crate::daemon) fn moved(&mut self, view: View, on: Option<&String>) {
        let held = on.and_then(|on| view.sessions.holding(on));
        if held.is_some_and(|(session, _)| self.unanswered.splits(&session.id)) {
            // It isn't the user's pick over the pane that Rex is yet to make.
            self.focus.owed |= self.focus.seen.as_ref() != on;
            self.focus.seen = on.cloned();
            return;
        }
        self.look_again(on);
    }

    /// `on` is the focused block, as of a look that no event called for. Once another gets the
    /// focus again, that is news.
    pub(in crate::daemon) fn look_again(&mut self, on: Option<&String>) {
        self.focus.seen.take_if(|seen| on != Some(seen));
    }

    /// A host is back: forget what its sessions had focused, so that the windows go first.
    pub(in crate::daemon) fn forget_focus(&mut self, view: View, host: &str) {
        for session in view.sessions.values().filter(|s| s.host == host) {
            self.focus.told.remove(&session.id);
            for tab in &session.windows {
                self.focus.agreed.remove(&tab.id);
            }
        }
    }

    /// The block Rex has focused in a tab, or will once it took in what it was sent.
    pub(super) fn expected_focus<'a>(
        &'a self,
        session: &Session,
        tab: &'a Window,
    ) -> Option<&'a String> {
        let sent = [
            self.focus.waiting.get(&session.id),
            self.unanswered.focused(&session.id),
            self.focus.ahead(session).map(|told| &told.block),
        ];
        let mut sent = sent.into_iter().flatten();
        let here = sent.find(|block| tab.blocks.contains(block));
        here.or(tab.focused.as_ref())
    }
}
