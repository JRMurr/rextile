use clap::{CommandFactory, FromArgMatches, Parser};
use hegel::generators::{integers, sampled_from, vecs};

use super::*;
use crate::listing::tests::{session, tab};
use crate::listing::{ForwardEntry, HostEntry};
use rextile_pane::ipc::{Listener, Native};

const ATTIC: &str = "attic";
/// Input as a person might type it.
const TYPED: &str = "build server";
/// What puts a tab on screen.
const SHOWING: [&str; 5] = ["show", "new-tab", "new-session", "move-to", "run"];
const ENDING: [&str; 3] = ["kill", "close-tab", "remove-host"];
/// What changes a session or its tabs.
const CHANGING: [&str; 8] = [
    "new-tab",
    "rename",
    "clear-name",
    "kill",
    "close-tab",
    "move-left",
    "move-right",
    "move-to",
];

fn listing(sessions: Vec<SessionEntry>) -> Listing {
    let hosts = vec![HostEntry {
        label: ATTIC.into(),
        connected: true,
    }];
    let forward = ForwardEntry {
        local: 5174,
        host: ATTIC.into(),
        port: 5173,
    };
    Listing::new(true, hosts, sessions, vec![forward], None)
}

fn port(session: &SessionEntry, tab: &TabEntry) -> ListedPort {
    ListedPort {
        block: "block:7".into(),
        session: session.label.clone(),
        session_id: session.session_id.clone(),
        tab: tab.name.clone(),
        tab_id: tab.window_id.clone(),
        host: session.host.clone(),
        listener: Listener {
            port: 5173,
            address: "127.0.0.1".into(),
        },
        url: "http://localhost:5173".into(),
        program: Some("vite".into()),
    }
}

fn draw_listing(tc: &hegel::TestCase) -> Listing {
    let shapes: Vec<usize> = tc.draw(vecs(integers::<usize>().max_value(3)).max_size(4));
    let mut ids = 0..;
    let sessions = shapes.into_iter().enumerate().map(|(n, tabs)| {
        let tabs =
            (0..tabs).map(|_| tab(&format!("window:{}", ids.next().unwrap()), "Shell", vec![]));
        let remote = tc.draw(integers::<u8>().max_value(1)) == 1;
        session(&format!("s{n}"), remote.then_some(ATTIC), tabs.collect())
    });
    let mut sessions: Vec<SessionEntry> = sessions.collect();

    // Any tab, or none, shown.
    let tabs = sessions.iter_mut().flat_map(|s| &mut s.windows);
    let shown = tc.draw(integers::<usize>().max_value(ids.start));
    if let Some(tab) = tabs.into_iter().nth(shown) {
        tab.shown = true;
    }
    listing(sessions)
}

/// The command line it runs as, given typed input.
fn argv(action: &Action) -> Vec<String> {
    let mut argv = vec!["rextile".to_string()];
    argv.extend(action.argv(TYPED).expect("runs with input"));
    argv
}

#[hegel::test]
fn every_action_runs_as_a_command_the_cli_takes(tc: hegel::TestCase) {
    let listing = draw_listing(&tc);
    let ports: Vec<ListedPort> = listing
        .sessions
        .iter()
        .flat_map(|s| s.windows.iter().map(move |t| port(s, t)))
        .collect();

    // Once: building it takes far longer than parsing.
    let mut cli = crate::Cli::command();
    for action in of(&listing, &ports, &[]) {
        let argv = argv(&action);
        let parsed = cli
            .try_get_matches_from_mut(&argv)
            .and_then(|matches| crate::Cli::from_arg_matches(&matches));
        if let Err(err) = parsed {
            panic!("{argv:?}: {err}");
        }
    }
}

#[hegel::test]
fn every_session_and_tab_can_be_renamed_and_ended(tc: hegel::TestCase) {
    let listing = draw_listing(&tc);
    let actions = of(&listing, &[], &[]);
    let has = |id: &str, target: &str| {
        actions
            .iter()
            .any(|a| a.id == id && a.target.as_deref() == Some(target))
    };

    for session in &listing.sessions {
        assert!(has("rename", &session.session_id));
        assert!(has("kill", &session.session_id));
        assert!(has("new-tab", &session.session_id));
        for tab in &session.windows {
            assert!(has("show", &tab.window_id));
            assert!(has("rename", &tab.window_id));
            assert!(has("close-tab", &tab.window_id));
        }
    }
}

