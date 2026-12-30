//! Rex's focused block and the focused window follow each other.
//!
//! The window goes first: the user may have moved on since Rex's news was sent. So the focus moves
//! here only from the block that Rex had focused before, and not while an answer is due.

use std::collections::{BTreeMap, BTreeSet};

use anyhow::Result;
use rex_client::control::{lost, refused};
use serde::Deserialize;
use serde_json::json;
use tokio::task::JoinSet;

use super::Daemon;
use crate::model::{Session, Window, class_block, workspace};

const METHOD: &str = "session.focus_block";
const NOT_FOUND: &str = "not_found";

#[derive(Default)]
pub(super) struct Focus {
    /// The block Rex had focused in each tab, by the tab's ID, as far as the windows followed.
    followed: BTreeMap<String, String>,
    /// What Rex last answered for each session.
    told: BTreeMap<String, Told>,
    /// The sessions whose answer is due: one at a time each.
    asked: BTreeSet<String>,
    answers: JoinSet<Answer>,
    /// The focused window is yet to be told.
    owed: bool,
}

/// A block that Rex focused when asked, as of this revision of its session.
struct Told {
    revision: u64,
    tab: String,
    block: String,
}

pub(super) struct Answer {
    session: String,
    tab: String,
    block: String,
    revision: Result<u64>,
}

/// Rex moved the focus in a tab.
struct Moved {
    tab: String,
    was: Option<String>,
    now: String,
}

impl Focus {
    /// The next answer from Rex; `None` if none is due.
    pub(super) async fn answer(&mut self) -> Option<Answer> {
        self.answers.join_next().await?.ok()
    }

    /// Have the focused window told once the windows are in line with Rex: it has the focus still,
    /// but in another tab.
    pub(super) fn owe(&mut self) {
        self.owed = true;
    }

    /// Rex is to have the last word on the focus.
    pub(super) fn waive(&mut self) {
        self.owed = false;
    }

    /// A request made here for something else has Rex focus `block`: not to be followed, and the
    /// focused window is to be told again.
    pub(super) fn strays(&mut self, tab: &str, block: &str) {
        self.followed.insert(tab.into(), block.into());
        self.owed = true;
    }

    /// Whether Rex answered with a later state of the session than the one held.
    fn is_ahead(&self, session: &Session) -> bool {
        let told = self.told.get(&session.id);
        told.is_some_and(|told| told.revision > session.revision)
    }

    /// Whether Rex has `block` focused, in the active tab.
    fn is_on(&self, session: &Session, tab: &Window, block: &str) -> bool {
        match self.told.get(&session.id) {
            Some(told) if self.is_ahead(session) => told.tab == tab.id && told.block == block,
            _ => {
                session.active_window.as_ref() == Some(&tab.id)
                    && tab.focused.as_deref() == Some(block)
            }
        }
    }
}

impl Daemon {
    /// Have Rex focus the focused window's block. While its host is away, that waits until it is
    /// back.
    pub(super) async fn tell_focus(&mut self) -> Result<()> {
        self.focus.owed = false;
        let focused = self.wm.focused().await?;
        let Some(block) = focused.and_then(|window| class_block(&window.class)) else {
            return Ok(());
        };
        let Some((session, tab)) = self.sessions.holding(&block) else {
            return Ok(());
        };
        if self.focus.asked.contains(&session.id) || self.is_zooming(session, tab) {
            self.focus.owed = true;
            return Ok(());
        }
        if self.focus.is_on(session, tab, &block) {
            return Ok(());
        }
        #[derive(Deserialize)]
        struct Focused {
            #[serde(default)]
            revision: u64,
        }

        let Ok(rex) = self.rex_for(&session.id) else {
            return Ok(());
        };
        let args = json!({"session_id": session.id, "block_id": block});
        let Ok(focusing) = rex.send::<Focused>(METHOD, args).await else {
            return Ok(());
        };

        let (session, tab) = (session.id.clone(), tab.id.clone());
        self.focus.asked.insert(session.clone());
        self.focus.answers.spawn(async move {
            Answer {
                revision: focusing.await.map(|focused| focused.revision),
                session,
                tab,
                block,
            }
        });
        Ok(())
    }

