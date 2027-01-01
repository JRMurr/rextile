//! The CLI's requests: list, show and hide tabs, and create or kill sessions and tabs.

use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines};
use tokio::net::UnixStream;
use tokio::net::unix::{OwnedReadHalf, OwnedWriteHalf};
use tokio::sync::{broadcast, mpsc, watch};

use super::Daemon;
use super::arrange::{AFTER, BEFORE, direction_name};
use super::change::{After, Outcome, Reveal, Then, Toggle};
use super::operate;
use crate::actions;
use crate::listing::SessionEntry;
use crate::model::{Direction, LOCAL, class_block, workspace};
use rex_client::control::unless_lost;
use rextile_ipc::{MoveTab, NewSession, Rename, Reply, Request, Side};

const SHELL_FLAVOR: &str = "com.superlogical.terminal.shell";
/// How long a CLI client may take to send its request.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(2);
/// How long a closed block can be brought back; its program runs on meanwhile. Rex allows 10
/// minutes at most.
const UNDOABLE: Duration = Duration::from_secs(5 * 60);

/// What a show request does to a tab.
#[derive(Clone, Copy)]
enum Visibility {
    Shown,
    Hidden,
    /// Shown if hidden, hidden if shown.
    Flipped,
}

/// A window Rex created.
#[derive(serde::Deserialize)]
struct NewWindow {
    window_id: Option<String>,
}

/// The layout of a new tab: one shell, on `host` if given, else on the server.
fn shell(host: Option<&str>) -> Value {
    let mut block = json!({"flavor": SHELL_FLAVOR});
    if let Some(host) = host {
        block["host"] = json!(host);
    }
    json!({"block": block})
}

pub(super) async fn answer(client: &mut OwnedWriteHalf, result: Result<Value>) -> Result<()> {
    let reply = match result {
        Ok(value) => Reply::Ok(value),
        Err(err) => Reply::Error(format!("{err:#}")),
    };
    let line = serde_json::to_string(&reply)? + "\n";
    client.write_all(line.as_bytes()).await?;
    Ok(())
}

/// Write the state now and at each change, until the client leaves. A slow one skips to the
/// newest.
async fn stream_state(
    mut state: watch::Receiver<String>,
    mut requests: Lines<BufReader<OwnedReadHalf>>,
    mut client: OwnedWriteHalf,
) {
    loop {
        let line = state.borrow_and_update().clone() + "\n";
        if client.write_all(line.as_bytes()).await.is_err() {
            return;
        }
        tokio::select! {
            changed = state.changed() => if changed.is_err() { return },
            // It has nothing more to ask: this is it hanging up.
            _ = requests.next_line() => return,
        }
    }
}

/// Write each event, until the client leaves. A slow one misses what it fell behind by.
async fn stream_events(
    mut events: broadcast::Receiver<String>,
    mut requests: Lines<BufReader<OwnedReadHalf>>,
    mut client: OwnedWriteHalf,
) {
    loop {
        let event = tokio::select! {
            event = events.recv() => event,
            _ = requests.next_line() => return,
        };
        let line = match event {
            Ok(line) => line + "\n",
            Err(broadcast::error::RecvError::Lagged(_)) => continue,
            Err(broadcast::error::RecvError::Closed) => return,
        };
        if client.write_all(line.as_bytes()).await.is_err() {
            return;
        }
    }
}

/// A CLI client that sent its request.
pub(super) struct Asked {
    line: String,
    lines: Lines<BufReader<OwnedReadHalf>>,
    write: OwnedWriteHalf,
}

/// Read a client's request beside the daemon's loop, which one that is slow to ask would hold up.
pub(super) fn read(stream: UnixStream, asked: mpsc::UnboundedSender<Asked>) {
    tokio::spawn(async move {
        let (read, write) = stream.into_split();
        let mut lines = BufReader::new(read).lines();
        let line = tokio::time::timeout(REQUEST_TIMEOUT, lines.next_line()).await;
        match line.context("timed out").and_then(|line| Ok(line?)) {
            Ok(Some(line)) => drop(asked.send(Asked { line, lines, write })),
            // It hung up.
            Ok(None) => {}
            Err(err) => eprintln!("rextile: CLI request: {err:#}"),
        }
    });
}

