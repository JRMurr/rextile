//! What Rex was sent and is yet to answer.

use super::Accord;

/// Which change it is, of those sent.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(in crate::daemon) struct Change(u64);

/// What a change is to do. Tabs are named by workspace.
#[derive(Clone, Debug, PartialEq)]
pub(in crate::daemon) enum Ask {
    /// Focus this block.
    Focus(String),
    /// Make a pane, which gets the focus.
    Split,
    /// The user zoomed a window of this tab, or restored it.
    Zoom(String),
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
        matches!(self, Self::Focus(_) | Self::Split)
    }
}

struct Sent {
    change: Change,
    session: String,
    ask: Ask,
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
            ask,
        });
        change
    }

    fn asks(&self) -> impl DoubleEndedIterator<Item = &Ask> {
        self.sent.iter().map(|sent| &sent.ask)
    }

    /// The last that moves the focus in a session.
    fn focusing(&self, session: &str) -> Option<&Sent> {
        let mut sent = self.sent.iter().rev();
        sent.find(|sent| sent.session == session && sent.ask.moves_focus())
    }

    /// Rex took in those before the last that moves the focus, and may have answered them already.
    fn settle_focus(&mut self, session: &str) {
        let here = |sent: &Sent| sent.session == session;
        self.sent
            .retain(|sent| !here(sent) || !matches!(sent.ask, Ask::Focus(_)));
        for split in self.sent.iter_mut().filter(|sent| here(sent)) {
            if split.ask == Ask::Split {
                split.ask = Ask::Other;
            }
        }
    }
}

impl Accord {
    /// Rex was sent a change.
    pub(in crate::daemon) fn sent(&mut self, session: &str, ask: Ask) -> Change {
        if ask == Ask::Split {
            self.waive(session);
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
        Answered::Last(self.waiting.remove(&session))
    }

    /// Whether a session is yet to be as Rex has it after what it was sent, besides its focus.
    pub(in crate::daemon) fn is_changing(&self, session: &str) -> bool {
        let mut sent = self.unanswered.sent.iter();
        sent.any(|sent| sent.session == session && !matches!(sent.ask, Ask::Focus(_)))
    }

    /// Whether Rex is yet to answer what moves the focus in a session.
    pub(in crate::daemon) fn is_focusing(&self, session: &str) -> bool {
        self.unanswered.focusing(session).is_some()
    }

    /// The block that a session was last sent to focus, unless a pane that Rex is yet to make gets
    /// the focus.
    pub(in crate::daemon) fn focusing(&self, session: &str) -> Option<&String> {
        match &self.unanswered.focusing(session)?.ask {
            Ask::Focus(block) => Some(block),
            _ => None,
        }
    }

    /// Whether Rex is yet to zoom what the user zoomed in a tab, or to restore it.
    pub(in crate::daemon) fn is_zoomed_by_hand(&self, tab: &str) -> bool {
        let mut asks = self.unanswered.asks();
        asks.any(|ask| matches!(ask, Ask::Zoom(at) if at == tab))
    }

    /// Whether Rex is yet to lay out a tab as the user did.
    pub(in crate::daemon) fn is_arranged_by_hand(&self, tab: &str) -> bool {
        let by_hand = |ask: &Ask| match ask {
            Ask::Arrange(at) | Ask::Rearrange(at) | Ask::Drop { tab: at, .. } => at == tab,
            _ => false,
        };
        self.unanswered.asks().any(by_hand)
    }

    /// Whether Rex is yet to make a change that only the windows told of.
    pub(in crate::daemon) fn is_rearranging(&self) -> bool {
        let mut asks = self.unanswered.asks();
        asks.any(|ask| matches!(ask, Ask::Rearrange(_)))
    }

    /// The blocks whose window the user dropped where Rex is yet to have them.
    pub(in crate::daemon) fn dropped(&self) -> impl Iterator<Item = &String> {
        self.unanswered.asks().filter_map(|ask| match ask {
            Ask::Drop { block, .. } => Some(block),
            _ => None,
        })
    }
}
