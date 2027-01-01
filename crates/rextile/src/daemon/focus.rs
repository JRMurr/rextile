//! Rex's focused block and the focused window follow each other.
//!
//! The window goes first: the user may have moved on since Rex's news was sent. So the focus moves
//! here only from the block that Rex had focused before, and not while an answer is due.

use std::collections::{BTreeMap, BTreeSet};

use anyhow::Result;
use rex_client::control::{lost, refused};
use serde::Deserialize;
use serde_json::{Value, json};

use super::Daemon;
use super::accord::{Accord, Answered};
use super::change::{After, Then};
use super::landing::Landings;
use crate::model::{Session, Window, class_block, workspace};

const METHOD: &str = "session.focus_block";
const NOT_FOUND: &str = "not_found";

#[derive(Default)]
pub(super) struct Focus {
    /// The block Rex had focused in each tab, by the tab's ID, as far as the windows followed.
    followed: BTreeMap<String, String>,
    /// What Rex last answered for each session.
    told: BTreeMap<String, Told>,
    pub(super) landings: Landings,
    /// The block that had the focus as of the last look.
    pub(super) seen: Option<String>,
}

/// A block that Rex focused when asked, as of this revision of its session.
struct Told {
    revision: u64,
    tab: String,
    block: String,
}

#[derive(Deserialize)]
struct Focused {
    #[serde(default)]
    revision: u64,
}

/// Rex moved the focus in a tab.
struct Moved {
    tab: String,
    was: Option<String>,
    now: String,
}

impl Focus {
    /// The block Rex has focused in a tab, or will once it took in what it was sent.
    pub(super) fn latest<'a>(
        &'a self,
        accord: &'a Accord,
        session: &Session,
        tab: &'a Window,
    ) -> Option<&'a str> {
        let told = self.told.get(&session.id);
        let told = told.filter(|_| self.is_ahead(session));
        let sent = [
            accord.waiting(&session.id),
            accord.focusing(&session.id),
            told.map(|told| &told.block),
        ];
        let mut sent = sent.into_iter().flatten();
        let here = sent.find(|block| tab.blocks.contains(block));
        here.or(tab.focused.as_ref()).map(String::as_str)
    }

    /// Have a tab's focus on `block` as in Rex.
    pub(super) fn follow(&mut self, tab: &str, block: String) {
        self.followed.insert(tab.into(), block);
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
        self.accord.owed = false;
        let focused = self.wm.focused().await?;
        let Some(block) = focused.and_then(|window| class_block(&window.class)) else {
            return Ok(());
        };
        let holder = self.sessions.holding(&block);
        // One yet to land is told then.
        if holder.is_some_and(|(_, tab)| self.focus.landings.contains_key(&tab.id)) {
            return Ok(());
        }
        self.tell_block(block).await
    }

    /// Have Rex focus `block`.
    pub(super) async fn tell_block(&mut self, block: String) -> Result<()> {
        let Some((session, tab)) = self.sessions.holding(&block) else {
            return Ok(());
        };
        if self.accord.is_focusing(&session.id) {
            self.accord.wait(&session.id, block);
            return Ok(());
        }
        if self.is_zooming(session, tab) {
            self.accord.owed = true;
            return Ok(());
        }
        if self.focus.is_on(session, tab, &block) {
            return Ok(());
        }
        let (session, tab) = (session.id.clone(), tab.id.clone());
        let args = json!({"session_id": session, "block_id": block});
        let after = After::Focus { tab, block };
        // Without its host, it waits until that is back.
        if let Ok(sent) = self.send_change(&session, METHOD, args, after).await {
            self.follow_up(Ok(sent), Then::Log(METHOD));
        }
        Ok(())
    }

    /// Take in Rex's answer, and what waited for it.
    pub(super) async fn focus_told(
        &mut self,
        answered: Answered,
        (session, tab, block): (String, String, String),
        answer: Result<Value>,
    ) -> Result<()> {
        // Another came after it, which Rex has answered by now or will.
        let Answered::Last(waiting) = answered else {
            return Ok(());
        };
        let focused = answer.and_then(|answer| Ok(Focused::deserialize(answer)?));
        match focused {
            Ok(Focused { revision }) => {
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

        if let Some(block) = waiting {
            self.tell_block(block).await?;
        }
        self.tell_owed().await?;
        self.follow_focus().await
    }

    pub(super) async fn tell_owed(&mut self) -> Result<()> {
        match self.accord.owed {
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
        match to.map(|moved| moved.now.clone()) {
            Some(block) => self.give_focus(&block).await?,
            None => return Ok(()),
        }
        self.tell_focus().await
    }

    /// Focus the window of a block, which hasn't got the focus.
    pub(super) async fn give_focus(&mut self, block: &str) -> Result<()> {
        let Some(window) = self.window_of(block) else {
            return Ok(());
        };
        let Some(tab) = &window.hidden else {
            return Ok(());
        };
        self.wm.focus_within(tab, &window.address).await?;
        self.focus.seen = Some(block.into());
        Ok(())
    }

    /// The tabs whose focus Rex moved to a block whose window is there. One yet to come is
    /// followed then.
    fn focus_moves(&self) -> Vec<Moved> {
        let settled = |session: &Session| {
            !self.accord.is_focusing(&session.id) && !self.focus.is_ahead(session)
        };
        let tabs = self.sessions.tabs().filter(|(session, tab)| {
            settled(session) && !self.focus.landings.contains_key(&tab.id)
        });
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
