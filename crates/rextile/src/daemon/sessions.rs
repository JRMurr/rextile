//! The sessions the daemon holds, by ID, and how to find one of them or a tab.

use std::collections::BTreeMap;
use std::ops::{Deref, DerefMut};

use anyhow::{Context, Result, ensure};

use crate::model::{Session, Window, workspace};

#[derive(Default)]
pub struct Sessions(BTreeMap<String, Session>);

impl Deref for Sessions {
    type Target = BTreeMap<String, Session>;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl DerefMut for Sessions {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
}

impl Sessions {
    /// Every tab, with its session.
    pub fn tabs(&self) -> impl Iterator<Item = (&Session, &Window)> {
        self.values()
            .flat_map(|s| s.windows.iter().map(move |w| (s, w)))
    }

    /// The tab with this ID.
    pub fn tab(&self, id: &str) -> Option<(&Session, &Window)> {
        self.tabs().find(|(_, w)| w.id == id)
    }

    /// The tab that holds `block`.
    pub fn holding(&self, block: &str) -> Option<(&Session, &Window)> {
        self.tabs()
            .find(|(_, w)| w.blocks.iter().any(|b| b == block))
    }

    /// The tab with this minimized layer.
    pub fn minimized(&self, layer: &str) -> Option<(&Session, &Window)> {
        self.tabs()
            .find(|(_, w)| w.minimized.iter().any(|float| float.layer == layer))
    }

    /// The tab whose workspace is `name`.
    pub fn at(&self, name: &str) -> Option<(&Session, &Window)> {
        self.tabs().find(|(s, w)| workspace(&s.id, &w.id) == name)
    }

    /// The workspace of `last`, the last shown tab's, if that still exists.
    pub fn last_shown(&self, last: Option<&str>) -> Result<String> {
        let last = last.context("no tab shown yet")?;
        ensure!(self.at(last).is_some(), "the last shown tab is gone");
        Ok(last.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn held(sessions: &[&Session]) -> Sessions {
        let by_id = sessions.iter().map(|&s| (s.id.clone(), s.clone()));
        Sessions(by_id.collect())
    }

    fn session(id: &str, label: &str, tabs: &[&str], active: Option<&str>) -> Session {
        Session {
            id: id.into(),
            host: crate::model::LOCAL.into(),
            label: label.into(),
            revision: 1,
            active_window: active.map(str::to_string),
            windows: tabs
                .iter()
                .map(|t| Window {
                    id: t.to_string(),
                    label: String::new(),
                    blocks: vec![],
                    tree: None,
                    floats: vec![],
                    minimized: vec![],
                    zoomed: None,
                    focused: None,
                })
                .collect(),
            relayed: Default::default(),
            programs: Default::default(),
        }
    }

    #[test]
    fn the_active_tab_is_the_first_until_rex_names_one() {
        let active = |tabs: &[&str], active| {
            let session = session("session:a", "work", tabs, active);
            session.active_tab().map(|w| w.id.clone())
        };
        let tabs = ["window:1", "window:2"];
        assert_eq!(active(&tabs, Some("window:2")), Some("window:2".into()));
        assert_eq!(active(&tabs, None), Some("window:1".into()));
        assert_eq!(active(&[], None), None);
    }

    #[test]
    fn no_target_means_the_last_shown_tab_while_it_exists() {
        let work = session("session:a", "work", &["window:1"], None);
        let sessions = held(&[&work]);
        let last = workspace("session:a", "window:1");

        assert_eq!(sessions.last_shown(Some(&last)).ok(), Some(last));
        assert!(sessions.last_shown(None).is_err());

        let gone = workspace("session:b", "window:9");
        assert!(sessions.last_shown(Some(&gone)).is_err());
    }

    #[test]
    fn finds_the_session_holding_a_block() {
        let mut work = session("session:a", "work", &["window:1"], None);
        work.windows[0].blocks = vec!["block:1".into()];
        let mut play = session("session:b", "play", &["window:2", "window:3"], None);
        play.windows[1].blocks = vec!["block:2".into(), "block:3".into()];
        let sessions = held(&[&work, &play]);

        assert_eq!(
            sessions.holding("block:3").map(|(s, _)| &s.id),
            Some(&play.id)
        );
        assert_eq!(
            sessions.holding("block:1").map(|(s, _)| &s.id),
            Some(&work.id)
        );
        assert!(sessions.holding("block:9").is_none());
    }
}
