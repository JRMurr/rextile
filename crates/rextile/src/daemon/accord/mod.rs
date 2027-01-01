//! What the windows, Rex and the user agree on. Pure: the daemon tells it what happened, and does
//! what it says.

mod unanswered;

pub(super) use unanswered::{Answered, Ask, Change};

use std::collections::BTreeMap;

use unanswered::Unanswered;

#[derive(Default)]
pub(super) struct Accord {
    unanswered: Unanswered,
    /// The block to tell each session of once it answered what moves its focus.
    waiting: BTreeMap<String, String>,
    /// The focused window is yet to be told.
    pub(super) owed: bool,
    /// The user may have laid out more since Rex was sent what a new layout takes.
    pub(super) rearranged_again: bool,
}

impl Accord {
    /// Rex is to have the last word on the focus in a session.
    pub(super) fn waive(&mut self, session: &str) {
        self.owed = false;
        self.waiting.remove(session);
    }

    /// Have a session told of `block` once it answered what it was sent last.
    pub(super) fn wait(&mut self, session: &str, block: String) {
        self.waiting.insert(session.into(), block);
    }

    pub(super) fn waiting(&self, session: &str) -> Option<&String> {
        self.waiting.get(session)
    }
}
