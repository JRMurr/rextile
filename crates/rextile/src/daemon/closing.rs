//! Windows asked to close. Ghostty 1.4 can freeze as its window closes: the window then stays, and
//! ignores being asked again.

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use tokio::time::Instant;

/// How long a window may take to close.
pub const LIMIT: Duration = Duration::from_secs(5);

/// What to do about a window that is to close.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Step {
    Ask,
    /// It had its time.
    Kill,
}

enum Asked {
    At(Instant),
    /// Killed, or found not to be ours to kill.
    Tried,
}

/// By window address.
#[derive(Default)]
pub struct Closing(BTreeMap<String, Asked>);

impl Closing {
    /// Forget the windows that aren't to close now: gone, or wanted again.
    pub fn keep(&mut self, closes: &BTreeSet<&String>) {
        self.0.retain(|address, _| closes.contains(address));
    }

    /// The step to take now for a window. It is to be killed once at most.
    pub fn step(&mut self, address: &str, now: Instant) -> Step {
        let asked = self.0.entry(address.into()).or_insert(Asked::At(now));
        if !asked.late(now) {
            return Step::Ask;
        }
        *asked = Asked::Tried;
        Step::Kill
    }

    /// Whether some window is to be killed.
    pub fn late(&self, now: Instant) -> bool {
        self.0.values().any(|asked| asked.late(now))
    }

    pub fn holds(&self, address: &str) -> bool {
        self.0.contains_key(address)
    }
}

impl Asked {
    fn late(&self, now: Instant) -> bool {
        matches!(self, Self::At(at) if now.duration_since(*at) >= LIMIT)
    }
}

#[cfg(test)]
mod tests {
    use hegel::generators as gs;

    use super::*;

    /// A window is killed once, and only after it was to close for the whole limit.
    #[hegel::test]
    fn kills_once_after_the_limit(tc: hegel::TestCase) {
        let window = "0x1".to_string();
        let mut closing = Closing::default();
        let mut now = Instant::now();
        let mut since = None;
        let mut killed = false;

        for _ in 0..tc.draw(gs::integers::<usize>().max_value(20)) {
            now += Duration::from_secs(tc.draw(gs::integers::<u64>().max_value(7)));
            if tc.draw(gs::integers::<u8>().max_value(4)) == 0 {
                closing.keep(&BTreeSet::new());
                (since, killed) = (None, false);
                assert!(!closing.holds(&window));
                continue;
            }

            closing.keep(&BTreeSet::from([&window]));
            let due = !killed && since.is_some_and(|since| now - since >= LIMIT);
            assert_eq!(closing.late(now), due);
            let step = closing.step(&window, now);
            assert_eq!(step, if due { Step::Kill } else { Step::Ask });
            since.get_or_insert(now);
            killed |= due;
        }
    }
}
