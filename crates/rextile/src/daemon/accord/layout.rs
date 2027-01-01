//! The windows of a tab are laid out as Rex has its blocks, and those the user laid out are in Rex.

use std::collections::{BTreeMap, BTreeSet};

use super::Accord;
use crate::model::Tree;

/// Each tab's split tree, by workspace; `None` where there is nothing to lay out.
pub(in crate::daemon) type Trees = BTreeMap<String, Option<Tree>>;

/// A tab for the window manager to lay out.
#[derive(Debug, PartialEq)]
pub(in crate::daemon) enum Lay {
    /// It is gone.
    Forget(String),
    Out(String, Option<Tree>),
}

impl Accord {
    /// The tabs laid out otherwise than Rex has them, unless the user did and Rex is yet to
    /// follow. Each is to be told with [`Self::laid`] then.
    pub(in crate::daemon) fn lays(&self, rex: Trees) -> Vec<Lay> {
        let gone = self.laid_out.keys().filter(|tab| !rex.contains_key(*tab));
        let mut lays: Vec<Lay> = gone.cloned().map(Lay::Forget).collect();
        let stale = rex.into_iter().filter(|(tab, tree)| {
            self.laid_out.get(tab) != Some(tree) && !self.unanswered.arranges(tab)
        });
        lays.extend(stale.map(|(tab, tree)| Lay::Out(tab, tree)));
        lays
    }

    /// The window manager did this.
    pub(in crate::daemon) fn laid(&mut self, lay: Lay) {
        match lay {
            Lay::Forget(tab) => self.laid_out.remove(&tab),
            Lay::Out(tab, tree) => self.laid_out.insert(tab, tree),
        };
    }

    /// The user laid out a tab like this. Unless Rex made something else of it, the windows are as
    /// they should be: the user may be moving on, and sizing them again would fight that.
    pub(in crate::daemon) fn laid_by_hand(&mut self, rex: &Trees, tab: String, now: Tree) {
        let now = Some(now);
        if rex.get(&tab) == Some(&now) {
            self.laid_out.insert(tab, now);
        }
    }

    /// Have a tab laid out anew: Rex didn't take what the user did, which the windows show.
    pub(in crate::daemon) fn undo_layout(&mut self, tab: &str) {
        self.laid_out.remove(tab);
    }

    /// Have every tab laid out anew: the window manager forgot.
    pub(in crate::daemon) fn forget_layouts(&mut self) {
        self.laid_out.clear();
    }

    /// The tabs there were as they were last laid out.
    pub(in crate::daemon) fn laid_out(&self) -> BTreeSet<String> {
        self.laid_out.keys().cloned().collect()
    }

    /// The user changed the layout where only the windows tell of it. Whether those can be compared
    /// with what Rex has: if not, [`Self::compares_again`] tells when.
    pub(in crate::daemon) fn compares(&mut self) -> bool {
        let compares = !self.unanswered.rearranges();
        self.compare_later |= !compares;
        compares
    }

    /// Whether to compare the windows with Rex now, as they couldn't be before.
    pub(in crate::daemon) fn compares_again(&mut self) -> bool {
        !self.unanswered.rearranges() && std::mem::take(&mut self.compare_later)
    }
}