#[hegel::test]
fn only_what_ends_or_forgets_asks_first(tc: hegel::TestCase) {
    let listing = draw_listing(&tc);
    for action in of(&listing, &[], &[]) {
        assert_eq!(
            action.confirm.is_some(),
            ENDING.contains(&action.id.as_str()),
            "{action:?}"
        );
    }
}

#[hegel::test]
fn only_a_new_session_runs_without_the_input_it_asks_for(tc: hegel::TestCase) {
    let blank = tc.draw(sampled_from(vec!["", " ", "\t "]));
    let listing = draw_listing(&tc);
    for action in of(&listing, &[], &[]) {
        let asks = action.input != Input::None;
        let runs = !asks || action.id == "new-session";
        let argv = action.argv(blank);
        assert_eq!(argv, runs.then(|| action.command.clone()), "{action:?}");
    }
}

/// Also under a title a program padded.
#[hegel::test]
fn an_untouched_rename_never_runs(tc: hegel::TestCase) {
    let title = tc.draw(sampled_from(vec!["vim", "vim ", " vim  notes "]));
    let mut listing = draw_listing(&tc);
    let tabs = listing.sessions.iter_mut().flat_map(|s| &mut s.windows);
    tabs.for_each(|tab| tab.name = title.into());

    for action in of(&listing, &[], &[]) {
        let Input::Text { initial, .. } = &action.input else {
            continue;
        };
        if initial.is_empty() {
            continue;
        }
        assert_eq!(action.argv(initial), None, "{action:?}");
    }
}

#[hegel::test]
fn says_what_puts_a_tab_on_screen(tc: hegel::TestCase) {
    let listing = draw_listing(&tc);
    for action in of(&listing, &[], &[]) {
        let shows = SHOWING.contains(&action.id.as_str());
        assert_eq!(action.shows, shows, "{action:?}");
    }
}

#[test]
fn only_a_name_someone_gave_can_be_cleared() {
    let tabs = vec![
        tab("window:1", "Shell", vec![]),
        tab("window:2", "logs", vec![]),
    ];
    let actions = of(&listing(vec![session("work", None, tabs)]), &[], &[]);

    let clear: Vec<&Action> = actions.iter().filter(|a| a.id == "clear-name").collect();
    let commands: Vec<&Vec<String>> = clear.iter().map(|a| &a.command).collect();
    assert_eq!(
        commands,
        [
            &["rename", "--", "session:work"],
            &["rename", "--", "window:2"]
        ]
    );
}

#[hegel::test]
fn no_two_actions_read_the_same(tc: hegel::TestCase) {
    let listing = draw_listing(&tc);
    let actions = of(&listing, &[], &[]);
    let mut read: Vec<_> = actions
        .iter()
        .map(|a| (&a.label, &a.detail, &a.subject, &a.target))
        .collect();
    let all = read.len();
    read.sort();
    read.dedup();
    assert_eq!(read.len(), all);
}

#[hegel::test]
fn lists_change_the_focused_session_only(tc: hegel::TestCase) {
    let listing = draw_listing(&tc);
    let focused = listing.overview.focused.clone();
    let tabs: Vec<(&String, &String)> = listing
        .sessions
        .iter()
        .flat_map(|s| s.windows.iter().map(move |t| (&t.window_id, &s.session_id)))
        .collect();

    for action in of(&listing, &[], &[]) {
        let target = action.target.as_ref();
        let on_tab = tabs.iter().find(|(tab, _)| Some(*tab) == target);
        let session = match on_tab {
            Some((_, session)) => Some(*session),
            None => target,
        };
        let in_focus = session.is_some() && session == focused.as_ref();
        let scoped = CHANGING.contains(&action.id.as_str());
        assert_eq!(action.listed, !scoped || in_focus, "{action:?}");
    }
}

