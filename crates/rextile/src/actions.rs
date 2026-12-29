//! What can be done, and to what: one list for every front-end, so that a menu, a popout or a
//! launcher only draws it. Pure: built from the listing and the ports panes listen on.

use serde::{Deserialize, Serialize};

use crate::listing::{Listing, MinimizedEntry, SessionEntry, TabEntry, unnamed};
use rextile_pane::ipc::{ListedPort, Native};

/// Marks a host that can't be reached.
const AWAY: &str = "away";

/// Something to do, ready to run as `rextile <command>`.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct Action {
    /// What it does, the same for every target: such as `rename`.
    pub id: String,
    /// The words for `id`.
    pub label: String,
    /// What sets it apart from others of its `id` on the same target, such as a port.
    pub detail: Option<String>,
    /// What it acts on, in words; `None` for an action on nothing in particular.
    pub subject: Option<String>,
    /// What it acts on, by ID, as the listing names it.
    pub target: Option<String>,
    /// The host a new session goes on; `None` for the configured server.
    pub host: Option<String>,
    /// A Material Symbols name.
    pub icon: String,
    pub input: Input,
    /// The question to ask first, when it ends programs or forgets something.
    pub confirm: Option<String>,
    /// The `rextile` arguments. Typed input goes after them.
    pub command: Vec<String>,
    /// Whether it puts a tab on screen, which a popout would cover.
    pub shows: bool,
    /// Whether a list of every action, such as a launcher, offers it. Such a list offers what
    /// changes a session or its tabs only for the focused session.
    pub listed: bool,
}

/// An action of a server's configuration file.
#[derive(Clone, Debug)]
pub struct CustomAction {
    pub name: String,
    pub title: String,
    /// The host that has it; `None` for the configured server.
    pub host: Option<String>,
}

/// Whether a session is the listing's focused one.
#[derive(Clone, Copy, PartialEq)]
enum Focus {
    In,
    Out,
}

/// What to ask for before running it.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Input {
    None,
    /// A line of text, as one argument.
    Text {
        prompt: String,
        /// To start from; it doesn't run while the text is still this.
        initial: String,
        /// Whether it runs without any text.
        optional: bool,
    },
    /// Words, each an argument.
    Words {
        prompt: String,
    },
}

/// Every action, those on nothing in particular first.
pub fn of(listing: &Listing, ports: &[ListedPort], customs: &[CustomAction]) -> Vec<Action> {
    let mut actions = vec![new_session(None)];
    let reachable = listing.hosts.iter().filter(|h| h.connected);
    actions.extend(reachable.map(|h| new_session(Some(&h.label))));
    actions.push(Action {
        input: Input::Words {
            prompt: "label and addresses".into(),
        },
        ..Action::new("add-host", "Add host", "add", args(["add-host", "--"]))
    });

    actions.extend(customs.iter().map(custom));

    for session in &listing.sessions {
        let focus = if listing.overview.focused.as_ref() == Some(&session.session_id) {
            Focus::In
        } else {
            Focus::Out
        };
        actions.extend(on_session(session, focus));
        for (index, tab) in session.windows.iter().enumerate() {
            actions.extend(on_tab(session, tab, focus));
            let minimized = tab.minimized.iter();
            actions.extend(minimized.map(|pane| restore(session, tab, pane)));
            actions.extend(moves(listing, session, index, focus));
            // A program on several addresses, such as IPv4's and IPv6's, opens the same.
            let mut own: Vec<&ListedPort> =
                ports.iter().filter(|p| p.tab_id == tab.window_id).collect();
            own.sort_by_key(|p| p.listener.port);
            own.dedup_by_key(|p| p.listener.port);
            actions.extend(own.into_iter().map(|port| open_port(session, tab, port)));
        }
    }

    for forward in &listing.forwards {
        let local = forward.local.to_string();
        actions.push(Action {
            subject: Some(format!(
                "localhost:{local} → {}:{}",
                forward.host, forward.port
            )),
            target: Some(local.clone()),
            ..Action::new(
                "stop-forward",
                "Stop forward",
                "link_off",
                args(["unforward", &local]),
            )
        });
    }

    for host in &listing.hosts {
        let label = &host.label;
        actions.push(Action {
            detail: (!host.connected).then(|| AWAY.to_string()),
            subject: Some(label.clone()),
            target: Some(label.clone()),
            confirm: Some(format!("Remove “{label}”?")),
            ..Action::new(
                "remove-host",
                "Remove host",
                "delete",
                args(["remove-host", "--", label]),
            )
        });
    }
    actions
}