impl Daemon {
    pub(super) async fn serve(&mut self, asked: Asked) -> Result<()> {
        let Asked {
            line,
            lines,
            mut write,
        } = asked;

        let request = serde_json::from_str::<Request>(&line);
        // What only asks how things are changes nothing.
        let asks = matches!(
            request,
            Ok(Request::Ls | Request::Settle | Request::Unsettled)
        );
        if !asks {
            self.settling.took();
        }

        let reply = match request {
            Ok(Request::Subscribe) => {
                tokio::spawn(stream_state(self.state.subscribe(), lines, write));
                return Ok(());
            }
            Ok(Request::Events) => {
                tokio::spawn(stream_events(self.events.subscribe(), lines, write));
                return Ok(());
            }
            Ok(Request::Operations(block)) => {
                tokio::spawn(operate::stream(self.operated.add(block), lines, write));
                return Ok(());
            }
            // Forwarding and copying take a while: the daemon goes on meanwhile.
            Ok(Request::Open(open)) => {
                let opening = self.opening(open);
                tokio::spawn(async move {
                    let opened = async { opening?.run().await }.await;
                    answer(&mut write, opened.map(|()| Value::Null)).await
                });
                return Ok(());
            }
            Ok(Request::Prompt(key)) => match self.prompts.take(&key) {
                Some(asked) => {
                    tokio::spawn(asked.ask(lines, write));
                    return Ok(());
                }
                None => Err(anyhow!("no question {key}")),
            },
            Ok(Request::Run(run)) => {
                let running = self.running(run).await;
                self.finish_later(write, async move { running?.await });
                return Ok(());
            }
            Ok(Request::RexKey) => {
                let leading = self.leading().await;
                tokio::spawn(async move {
                    let led = async { leading?.await }.await;
                    answer(&mut write, led.map(|()| Value::Null)).await
                });
                return Ok(());
            }
            Ok(Request::Wait(block)) => return self.wait(block, lines, write).await,
            Ok(Request::Settle) => {
                self.settling.wait(write);
                return Ok(());
            }
            Ok(Request::Unsettled) => Ok(json!(self.unsettled())),
            // Asking every pane for its ports takes a while too.
            Ok(Request::Ports) => {
                let ports = self.ports();
                tokio::spawn(async move { answer(&mut write, Ok(json!(ports.await))).await });
                return Ok(());
            }
            Ok(Request::Actions) => {
                let (listing, ports, customs) = (self.listing(), self.ports(), self.customs());
                // Now: the focus can move on while the ports come. Without such a window, none.
                let native = self.native().await.ok();
                tokio::spawn(async move {
                    let (ports, customs) = tokio::join!(ports, customs);
                    let mut actions = actions::of(&listing, &ports, &customs);
                    actions.extend(native.iter().flat_map(|n| actions::sends(&listing, n)));
                    answer(&mut write, Ok(json!(actions))).await
                });
                return Ok(());
            }
            Ok(request) => {
                let outcome = self.handle(request).await;
                let Some((made, then)) = self.follow_up(outcome, Then::Answer(write)) else {
                    return Ok(());
                };
                self.end(made, then).await;
                return Ok(());
            }
            Err(err) => Err(anyhow!("bad request: {err}")),
        };
        answer(&mut write, reply).await
    }

    pub(super) async fn handle(&mut self, request: Request) -> Result<Outcome> {
        let done = match request {
            Request::Show(layer) if self.sessions.minimized(&layer).is_some() => {
                return self.bring_back(&layer).await;
            }
            Request::NewTab(target) => return self.new_tab(&target).await,
            Request::CloseTab(tab) => return self.close_tab(&tab).await,
            Request::MoveTab(moving) => return self.move_tab(moving).await,
            Request::Split(side) => return self.split(self.focused_block().await?, side).await,
            Request::Close => return self.close(self.focused_block().await?).await,
            Request::UndoClose => return self.undo_close().await,
            Request::Float | Request::Zoom | Request::Minimize => {
                let (session, block) = self.focused_block().await?;
                let toggle = match request {
                    Request::Float => Toggle::Float(block),
                    Request::Zoom => Toggle::Zoom(block),
                    _ => Toggle::Minimize(block),
                };
                return self.toggle(session, toggle).await;
            }
            Request::Restore => {
                let (session, tab) = self.restored_tab().await?;
                return self.toggle(session, Toggle::Restore(tab)).await;
            }
            request => self.handle_now(request).await,
        };
        done.map(Outcome::Done)
    }