#[test]
fn a_tab_moves_beside_its_neighbours() {
    let tabs = ["window:1", "window:2", "window:3"].map(|id| tab(id, "Shell", vec![]));
    let actions = of(
        &listing(vec![session("work", None, tabs.to_vec())]),
        &[],
        &[],
    );
    let command = |id: &str, tab: &str| {
        let found = actions
            .iter()
            .find(|a| a.id == id && a.target.as_deref() == Some(tab));
        found.map(|a| a.command.clone())
    };

    assert_eq!(command("move-left", "window:1"), None);
    assert_eq!(
        command("move-right", "window:1"),
        Some(args(["move-tab", "window:1", "--before", "window:3"]))
    );
    assert_eq!(
        command("move-left", "window:2"),
        Some(args(["move-tab", "window:2", "--before", "window:1"]))
    );
    assert_eq!(
        command("move-right", "window:2"),
        Some(args(["move-tab", "window:2"]))
    );
    assert_eq!(command("move-right", "window:3"), None);
}

#[test]
fn a_tab_moves_to_sessions_on_its_server() {
    let one = |label, host| {
        session(
            label,
            host,
            vec![tab(&format!("window:{label}"), "Shell", vec![])],
        )
    };
    let relayed = SessionEntry {
        relayed: true,
        ..one("build", Some(ATTIC))
    };
    let sessions = vec![one("work", None), relayed, one("ops", Some(ATTIC))];
    let actions = of(&listing(sessions), &[], &[]);

    let moves: Vec<_> = actions.iter().filter(|a| a.id == "move-to").collect();
    let to = |tab: &str| {
        let to = moves.iter().filter(|a| a.target.as_deref() == Some(tab));
        to.map(|a| a.command.clone()).collect::<Vec<_>>()
    };
    assert_eq!(
        to("window:work"),
        [args(["move-tab", "window:work", "--to", "session:build"])]
    );
    assert_eq!(to("window:ops"), Vec::<Vec<String>>::new());
    assert_eq!(moves[0].detail.as_deref(), Some("to build @ attic"));
}

#[test]
fn a_port_opens_here_through_its_block() {
    let work = session("work", Some(ATTIC), vec![tab("window:1", "Shell", vec![])]);
    let port = port(&work, &work.windows[0]);
    let actions = of(&listing(vec![work]), &[port], &[]);

    let open = actions.iter().find(|a| a.id == "open-port").unwrap();
    assert_eq!(open.target.as_deref(), Some("window:1"));
    assert_eq!(open.detail.as_deref(), Some(":5173 · vite"));
    assert_eq!(
        open.command,
        ["open", "--block", "block:7", "http://localhost:5173"]
    );
}

#[test]
fn a_rename_starts_from_the_name_shown() {
    let work = session(
        "work",
        None,
        vec![tab("window:1", "Window 0a1b2c3d", vec![])],
    );
    let name = work.windows[0].name.clone();
    let actions = of(&listing(vec![work]), &[], &[]);

    let rename = actions
        .iter()
        .find(|a| a.id == "rename" && a.target.as_deref() == Some("window:1"))
        .unwrap();
    assert_eq!(
        rename.input,
        Input::Text {
            prompt: "new name".into(),
            initial: name,
            optional: false,
        }
    );
}

#[test]
fn a_port_on_two_addresses_opens_once() {
    let work = session("work", None, vec![tab("window:1", "Shell", vec![])]);
    let v4 = port(&work, &work.windows[0]);
    let v6 = ListedPort {
        listener: Listener {
            port: 5173,
            address: "::1".into(),
        },
        ..port(&work, &work.windows[0])
    };
    let actions = of(&listing(vec![work]), &[v4, v6], &[]);

    let opens = actions.iter().filter(|a| a.id == "open-port");
    assert_eq!(opens.count(), 1);
}

#[test]
fn a_new_session_says_which_host_it_goes_on() {
    let actions = of(&listing(vec![]), &[], &[]);
    let new = actions.iter().filter(|a| a.id == "new-session");
    let hosts: Vec<_> = new.map(|a| a.host.as_deref()).collect();
    assert_eq!(hosts, [None, Some(ATTIC)]);
}