/// Moving a window of another program out of its tab, or to any other, the last shown first.
pub fn sends(listing: &Listing, native: &Native) -> Vec<Action> {
    let sessions = listing.sessions.iter();
    let tabs = sessions.flat_map(|s| s.windows.iter().map(move |tab| (s, tab)));
    let (own, mut others): (Vec<_>, Vec<_>) =
        tabs.partition(|(_, tab)| native.tab.as_ref() == Some(&tab.window_id));
    others.sort_by_key(|(_, tab)| native.last.as_ref() != Some(&tab.window_id));

    // By its address: a launcher has the focus by then.
    let window = format!("--window={}", native.window);
    let send = |detail: String, tab: &TabEntry, to: &[&str]| {
        let mut command = args(["send", &window]);
        command.extend(to.iter().map(|arg| arg.to_string()));
        Action {
            detail: Some(detail),
            ..Action::new("send", "Send window", "move_to_inbox", command)
        }
        .on(&tab.window_id, native.class.clone())
    };

    let out = own.into_iter().map(|(session, tab)| {
        let detail = format!("out of {}", tab_name(session, tab));
        send(detail, tab, &["--out"])
    });
    let into = others.into_iter().map(|(session, tab)| Action {
        shows: true,
        ..send(
            format!("to {}", tab_name(session, tab)),
            tab,
            &["--", &tab.window_id],
        )
    });
    out.chain(into).collect()
}

impl Action {
    fn new(
        id: &'static str,
        label: &'static str,
        icon: &'static str,
        command: Vec<String>,
    ) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            detail: None,
            subject: None,
            target: None,
            host: None,
            icon: icon.into(),
            input: Input::None,
            confirm: None,
            command,
            shows: false,
            listed: true,
        }
    }

    /// The `rextile` arguments with typed input; `None` when it shouldn't run with that.
    pub fn argv(&self, typed: &str) -> Option<Vec<String>> {
        let typed = typed.trim();
        let words: Vec<&str> = match &self.input {
            Input::None => vec![],
            Input::Text { optional, .. } if typed.is_empty() => {
                return optional.then(|| self.command.clone());
            }
            Input::Text { initial, .. } if typed == initial.trim() => return None,
            Input::Text { .. } => vec![typed],
            Input::Words { .. } if typed.is_empty() => return None,
            Input::Words { .. } => typed.split_whitespace().collect(),
        };

        let mut argv = self.command.clone();
        argv.extend(words.into_iter().map(String::from));
        Some(argv)
    }

    /// Listed only in the focused session.
    fn scoped(mut self, focus: Focus) -> Self {
        self.listed = focus == Focus::In;
        self
    }

    /// On `target`, which reads as `subject`.
    fn on(mut self, target: &str, subject: String) -> Self {
        self.target = Some(target.into());
        self.subject = Some(subject);
        self
    }
}

fn args<const N: usize>(args: [&str; N]) -> Vec<String> {
    args.map(String::from).to_vec()
}

fn rename(target: &str, initial: &str) -> Action {
    Action {
        input: Input::Text {
            prompt: "new name".into(),
            initial: initial.into(),
            optional: false,
        },
        // `--`: a label may start with a dash.
        ..Action::new("rename", "Rename", "edit", args(["rename", "--", target]))
    }
}

/// Back to the name Rex gives.
fn clear_name(target: &str) -> Action {
    let command = args(["rename", "--", target]);
    Action::new("clear-name", "Clear name", "backspace", command)
}

/// On the configured server, or on the host with this label.
fn new_session(host: Option<&str>) -> Action {
    let mut command = args(["new"]);
    command.extend(host.map(|h| format!("--host={h}")));
    // A label may start with a dash.
    command.push("--".into());
    Action {
        detail: host.map(|h| format!("on {h}")),
        host: host.map(String::from),
        input: Input::Text {
            prompt: "label".into(),
            initial: String::new(),
            optional: true,
        },
        shows: true,
        ..Action::new("new-session", "New session", "add", command)
    }
}

fn custom(custom: &CustomAction) -> Action {
    let host = custom.host.as_ref();
    let mut command = args(["run"]);
    command.extend(host.map(|h| format!("--host={h}")));
    command.extend(args(["--", &custom.name]));
    Action {
        label: custom.title.clone(),
        detail: host.map(|h| format!("on {h}")),
        // It may ask something, in a window.
        shows: true,
        ..Action::new("run", "Run", "bolt", command)
    }
}

