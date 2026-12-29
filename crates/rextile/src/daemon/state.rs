//! The daemon's state as `ls --json` and `watch` give it.

use serde_json::{Value, json};

use std::collections::BTreeSet;
use std::process::Stdio;

use tokio::io::AsyncWriteExt;
use tokio::process::Command;

use super::Daemon;
use crate::events::{self, Event};
use crate::listing::{
    BlockEntry, HostEntry, Listing, MinimizedEntry, Notice, SessionEntry, TabEntry, tab_name,
};
use crate::model::{Float, LOCAL, Session, Window, workspace};
use crate::status::Status;

/// Names the event to the hook.
const HOOK_EVENT_VAR: &str = "REXTILE_EVENT";

/// The state events were last told from.
pub(super) struct Told {
    listing: Listing,
    /// Keys of the hosts that hadn't been read by then.
    unread: BTreeSet<String>,
}

impl Daemon {
    /// Send the state to the clients that follow it, if it changed.
    pub(super) fn publish(&mut self) {
        let listing = self.listing();
        self.tell(&listing);

        let state = json!(listing).to_string();
        self.state.send_if_modified(|held| {
            let changed = *held != state;
            *held = state;
            changed
        });
    }

    /// Every session, its tabs and their blocks: what `ls` and `watch` give.
    pub(super) fn list(&self) -> Value {
        json!(self.listing())
    }

    pub(super) fn listing(&self) -> Listing {
        let sessions = self.sessions.values().map(|s| self.list_session(s));
        let hosts = self.hosts.hosts.values().filter_map(|host| {
            Some(HostEntry {
                label: host.label.clone()?,
                connected: host.control.is_some(),
            })
        });
        Listing::new(
            self.rex(LOCAL).is_ok(),
            hosts.collect(),
            sessions.collect(),
            self.listed_forwards(),
            self.last.get(),
        )
    }

    fn list_session(&self, session: &Session) -> SessionEntry {
        // Where its programs run: the server holding it, or the one host it relays to.
        let relayed = session.runs_on().filter(|_| session.host == LOCAL);
        let host = relayed.unwrap_or(&session.host);
        let windows = session.windows.iter().map(|w| self.list_tab(session, w));
        SessionEntry {
            session_id: session.id.clone(),
            label: session.label.clone(),
            host: self.hosts.hosts.get(host).and_then(|h| h.label.clone()),
            relayed: relayed.is_some(),
            windows: windows.collect(),
        }
    }

    pub(super) fn list_tab(&self, session: &Session, window: &Window) -> TabEntry {
        let workspace = workspace(&session.id, &window.id);
        let blocks: Vec<BlockEntry> = window.blocks.iter().map(|id| self.list_block(id)).collect();
        let status = Status::of(blocks.iter().flat_map(|b| &b.records));
        let mut reports = window.blocks.iter().filter_map(|id| self.reports.get(id));
        let unseen_done = reports.any(|r| r.unseen_done);
        TabEntry {
            window_id: window.id.clone(),
            label: window.label.clone(),
            name: tab_name(&window.label, &blocks),
            notice: Notice::of(status, unseen_done, &blocks),
            blocks,
            status,
            active: session.active_window.as_ref() == Some(&window.id),
            opened: self.opened.contains(&workspace),
            shown: self.shown.contains(&workspace),
            unseen_done,
            workspace,
            minimized: self.list_minimized(window),
        }
    }

    fn list_minimized(&self, window: &Window) -> Vec<MinimizedEntry> {
        // A layer's blocks come together.
        let layers = window.minimized.chunk_by(|a, b| a.layer == b.layer);
        let entry = |layer: &[Float]| {
            let blocks = layer.iter().map(|float| self.list_block(&float.block));
            let mut reports = layer.iter().filter_map(|f| self.reports.get(&f.block));
            let unseen_done = reports.any(|r| r.unseen_done);
            MinimizedEntry::new(&layer[0].layer, blocks.collect(), unseen_done)
        };
        layers.rev().map(entry).collect()
    }

    fn list_block(&self, id: &str) -> BlockEntry {
        let reports = self.reports.get(id).cloned().unwrap_or_default();
        BlockEntry {
            block_id: id.into(),
            title: reports.title,
            records: reports.records.into_values().collect(),
        }
    }

    /// Send what happened since the state last told, and run the hook on it.
    fn tell(&mut self, listing: &Listing) {
        let hosts = self.hosts.hosts.iter();
        let unread: BTreeSet<String> = hosts
            .filter(|(_, host)| !host.loaded)
            .map(|(key, _)| key.clone())
            .collect();
        if unread.contains(LOCAL) {
            return;
        }

        let now = Told {
            listing: listing.clone(),
            unread,
        };
        let Some(told) = self.told.replace(now) else {
            return;
        };
        for event in events::between(&self.without_first_reads(told, listing), listing) {
            let line = json!(event).to_string();
            if let Some(hook) = &self.hook {
                tokio::spawn(hook_run(hook.clone(), event, line.clone()));
            }
            // Nobody follows them: no matter.
            let _ = self.events.send(line);
        }
    }

    /// What was told, as if it held what `now` has of the hosts not read by then: that was
    /// there before, and is no news.
    fn without_first_reads(&self, told: Told, now: &Listing) -> Listing {
        let Told {
            mut listing,
            unread,
        } = told;
        let known: BTreeSet<String> = listing
            .sessions
            .iter()
            .map(|s| s.session_id.clone())
            .collect();
        let first_read = now.sessions.iter().filter(|session| {
            let held = &self.sessions[&session.session_id];
            unread.contains(&held.host) && !known.contains(&session.session_id)
        });
        listing.sessions.extend(first_read.cloned());

        for (key, host) in &self.hosts.hosts {
            if host.loaded && !unread.contains(key) {
                continue;
            }
            let was = listing.hosts.iter_mut();
            for entry in was.filter(|h| Some(&h.label) == host.label.as_ref()) {
                entry.connected = host.control.is_some();
            }
        }
        listing
    }
}

/// Run the hook on one event, and report how it failed.
async fn hook_run(hook: String, event: Event, line: String) {
    let name = event.name();
    let run = async {
        let mut child = Command::new("sh")
            .args(["-c", &hook])
            .env(HOOK_EVENT_VAR, name)
            .stdin(Stdio::piped())
            .spawn()?;
        let mut stdin = child.stdin.take().expect("piped");
        stdin.write_all(line.as_bytes()).await?;
        drop(stdin);
        child.wait().await
    };
    match run.await {
        Ok(status) if status.success() => {}
        Ok(status) => eprintln!("rextile: hook on {name}: {status}"),
        Err(err) => eprintln!("rextile: hook on {name}: {err}"),
    }
}
