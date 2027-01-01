//! What Rex was sent and is yet to answer.

use super::{Accord, Focusing};

/// Which change it is, of those sent.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(in crate::daemon) struct Change(u64);

/// What a change is to do. Tabs are named by workspace.
#[derive(Clone, Debug, PartialEq)]
pub(in crate::daemon) enum Ask {
    Focus(Focusing),
    /// Make a pane, which gets the focus.
    Split,
    /// Zoom this block of this tab as the user did its window, or restore it. Rex focuses it either
    /// way.
    Zoom {
        tab: String,
        block: String,
    },
    /// The user moved or resized a window of this tab.
    Arrange(String),
    /// The user dropped this block's window, which was of this tab.
    Drop {
        tab: String,
        block: String,
    },
    /// The user laid out this tab anew, which only the windows told of.
    Rearrange(String),
    Other,
}

impl Ask {
    fn moves_focus(&self) -> bool {
        matches!(self, Self::Focus(_) | Self::Split | Self::Zoom { .. })
    }
}

struct Sent {
    change: Change,
    session: String,
    ask: Ask,
    /// It moves the focus, and Rex hasn't answered a later one that does.
    focuses: bool,
}

/// How an answer bears on the focus.
#[derive(Debug, PartialEq)]
pub(in crate::daemon) enum Answered {
    /// To the last that moves it. The session is to be told of this block now.
    Last(Option<String>),
    /// To another, or to one that a later one made past.
    Other,
}

/// In the order they were sent.
#[derive(Default)]
pub(super) struct Unanswered {
    sent: Vec<Sent>,
    changes: u64,
}

impl Unanswered {
    fn add(&mut self, session: &str, ask: Ask) -> Change {
        self.changes += 1;
        let change = Change(self.changes);
        self.sent.push(Sent {
            change,
            session: session.into(),
            focuses: ask.moves_focus(),
            ask,
        });
        change
    }

    fn asks(&self) -> impl Iterator<Item = &Ask> {
        self.sent.iter().map(|sent| &sent.ask)
    }

    /// The last that moves the focus in a session.
    fn focusing(&self, session: &str) -> Option<&Sent> {
        let mut sent = self.sent.iter().rev();
        sent.find(|sent| sent.session == session && sent.focuses)
    }

    /// Whether Rex is yet to answer what moves the focus in a session.
    pub(super) fn focuses(&self, session: &str) -> bool {
        self.focusing(session).is_some()
    }

    /// Whether a pane that Rex is yet to make gets the focus in a session.
    pub(super) fn splits(&self, session: &str) -> bool {
        let last = self.focusing(session);
        last.is_some_and(|sent| matches!(sent.ask, Ask::Split))
    }

    /// The block that a session was last sent to focus, unless a pane that Rex is yet to make gets
    /// the focus.
    pub(super) fn focused(&self, session: &str) -> Option<&String> {
        match &self.focusing(session)?.ask {
            Ask::Focus(Focusing { block, .. }) | Ask::Zoom { block, .. } => Some(block),
            _ => None,
        }
    }

    /// Whether Rex is yet to zoom what the user zoomed in a tab, or to restore it.
    pub(super) fn zooms(&self, tab: &str) -> bool {
        self.asks()
            .any(|ask| matches!(ask, Ask::Zoom { tab: at, .. } if at == tab))
    }

    /// Whether Rex is yet to lay out a tab as the user did.
    pub(super) fn arranges(&self, tab: &str) -> bool {
        self.asks().any(|ask| match ask {
            Ask::Arrange(at) | Ask::Rearrange(at) | Ask::Drop { tab: at, .. } => at == tab,
            _ => false,
        })
    }

    /// Whether Rex is yet to make a change that only the windows told of.
    pub(super) fn rearranges(&self) -> bool {
        self.asks().any(|ask| matches!(ask, Ask::Rearrange(_)))
    }

    /// The blocks whose window the user dropped where Rex is yet to have them.
    pub(super) fn dropped(&self) -> impl Iterator<Item = &String> {
        self.asks().filter_map(|ask| match ask {
            Ask::Drop { block, .. } => Some(block),
            _ => None,
        })
    }

    /// Rex took in those before the last that moves the focus, and may have answered them already.
    fn settle_focus(&mut self, session: &str) {
        for sent in self.sent.iter_mut().filter(|s| s.session == session) {
            sent.focuses = false;
        }
    }
}

impl Accord {
    /// Rex was sent a change.
    pub(in crate::daemon) fn sent(&mut self, session: &str, ask: Ask) -> Change {
        match &ask {
            // What Rex has there from here on, if nothing else moves it.
            Ask::Focus(focusing) => self.focus.agree(&focusing.tab, &focusing.block),
            Ask::Arrange(tab) | Ask::Rearrange(tab) | Ask::Drop { tab, .. } => {
                self.changed_by_hand(tab);
            }
            _ => {}
        }
        self.unanswered.add(session, ask)
    }

    /// Rex answered a change, or never will.
    pub(in crate::daemon) fn answered(&mut self, change: Change) -> Answered {
        let sent = &self.unanswered.sent;
        let Some(at) = sent.iter().position(|sent| sent.change == change) else {
            return Answered::Other;
        };
        let session = sent[at].session.clone();
        let last = self.unanswered.focusing(&session);
        let is_last = last.is_some_and(|last| last.change == change);

        self.unanswered.sent.remove(at);
        if !is_last {
            return Answered::Other;
        }
        self.unanswered.settle_focus(&session);
        Answered::Last(self.focus.next(&session))
    }

    /// Whether a session is yet to be as Rex has it after what it was sent, besides its focus.
    pub(in crate::daemon) fn is_changing(&self, session: &str) -> bool {
        let mut sent = self.unanswered.sent.iter();
        sent.any(|sent| sent.session == session && !matches!(sent.ask, Ask::Focus(_)))
    }
}