    async fn handle_now(&mut self, request: Request) -> Result<Value> {
        match request {
            Request::Ls => {
                self.look().await?;
                Ok(self.list())
            }
            Request::Subscribe | Request::Events | Request::Operations(_) => {
                unreachable!("serve streams these")
            }
            Request::Show(target) => self.set(Some(&target), Visibility::Shown).await,
            Request::Hide(target) => self.set(Some(&target), Visibility::Hidden).await,
            Request::Toggle(target) => self.set(target.as_deref(), Visibility::Flipped).await,
            Request::New(new) => self.create(new).await,
            Request::Kill(target) => self.kill(&target).await,
            Request::Rename(rename) => self.rename(rename).await,
            Request::Back => self.back().await,
            Request::Native => Ok(json!(self.native().await?)),
            Request::Send(send) => self.send(send).await,
            Request::CopyMode(operation) => self.operate(operation).await,
            Request::Resized => {
                unless_lost(self.rearranged().await)?;
                Ok(Value::Null)
            }
            Request::Open(_)
            | Request::Prompt(_)
            | Request::Run(_)
            | Request::RexKey
            | Request::Wait(_)
            | Request::Settle
            | Request::Unsettled
            | Request::Ports
            | Request::Actions => {
                unreachable!("serve does these apart")
            }
            Request::NewTab(_)
            | Request::CloseTab(_)
            | Request::MoveTab(_)
            | Request::Split(_)
            | Request::Close
            | Request::UndoClose
            | Request::Float
            | Request::Zoom
            | Request::Minimize
            | Request::Restore => unreachable!("handle does these"),
            Request::Picker => Ok(json!(self.picker)),
            Request::Forwards => Ok(json!(self.listed_forwards())),
            Request::AddHost(host) => {
                let host = json!({"host": {"label": host.label, "endpoints": host.endpoints}});
                self.rex(LOCAL)?.call("hosts.put", host).await
            }
            Request::RemoveHost(label) => {
                let id = self
                    .hosts
                    .find(&label)
                    .with_context(|| format!("no host {label}"))?;
                let id = json!({"id": id});
                self.rex(LOCAL)?.call("hosts.remove", id).await
            }
            Request::Unforward(local) => {
                self.forwards.stop(local)?;
                Ok(Value::Null)
            }
        }
    }

    /// Show or hide a target's tab.
    async fn set(&mut self, target: Option<&str>, visibility: Visibility) -> Result<Value> {
        let target = self.target(target)?;
        self.apply(target, visibility).await
    }

    async fn apply(&mut self, target: String, visibility: Visibility) -> Result<Value> {
        let show = match visibility {
            Visibility::Shown => true,
            Visibility::Hidden => false,
            Visibility::Flipped => !self.wm.shown_tabs().await?.contains(&target),
        };
        if !show {
            self.bare = None;
            self.wm.hide(&target).await?;
            return Ok(json!({"workspace": target, "shown": false}));
        }

        self.show(target).await
    }

    /// Show a tab, by its workspace, with its windows.
    pub(super) async fn show(&mut self, target: String) -> Result<Value> {
        // Before its windows open: Hyprland gives the focus back to the tab on screen when they
        // were started, which would show that one again.
        self.show_landing(&target).await?;
        self.last.set(&target);
        self.opened.insert(target.clone());
        self.sync().await?;
        self.note_bare(&target);
        Ok(json!({"workspace": target, "shown": true}))
    }

    /// Change a session on Rex, and take in the outcome.
    pub(super) async fn change<T: DeserializeOwned>(
        &mut self,
        session: &str,
        method: &str,
        args: Value,
    ) -> Result<T> {
        let host = self.host_of(session);
        let changed = self.rex(&host)?.call(method, args).await?;
        self.take_in(&host, session).await?;
        Ok(changed)
    }

    /// Read a changed session and bring the windows in line, now: Rex's event for the change
    /// names the revision read here, so it's skipped.
    pub(super) async fn take_in(&mut self, host: &str, session: &str) -> Result<()> {
        self.refresh(host, session).await?;
        self.sync().await
    }

    /// Create a session with one shell on its host, and show it.
    async fn create(&mut self, new: NewSession) -> Result<Value> {
        #[derive(serde::Deserialize)]
        struct Created {
            session_id: String,
            initial_windows: Vec<NewWindow>,
        }

        let mut params = json!({"initial_windows": [{"layout": shell(None)}]});
        if let Some(label) = new.label {
            params["label"] = json!(label);
        }
        let host = match &new.host {
            None => LOCAL.to_string(),
            Some(name) => self
                .hosts
                .find(name)
                .context(format!("no host {name}"))?
                .into(),
        };
        let rex = self
            .rex(&host)
            .with_context(|| format!("{} is away", self.name(&host)))?;
        let created: Created = rex.call("session.create", params).await?;
        let window = created
            .initial_windows
            .first()
            .and_then(|w| w.window_id.clone())
            .context("session.create returned no window")?;

        let tab = workspace(&created.session_id, &window);
        self.refresh(&host, &created.session_id).await?;
        self.show(tab).await
    }

