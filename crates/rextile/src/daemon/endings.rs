//! Which panes keep ending right after they open, such as one that can't read Rex's snapshot.

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use tokio::time::Instant;

/// A window that was open for less has failed. A pane shows its error for half as long.
const BRIEF: Duration = Duration::from_secs(10);
/// How many times in a row a pane may fail.
pub const MOST_ENDS: usize = 5;

#[derive(Default)]
pub struct Endings(BTreeMap<String, Pane>);

#[derive(Default)]
struct Pane {
    /// When its window opened, while it is open.
    opened: Option<Instant>,
    /// How many times in a row it failed.
    ends: usize,
}

impl Endings {
    /// Take in which blocks have a window now. Gives those that failed too often, and counts them
    /// anew.
    pub fn note(&mut self, open: &BTreeSet<String>, now: Instant) -> Vec<String> {
        for block in open {
            let pane = self.0.entry(block.clone()).or_default();
            pane.opened.get_or_insert(now);
        }

        let mut failing = Vec::new();
        for (block, pane) in &mut self.0 {
            if open.contains(block) {
                continue;
            }
            let Some(opened) = pane.opened.take() else {
                continue;
            };
            pane.ends = if now - opened < BRIEF {
                pane.ends + 1
            } else {
                0
            };
            if pane.ends == MOST_ENDS {
                pane.ends = 0;
                failing.push(block.clone());
            }
        }
        failing
    }

    /// Forget blocks that are gone.
    pub fn retain(&mut self, held: impl Fn(&String) -> bool) {
        self.0.retain(|block, _| held(block));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// After which time a pane is given up, from 0. It is open for `lasting[n]` the nth time.
    fn given_up(lasting: &[Duration]) -> Option<usize> {
        let mut endings = Endings::default();
        let mut now = Instant::now();
        let open = BTreeSet::from(["block:a".to_string()]);
        lasting.iter().position(|&lasted| {
            assert!(endings.note(&open, now).is_empty());
            now += lasted;
            !endings.note(&BTreeSet::new(), now).is_empty()
        })
    }

    #[test]
    fn only_failures_in_a_row_count() {
        let brief = BRIEF / 2;
        assert_eq!(given_up(&[brief; MOST_ENDS]), Some(MOST_ENDS - 1));
        assert_eq!(given_up(&[BRIEF; 2 * MOST_ENDS]), None);

        let mut between = [brief; 2 * MOST_ENDS - 1];
        between[MOST_ENDS - 1] = BRIEF;
        assert_eq!(given_up(&between), None);
    }
}
