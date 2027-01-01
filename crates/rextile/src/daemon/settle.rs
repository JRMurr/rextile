//! Tells when the daemon is at rest: it took in all that Rex and the window manager had to tell,
//! and nothing it asked of either is yet to come.
//!
//! Both are sent a mark, which comes back after all they told before it. Once a round of marks
//! brought nothing else in, nothing is on its way.
//!
//! Then the daemon looks at everything anew, as if no event had told of it: what one told too
//! early, or not at all, is put right then, whether or not someone waits to hear of it.

use std::collections::BTreeSet;
use std::future::pending;
use std::time::Duration;

use anyhow::Result;
use serde_json::Value;
use tokio::net::unix::OwnedWriteHalf;
use tokio::time::{Instant, sleep_until};

use super::Daemon;
use super::serve::answer;
use crate::wm::Zoom;

/// How long nothing comes in before the daemon looks by itself: not after each of many things
/// that come in a row, as while a window is dragged.
const QUIET: Duration = Duration::from_millis(100);

/// How many looks in a row may find something to do. Past that, the daemon and something else
/// undo each other, and it leaves the windows be until more comes in.
const MOST_LOOKS: u32 = 8;

#[derive(Default)]
pub(super) struct Settling {
    /// Who waits to hear that the daemon is at rest.
    waiting: Vec<OwnedWriteHalf>,
    round: Option<Round>,
    marks: u64,
    /// How much the daemon took in so far, besides marks.
    taken: u64,
    /// When it is to look by itself, after that.
    due: Option<Instant>,
    /// How much it had taken in as it last came to rest.
    rested: Option<u64>,
    /// The looks in a row that found something to do.
    looks: u32,
}

/// Marks sent, and not all back.
struct Round {
    mark: u64,
    /// The window manager's is yet to come.
    wm: bool,
    /// The hosts whose mark is yet to come, by key.
    hosts: BTreeSet<String>,
    /// How much the daemon had taken in as they were sent.
    taken: u64,
}

/// What the window manager shows: each window's address, tab and whether it fills that, the
/// focused window and the tabs on screen.
#[derive(PartialEq)]
struct Sight {
    windows: BTreeSet<(String, Option<String>, bool)>,
    focused: Option<String>,
    shown: BTreeSet<String>,
}

impl Round {
    fn is_over(&self) -> bool {
        !self.wm && self.hosts.is_empty()
    }
}

impl Settling {
    /// The daemon took something in that it may act on.
    pub(super) fn took(&mut self) {
        self.taken += 1;
        self.due = Some(Instant::now() + QUIET);
    }

    /// Ends once the daemon is to look by itself: nobody waits for it, so there is no hurry.
    pub(super) async fn quiet(&self) {
        let idle = self.waiting.is_empty() && self.round.is_none() && !self.is_rested();
        match self.due.filter(|_| idle) {
            Some(at) => sleep_until(at).await,
            None => pending().await,
        }
    }

    /// It was quiet for long enough.
    pub(super) fn waited(&mut self) {
        self.due = None;
    }

    /// Tell `client` once the daemon is at rest, as of now.
    pub(super) fn wait(&mut self, client: OwnedWriteHalf) {
        self.waiting.push(client);
        // A round under way started before this was asked.
        self.round = None;
        self.rested = None;
    }

    fn is_rested(&self) -> bool {
        self.rested == Some(self.taken)
    }

    fn rests(&mut self) {
        self.rested = Some(self.taken);
        self.looks = 0;
    }

    pub(super) fn wm_marked(&mut self, mark: u64) {
        if let Some(round) = self.round.as_mut().filter(|round| round.mark == mark) {
            round.wm = false;
        }
    }

    pub(super) fn host_marked(&mut self, host: &str, mark: u64) {
        if let Some(round) = self.round.as_mut().filter(|round| round.mark == mark) {
            round.hosts.remove(host);
        }
    }
}

impl Daemon {
    /// What the daemon waits for, if anything.
    pub(super) fn unsettled(&self) -> Option<String> {
        let connecting = |(key, host): (&String, &super::hosts::Host)| {
            (host.control.is_none() && !host.away).then(|| format!("{key} is yet to be read"))
        };
        if let Some(why) = self.hosts.hosts.iter().find_map(connecting) {
            return Some(why);
        }
        if let Some(why) = self.changes.unanswered() {
            return Some(why);
        }
        if let Some(block) = self.spawning.keys().next() {
            return Some(format!("the window of {block} is yet to open"));
        }
        let closing = self.closing.len();
        (closing > 0).then(|| format!("{closing} windows are yet to close"))
    }

    /// Come to rest, if nothing is on its way, and tell those who wait for that. To be run
    /// whenever the daemon took something in.
    pub(super) async fn rest(&mut self) {
        if self.settling.is_rested() {
            return;
        }

        if let Some(round) = &mut self.settling.round {
            let hosts = &self.hosts.hosts;
            // One that went away sends none back.
            round
                .hosts
                .retain(|key| hosts.get(key).is_some_and(|host| host.control.is_some()));
            if !round.is_over() {
                return;
            }
            let quiet = round.taken == self.settling.taken;
            self.settling.round = None;
            if quiet && self.unsettled().is_none() {
                match self.looks_settled().await {
                    Ok(true) => return self.tell_settled(Ok(Value::Null)).await,
                    Ok(false) if self.settling.looks < MOST_LOOKS => {
                        self.settling.looks += 1;
                        self.settling.took();
                    }
                    Ok(false) => {
                        let restless = anyhow::anyhow!("the windows don't come to rest");
                        return self.tell_settled(Err(restless)).await;
                    }
                    Err(err) => return self.tell_settled(Err(err)).await,
                }
            }
        }

        // Whatever ends the wait is taken in, which leads here again.
        if self.unsettled().is_some() {
            return;
        }
        // It looks once it was quiet for a while.
        if self.settling.waiting.is_empty() && self.settling.due.is_some() {
            return;
        }
        if let Err(err) = self.mark().await {
            self.tell_settled(Err(err)).await;
        }
    }