    /// Open a tab with one shell in a session, on the host its blocks run on, and show it.
    async fn new_tab(&mut self, target: &str) -> Result<Outcome> {
        let session = self.session_of(target)?;
        let host = self.sessions[&session].runs_on();
        let args = json!({"session_id": session, "layout": shell(host)});
        let after = After::NewTab(self.on_screen().await?);
        self.send_change(&session, "session.new_window", args, after)
            .await
    }

    /// Destroy a session; its windows close when Rex reports it gone.
    async fn kill(&mut self, target: &str) -> Result<Value> {
        let session = killed(&self.listing().sessions, target)?;
        self.rex_for(&session)?
            .call::<Value>("session.destroy", json!({"session_id": session}))
            .await?;
        Ok(json!({"session_id": session}))
    }

    /// Close a tab and its blocks, ending their programs.
    async fn close_tab(&mut self, tab: &str) -> Result<Outcome> {
        let session = self.session_with(tab)?;
        let args = json!({"session_id": session, "window_id": tab});
        self.send_change(&session, "session.close_window", args, After::Nothing)
            .await
    }

    /// Move a tab within its session, or to another on the same server, showing it there.
    async fn move_tab(&mut self, MoveTab { tab, before, to }: MoveTab) -> Result<Outcome> {
        let session = self.session_with(&tab)?;
        let Some(to) = to else {
            let args = json!({"session_id": session, "window_id": tab, "before_window_id": before});
            return self
                .send_change(&session, "session.move_window", args, After::Nothing)
                .await;
        };

        let to = self.session_of(&to)?;
        anyhow::ensure!(
            self.host_of(&to) == self.host_of(&session),
            "{to} is on another server than {tab}"
        );
        let args = json!({
            "session_id": session,
            "window_id": tab,
            "to_session_id": to,
            "before_window_id": before,
            "focus": true,
        });
        let after = After::Transfer {
            focused: self.focused_block().await.ok().map(|(_, block)| block),
            reveal: Reveal {
                tab: workspace(&to, &tab),
                was: self.on_screen().await?,
            },
            to,
        };
        self.send_change(&session, "session.transfer_window", args, after)
            .await
    }

    /// Focus the pane that had it in a tab just moved, or else its first: none gets it by moving
    /// into a tab on screen.
    pub(super) async fn refocus(&self, tab: &str, focused: Option<String>) -> Result<()> {
        let Some((_, window)) = self.sessions.at(tab) else {
            return Ok(());
        };
        let focused = focused.filter(|block| window.drawn().any(|b| b == block));
        let rexs = window.focused.as_ref();
        let block = focused.as_ref().or(rexs).or_else(|| window.drawn().next());
        // One that is yet to open takes it by itself.
        match block.and_then(|block| self.window_of(block)) {
            Some(window) => self.wm.focus_on_screen(tab, &window.address).await,
            None => Ok(()),
        }
    }

    /// Label a tab, if the target is one's ID, or else a session.
    async fn rename(&mut self, Rename { target, label }: Rename) -> Result<Value> {
        let session = self.session_of(&target)?;
        let (method, args) = if self.sessions.tab(&target).is_some() {
            (
                "session.set_window_label",
                json!({"session_id": session, "window_id": target, "label": label}),
            )
        } else {
            (
                "session.set_label",
                json!({"session_id": session, "label": label}),
            )
        };

        self.change(&session, method, args).await
    }

    /// Have Rex open a shell beside a session's block, on the host it runs on.
    pub(super) async fn split(
        &mut self,
        (session, block): (String, String),
        side: Side,
    ) -> Result<Outcome> {
        let host = self.sessions[&session]
            .relayed
            .get(&block)
            .map(String::as_str);
        let args = split_args(&session, &block, host, side);
        self.send_waiting_focus(&session).await;
        self.send_change(&session, "session.new_split", args, After::Split)
            .await
    }