#[test]
fn a_new_session_can_be_named_like_an_option() {
    for action in of(&listing(vec![]), &[], &[]) {
        if action.id != "new-session" {
            continue;
        }
        let mut argv = vec!["rextile".to_string()];
        argv.extend(action.argv("-draft").unwrap());
        let cli = crate::Cli::try_parse_from(&argv);
        assert!(cli.is_ok(), "{argv:?}");
    }
}

#[test]
fn an_away_host_takes_no_session_and_says_it_is_away() {
    let mut listing = listing(vec![]);
    listing.hosts[0].connected = false;
    let actions = of(&listing, &[], &[]);

    let on_attic = actions
        .iter()
        .filter(|a| a.id == "new-session" && a.detail.is_some());
    assert_eq!(on_attic.count(), 0);
    let remove = actions.iter().find(|a| a.id == "remove-host").unwrap();
    assert_eq!(remove.detail.as_deref(), Some("away"));
}

#[test]
fn a_host_named_like_an_option_is_still_a_name() {
    let mut listing = listing(vec![]);
    listing.hosts[0].label = "-den".into();
    for action in of(&listing, &[], &[]) {
        let argv = argv(&action);
        let cli = crate::Cli::try_parse_from(&argv);
        assert!(cli.is_ok(), "{argv:?}");
    }
}

#[test]
fn a_forward_stops_by_its_port_here() {
    let actions = of(&listing(vec![]), &[], &[]);

    let stop = actions.iter().find(|a| a.id == "stop-forward").unwrap();
    assert_eq!(stop.command, ["unforward", "5174"]);
    assert_eq!(stop.subject.as_deref(), Some("localhost:5174 → attic:5173"));
}

#[test]
fn a_custom_action_runs_by_name_on_its_server() {
    let custom = |title: &str, name: &str, host: Option<&str>| CustomAction {
        name: name.into(),
        title: title.into(),
        host: host.map(String::from),
    };
    let customs = [
        custom("Switch branch", "checkout", None),
        custom("Deploy", "-deploy", Some(ATTIC)),
    ];
    let actions = of(&listing(vec![]), &[], &customs);

    let run: Vec<&Action> = actions.iter().filter(|a| a.id == "run").collect();
    assert_eq!(run[0].label, "Switch branch");
    assert_eq!(run[0].command, ["run", "--", "checkout"]);
    assert_eq!(run[1].detail.as_deref(), Some("on attic"));
    for action in run {
        let argv = argv(action);
        assert!(crate::Cli::try_parse_from(&argv).is_ok(), "{argv:?}");
    }
}

fn native(tab: Option<&str>, last: Option<&str>) -> Native {
    Native {
        window: "0xf".into(),
        class: "firefox".into(),
        tab: tab.map(String::from),
        last: last.map(String::from),
    }
}

#[test]
fn a_window_goes_to_any_other_tab_or_out_the_last_shown_first() {
    let tabs = ["window:1", "window:2", "window:3"].map(|id| tab(id, id, vec![]));
    let listing = listing(vec![session("work", None, tabs.to_vec())]);
    let commands = |native: &Native| -> Vec<String> {
        let sends = sends(&listing, native).into_iter();
        sends.map(|a| a.command.join(" ")).collect()
    };

    assert_eq!(
        commands(&native(None, Some("window:3"))),
        [
            "send --window=0xf -- window:3",
            "send --window=0xf -- window:1",
            "send --window=0xf -- window:2",
        ]
    );
    assert_eq!(
        commands(&native(Some("window:3"), Some("window:3"))),
        [
            "send --window=0xf --out",
            "send --window=0xf -- window:1",
            "send --window=0xf -- window:2",
        ]
    );
}

#[hegel::test]
fn every_send_runs_as_a_command_the_cli_takes(tc: hegel::TestCase) {
    let listing = draw_listing(&tc);
    for action in sends(&listing, &native(Some("window:0"), None)) {
        let argv = argv(&action);
        let cli = crate::Cli::try_parse_from(&argv);
        assert!(cli.is_ok(), "{argv:?}");
    }
}