    /// Take in Rex's answer, and what waited for it.
    pub(super) async fn focus_told(&mut self, answer: Answer) -> Result<()> {
        let Answer {
            session,
            tab,
            block,
            revision,
        } = answer;
        self.focus.asked.remove(&session);
        match revision {
            Ok(revision) => {
                self.focus.followed.insert(tab.clone(), block.clone());
                let told = Told {
                    revision,
                    tab,
                    block,
                };
                self.focus.told.insert(session, told);
            }
            // Its host went away, or the block did.
            Err(err) if lost(&err) || refused(&err, NOT_FOUND) => {}
            Err(err) => eprintln!("rextile: {METHOD}: {err:#}"),
        }

        self.tell_owed().await?;
        self.follow_focus().await
    }

    pub(super) async fn tell_owed(&mut self) -> Result<()> {
        match self.focus.owed {
            true => self.tell_focus().await,
            false => Ok(()),
        }
    }

    /// Where Rex moved the focus since, move it here too, if it is on the block Rex moved it from.
    pub(super) async fn follow_focus(&mut self) -> Result<()> {
        // A window that is dragged keeps it.
        if self.held.is_some() {
            return Ok(());
        }
        let tabs: BTreeSet<&String> = self.sessions.tabs().map(|(_, tab)| &tab.id).collect();
        self.focus.followed.retain(|tab, _| tabs.contains(tab));
        let sessions = &self.sessions;
        self.focus.told.retain(|id, _| sessions.contains_key(id));

        let moves = self.focus_moves();
        for moved in &moves {
            let (tab, now) = (moved.tab.clone(), moved.now.clone());
            self.focus.followed.insert(tab, now);
        }
        if moves.iter().all(|moved| moved.was.is_none()) {
            return Ok(());
        }

        let Some(focused) = self.wm.focused().await? else {
            return Ok(());
        };
        let tab = focused.hidden.and_then(|at| self.sessions.at(&at));
        let Some((_, tab)) = tab else {
            return Ok(());
        };
        let Some(block) = class_block(&focused.class) else {
            return Ok(());
        };
        let from_here = |moved: &&Moved| moved.tab == tab.id && moved.was.as_ref() == Some(&block);
        let to = moves.iter().find(from_here);
        match to.and_then(|moved| self.window_of(&moved.now)) {
            Some(window) => self.wm.give_focus(&window.address).await,
            None => Ok(()),
        }
    }

    /// The tabs whose focus Rex moved to a block whose window is there. One yet to come is
    /// followed then.
    fn focus_moves(&self) -> Vec<Moved> {
        let settled = |session: &Session| {
            !self.focus.asked.contains(&session.id) && !self.focus.is_ahead(session)
        };
        let tabs = self.sessions.tabs().filter(|(session, _)| settled(session));
        let moves = tabs.filter_map(|(session, tab)| {
            let now = tab.focused.as_ref()?;
            let was = self.focus.followed.get(&tab.id);
            let place = workspace(&session.id, &tab.id);
            let there = was.is_none() || self.within(&place, now).is_some();
            (was != Some(now) && there).then(|| Moved {
                tab: tab.id.clone(),
                was: was.cloned(),
                now: now.clone(),
            })
        });
        moves.collect()
    }

    /// Forget what a host's sessions had focused, so that the windows go first.
    pub(super) fn forget_focus(&mut self, host: &str) {
        for session in self.sessions.values().filter(|s| s.host == host) {
            self.focus.told.remove(&session.id);
            for tab in &session.windows {
                self.focus.followed.remove(&tab.id);
            }
        }
    }
}