    /// Move the focused window to its block's tab, and show the tab.
    async fn back(&mut self) -> Result<Value> {
        let (session, block) = self.focused_block().await?;
        let (_, tab) = self
            .sessions
            .holding(&block)
            .with_context(|| format!("no tab holds {block}"))?;
        let home = workspace(&session, &tab.id);
        let address = self
            .windows
            .iter()
            .find(|w| class_block(&w.class).as_ref() == Some(&block))
            .with_context(|| format!("no window shows {block}"))?
            .address
            .clone();

        self.wm.move_to(&address, &home).await?;
        self.floated.displaced(&address);
        self.apply(home, Visibility::Shown).await
    }

    /// Close a session's block. Rex holds it a while, for `undo_close`.
    pub(super) async fn close(&mut self, (session, block): (String, String)) -> Result<Outcome> {
        let host = self.host_of(&session);
        // Rex holds a closed block only for a client in its session, and until that leaves.
        self.rex(&host)?
            .call::<Value>("session.attach", json!({"session_id": session}))
            .await?;
        let args = json!({
            "session_id": session,
            "block_id": block,
            "undoable_for_secs": UNDOABLE.as_secs(),
        });
        let sent = self
            .send_change(&session, "block.close", args, After::Close)
            .await?;
        // Now, for an undo that comes right after it.
        self.closed.push(host);
        Ok(sent)
    }

    /// Bring back the block closed last, and show its tab.
    async fn undo_close(&mut self) -> Result<Outcome> {
        const METHOD: &str = "client.undo_close";
        let after = After::UndoClose(self.on_screen().await?);
        let host = self.closed.pop().context("nothing closed to bring back")?;
        // Of which session, only the answer tells.
        self.send_to(host, "", METHOD, json!({}), after).await
    }

    /// The focused window's block, and the session holding it.
    pub(super) async fn focused_block(&self) -> Result<(String, String)> {
        let window = self.wm.focused().await?.context("no focused window")?;
        let block = class_block(&window.class).context("the focused window isn't a Rex pane")?;
        let (session, _) = self
            .sessions
            .holding(&block)
            .with_context(|| format!("no tab holds {block}"))?;
        Ok((session.id.clone(), block))
    }

    /// The ID of the session a target names, or of the tab's session.
    fn session_of(&self, target: &str) -> Result<String> {
        if let Some((session, _)) = self.sessions.tab(target) {
            return Ok(session.id.clone());
        }
        named(&self.listing().sessions, target)
    }

    /// The ID of the session holding the tab with this ID.
    fn session_with(&self, tab: &str) -> Result<String> {
        let (session, _) = self
            .sessions
            .tab(tab)
            .with_context(|| format!("no tab {tab}"))?;
        Ok(session.id.clone())
    }

    /// The workspace of the tab a target names: by its ID, or a session's active tab. Without a
    /// target, the last shown tab's.
    pub(super) fn target(&self, target: Option<&str>) -> Result<String> {
        let Some(target) = target else {
            return self.sessions.last_shown(self.last.get());
        };

        let session = self.session_of(target)?;
        if self.sessions.tab(target).is_some() {
            return Ok(workspace(&session, target));
        }
        let active = self.sessions[&session]
            .active_tab()
            .with_context(|| format!("{target} has no tabs"))?;
        Ok(workspace(&session, &active.id))
    }
}

/// The session `target` names for a kill. A tab is refused, rather than ending its whole session.
fn killed(sessions: &[SessionEntry], target: &str) -> Result<String> {
    let mut tabs = sessions.iter().flat_map(|s| &s.windows);
    if tabs.any(|w| w.window_id == target) {
        bail!("{target} is a tab; kill takes a session");
    }
    named(sessions, target)
}

/// The ID of the one session `target` names: by ID, label, or `label @ host` as `ls` prints it.
fn named(sessions: &[SessionEntry], target: &str) -> Result<String> {
    if sessions.iter().any(|s| s.session_id == target) {
        return Ok(target.to_string());
    }

    let matching: Vec<&SessionEntry> = sessions
        .iter()
        .filter(|s| s.label == target || located(s) == target)
        .collect();
    match matching.as_slice() {
        [] => bail!("no session {target}"),
        [one] => Ok(one.session_id.clone()),
        several => {
            let names: Vec<String> = several
                .iter()
                .map(|s| format!("{} ({})", located(s), s.session_id))
                .collect();
            bail!("{target} names several sessions: {}", names.join(", "))
        }
    }
}