/// How a session reads: its label, and its host's.
fn session_name(session: &SessionEntry) -> String {
    match &session.host {
        Some(host) => format!("{} @ {host}", session.label),
        None => session.label.clone(),
    }
}

fn tab_name(session: &SessionEntry, tab: &TabEntry) -> String {
    format!("{} · {}", tab.name, session_name(session))
}

fn on_session(session: &SessionEntry, focus: Focus) -> [Action; 4] {
    let id = &session.session_id;
    let name = session_name(session);
    [
        Action {
            shows: true,
            ..Action::new("new-tab", "New tab", "add", args(["new-tab", id]))
        },
        rename(id, &session.label),
        // Rex names every session, so one it named looks the same.
        clear_name(id),
        Action {
            confirm: Some(format!("Kill “{}” and end its programs?", session.label)),
            ..Action::new("kill", "Kill session", "close", args(["kill", id]))
        },
    ]
    .map(|action| action.on(id, name.clone()).scoped(focus))
}

fn on_tab(session: &SessionEntry, tab: &TabEntry, focus: Focus) -> Vec<Action> {
    let id = &tab.window_id;
    let name = tab_name(session, tab);
    let mut actions = vec![
        Action {
            shows: true,
            ..Action::new("show", "Show", "visibility", args(["show", id]))
        },
        rename(id, &tab.name).scoped(focus),
    ];
    if !unnamed(&tab.label) {
        actions.push(clear_name(id).scoped(focus));
    }
    actions.push(
        Action {
            confirm: Some(format!("Close “{}” and end its programs?", tab.name)),
            ..Action::new("close-tab", "Close tab", "close", args(["close-tab", id]))
        }
        .scoped(focus),
    );
    let on = |action: Action| action.on(id, name.clone());
    actions.into_iter().map(on).collect()
}

fn restore(session: &SessionEntry, tab: &TabEntry, pane: &MinimizedEntry) -> Action {
    let id = &pane.layer_id;
    Action {
        shows: true,
        ..Action::new(
            "restore",
            "Restore pane",
            "open_in_full",
            args(["show", id]),
        )
    }
    .on(id, format!("{} · {}", pane.name, tab_name(session, tab)))
}

/// Moving the session's tab at `index` beside its neighbours, or to another session on its server.
fn moves(listing: &Listing, session: &SessionEntry, index: usize, focus: Focus) -> Vec<Action> {
    let tabs = &session.windows;
    let tab = &tabs[index];
    let id = &tab.window_id;
    let before = |tab: &TabEntry| args(["move-tab", id, "--before", &tab.window_id]);
    let mut moves = Vec::new();

    if let Some(previous) = index.checked_sub(1).map(|i| &tabs[i]) {
        moves.push(Action::new(
            "move-left",
            "Move left",
            "arrow_back",
            before(previous),
        ));
    }
    if index + 1 < tabs.len() {
        // Before the one after the next; past the last, to the end.
        let command = tabs.get(index + 2).map_or(args(["move-tab", id]), before);
        moves.push(Action::new(
            "move-right",
            "Move right",
            "arrow_forward",
            command,
        ));
    }

    let others = listing
        .sessions
        .iter()
        .filter(|other| other.session_id != session.session_id && server(other) == server(session));
    moves.extend(others.map(|other| Action {
        detail: Some(format!("to {}", session_name(other))),
        shows: true,
        ..Action::new(
            "move-to",
            "Move to session",
            "drive_file_move",
            args(["move-tab", id, "--to", &other.session_id]),
        )
    }));

    let name = tab_name(session, tab);
    let on = |action: Action| action.on(id, name.clone()).scoped(focus);
    moves.into_iter().map(on).collect()
}

/// The server holding a session, by host label; `None` for the configured one.
fn server(session: &SessionEntry) -> Option<&str> {
    match session.relayed {
        true => None,
        false => session.host.as_deref(),
    }
}

/// Here: the daemon forwards it first when the pane is on another machine.
fn open_port(session: &SessionEntry, tab: &TabEntry, port: &ListedPort) -> Action {
    let program = port.program.as_ref().map(|p| format!(" · {p}"));
    let command = args(["open", "--block", &port.block, &port.url]);
    Action {
        detail: Some(format!(
            ":{}{}",
            port.listener.port,
            program.unwrap_or_default()
        )),
        ..Action::new("open-port", "Open port", "open_in_browser", command)
    }
    .on(&tab.window_id, tab_name(session, tab))
}

#[cfg(test)]
mod tests;