    /// Look at everything anew, as if no event had told of it, and do what that takes. Whether it
    /// took nothing: a missed event may delay the daemon, but not leave it at rest out of line.
    async fn looks_settled(&mut self) -> Result<bool> {
        let before = self.sight().await?;
        self.sync().await?;
        self.look().await?;
        self.zoomed().await?;
        self.rearranged().await?;
        // As its event would tell.
        let focused = self.wm.focused().await?;
        let class = focused.map(|window| window.class).unwrap_or_default();
        self.focused(&class).await?;
        Ok(self.unsettled().is_none() && self.sight().await? == before)
    }

    /// What the window manager shows, as far as the daemon changes it.
    async fn sight(&self) -> Result<Sight> {
        let windows = self.wm.windows().await?;
        let placed = windows
            .into_iter()
            .map(|w| (w.address, w.hidden, w.zoom == Zoom::In));
        Ok(Sight {
            windows: placed.collect(),
            focused: self.wm.focused().await?.map(|window| window.address),
            shown: self.wm.shown_tabs().await?,
        })
    }

    /// Start a round of marks.
    async fn mark(&mut self) -> Result<()> {
        self.settling.marks += 1;
        let mark = self.settling.marks;
        self.wm.mark(mark).await?;

        let mut hosts = BTreeSet::new();
        for (key, host) in &self.hosts.hosts {
            let Some(control) = &host.control else {
                continue;
            };
            // Lost: it is away by now.
            if control.mark(mark).await.is_ok() {
                hosts.insert(key.clone());
            }
        }
        self.settling.round = Some(Round {
            mark,
            wm: true,
            hosts,
            taken: self.settling.taken,
        });
        Ok(())
    }

    /// The daemon is at rest, or can't get there.
    async fn tell_settled(&mut self, settled: Result<Value>) {
        self.settling.rests();
        let why = settled.as_ref().err().map(|err| format!("{err:#}"));
        if let Some(why) = &why {
            eprintln!("rextile: {why}");
        }
        for mut client in std::mem::take(&mut self.settling.waiting) {
            let settled = match &why {
                Some(why) => Err(anyhow::anyhow!("{why}")),
                None => Ok(Value::Null),
            };
            // Whoever asked may be gone.
            drop(answer(&mut client, settled).await);
        }
    }
}

#[cfg(test)]
mod tests {
    use tokio::time::timeout;

    use crate::daemon::rig::{BLOCK, Rig, SESSION, TAB, one_session};
    use crate::model::{block_class, workspace};
    use crate::testing::{Answer, Speed, moment};
    use rextile_ipc::{Request, send};

    /// Longer than the daemon takes over anything it can do by itself.
    const MOMENTS: usize = 20;

    async fn unsettled() -> Option<String> {
        let why = send(&Request::Unsettled).await.unwrap();
        why.as_str().map(str::to_string)
    }

    #[tokio::test]
    async fn is_at_rest_once_rex_was_read() {
        let rig = Rig::start("rest-read", one_session).await;

        rig.settle().await;

        let listing = send(&Request::Ls).await.unwrap().to_string();
        assert!(listing.contains(SESSION), "{listing}");
    }

    #[tokio::test]
    async fn is_not_at_rest_while_a_window_is_yet_to_open() {
        let rig = Rig::start("rest-window", one_session).await;
        rig.settle().await;
        rig.wm.set_speed(Speed::Held);
        send(&Request::Show(TAB.into())).await.unwrap();

        let settled = tokio::spawn(send(&Request::Settle));
        for _ in 0..MOMENTS {
            moment().await;
        }
        assert!(!settled.is_finished(), "at rest without its window");
        let why = unsettled().await.expect("something to wait for");
        assert!(why.contains(BLOCK), "{why}");

        rig.wm.arrive(0);
        timeout(crate::testing::PATIENCE, settled)
            .await
            .expect("at rest by now")
            .unwrap()
            .unwrap();
        let tab = workspace(SESSION, TAB);
        assert!(rig.wm.classes(&tab).contains(&block_class(BLOCK)));
        assert_eq!(unsettled().await, None);
    }

    #[tokio::test]
    async fn is_not_at_rest_while_rex_is_yet_to_answer() {
        let rig = Rig::start("rest-answer", |method, payload| match method {
            "session.focus_block" => Answer::Silence,
            _ => one_session(method, payload),
        })
        .await;
        rig.settle().await;
        // Its window gets the focus, which Rex is told.
        send(&Request::Show(TAB.into())).await.unwrap();

        let settled = tokio::spawn(send(&Request::Settle));
        for _ in 0..MOMENTS {
            moment().await;
        }
        assert!(!settled.is_finished(), "at rest without Rex's answer");
        let why = unsettled().await.expect("something to wait for");
        assert!(why.contains("Rex"), "{why}");
    }
}