/// A session's label with its host, as `ls` prints it.
fn located(session: &SessionEntry) -> String {
    match &session.host {
        Some(host) => format!("{} @ {host}", session.label),
        None => session.label.clone(),
    }
}

/// `session.new_split`'s arguments: a shell on `side` of `block`, focused.
fn split_args(session: &str, block: &str, host: Option<&str>, side: Side) -> Value {
    let (direction, half) = match side {
        Side::Left => (Direction::Horizontal, BEFORE),
        Side::Right => (Direction::Horizontal, AFTER),
        Side::Up => (Direction::Vertical, BEFORE),
        Side::Down => (Direction::Vertical, AFTER),
    };
    json!({
        "session_id": session,
        "anchor_id": block,
        "direction": direction_name(direction),
        "side": half,
        "layout": shell(host),
        "focus": true,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(id: &str, label: &str, host: Option<&str>, tab: &str) -> SessionEntry {
        SessionEntry {
            session_id: id.into(),
            ..crate::listing::tests::session(
                label,
                host,
                vec![crate::listing::tests::tab(tab, "", vec![])],
            )
        }
    }

    #[test]
    fn a_session_is_named_by_id_label_or_label_at_host() {
        let sessions = [
            entry("session:a", "work", None, "window:1"),
            entry("session:b", "work", Some("attic"), "window:2"),
            entry("session:c", "play", None, "window:3"),
        ];
        assert_eq!(named(&sessions, "session:b").unwrap(), "session:b");
        assert_eq!(named(&sessions, "play").unwrap(), "session:c");
        assert_eq!(named(&sessions, "work @ attic").unwrap(), "session:b");
    }

    #[test]
    fn a_repeated_label_is_refused_and_kill_refuses_a_tab() {
        let sessions = [
            entry("session:a", "work", None, "window:1"),
            entry("session:b", "work", Some("attic"), "window:2"),
        ];
        let tab = killed(&sessions, "window:1").unwrap_err().to_string();
        assert!(tab.contains("tab"), "{tab}");

        let repeated = named(&sessions, "work").unwrap_err().to_string();
        assert!(
            repeated.contains("session:a") && repeated.contains("work @ attic"),
            "{repeated}"
        );
    }

    /// A label names a session only when no other has it.
    #[hegel::test]
    fn a_label_needs_exactly_one_match(tc: hegel::TestCase) {
        use hegel::generators::{sampled_from, vecs};

        let picks: Vec<(&str, Option<&str>)> = tc.draw(vecs(sampled_from(vec![
            ("work", None),
            ("work", Some("attic")),
            ("play", None),
            ("play", Some("studio")),
        ])));
        let sessions: Vec<SessionEntry> = picks
            .iter()
            .enumerate()
            .map(|(i, (label, host))| {
                entry(
                    &format!("session:{i}"),
                    label,
                    *host,
                    &format!("window:{i}"),
                )
            })
            .collect();
        let label = tc.draw(sampled_from(vec!["work", "play"]));

        let matching: Vec<&SessionEntry> = sessions.iter().filter(|s| s.label == label).collect();
        match named(&sessions, label) {
            Ok(id) => {
                assert_eq!(matching.len(), 1);
                assert_eq!(id, matching[0].session_id);
            }
            Err(_) => assert_ne!(matching.len(), 1),
        }
    }

    const ATTIC: &str = "host:01a293f3-4180-7fe9-b3b1-44ebb34e044f";

    #[test]
    fn a_shell_runs_on_the_host_asked() {
        let flavor = json!({"flavor": SHELL_FLAVOR});
        assert_eq!(shell(None), json!({"block": flavor}));
        let flavor = json!({"flavor": SHELL_FLAVOR, "host": ATTIC});
        assert_eq!(shell(Some(ATTIC)), json!({"block": flavor}));
    }

    #[test]
    fn splits_put_the_shell_on_the_side_asked() {
        let cases = [
            (Side::Left, "horizontal", "before"),
            (Side::Right, "horizontal", "after"),
            (Side::Up, "vertical", "before"),
            (Side::Down, "vertical", "after"),
        ];
        for (side, direction, half) in cases {
            assert_eq!(
                split_args("session:a", "block:1", Some(ATTIC), side),
                json!({
                    "session_id": "session:a",
                    "anchor_id": "block:1",
                    "direction": direction,
                    "side": half,
                    "layout": shell(Some(ATTIC)),
                    "focus": true,
                }),
                "{side:?}"
            );
        }
    }
}
