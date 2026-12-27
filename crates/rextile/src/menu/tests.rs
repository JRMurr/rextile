use hegel::generators::{integers, vecs};

use super::*;
use crate::actions;
use crate::daemon::rig::{PICKER, Rig, one_session};
use crate::listing::tests::{hiding, session, tab};
use crate::listing::{self, ForwardEntry, HostEntry, SessionEntry};
use crate::testing::scratch;
use rextile_pane::ipc::{ListedPort, Listener};

const ATTIC: &str = "attic";

/// How a scripted pick answers, given the entries.
type Answer = Box<dyn Fn(&[String]) -> Option<String>>;

/// Picks by a predicate on each prompt's entries, in order, and records the prompts.
struct Script {
    answers: Vec<Answer>,
    prompts: Vec<(String, Vec<String>)>,
}

impl Script {
    fn new(answers: Vec<Answer>) -> Self {
        Self {
            answers: answers.into_iter().rev().collect(),
            prompts: Vec::new(),
        }
    }
}

impl Pick for Script {
    fn pick(&mut self, prompt: &str, entries: &[String]) -> Option<String> {
        self.prompts.push((prompt.to_string(), entries.to_vec()));
        let answer = self.answers.pop().expect("an unexpected prompt");
        answer(entries)
    }
}

/// The first entry containing `text`.
fn containing(text: &'static str) -> Answer {
    Box::new(move |entries| entries.iter().find(|e| e.contains(text)).cloned())
}

fn typed(text: &'static str) -> Answer {
    Box::new(move |_| Some(text.to_string()))
}

/// Yes when asked, otherwise a word.
fn agree() -> Answer {
    Box::new(|entries| {
        let answer = if entries.is_empty() { "x" } else { YES };
        Some(answer.to_string())
    })
}

fn dismissed() -> Answer {
    Box::new(|_| None)
}

fn sessions() -> Vec<SessionEntry> {
    let mut logs = tab("window:2", "logs", vec![]);
    logs.shown = true;
    vec![
        session("work", None, vec![tab("window:1", "editor", vec![]), logs]),
        session("play", Some(ATTIC), vec![tab("window:3", "main", vec![])]),
    ]
}

fn state(sessions: Vec<SessionEntry>) -> listing::Listing {
    let hosts = vec![HostEntry {
        label: ATTIC.into(),
        connected: true,
    }];
    let forward = ForwardEntry {
        local: 3001,
        host: ATTIC.into(),
        port: 3000,
    };
    listing::Listing::new(true, hosts, sessions, vec![forward], None)
}

fn port(session: &SessionEntry, tab_id: &str, number: u16, block: &str) -> ListedPort {
    ListedPort {
        block: block.into(),
        session: session.label.clone(),
        session_id: session.session_id.clone(),
        tab: "editor".into(),
        tab_id: tab_id.into(),
        host: session.host.clone(),
        listener: Listener {
            port: number,
            address: "127.0.0.1".into(),
        },
        url: format!("http://localhost:{number}/"),
        program: Some("vite".into()),
    }
}

/// What the daemon would give: its `ls` as the menu reads it, and its catalog.
fn served(state: &listing::Listing, ports: &[ListedPort]) -> (Listing, Vec<Action>) {
    let listing = serde_json::from_value(serde_json::to_value(state).unwrap()).unwrap();
    (listing, actions::of(state, ports, &[]))
}

fn walk_with(
    state: &listing::Listing,
    ports: &[ListedPort],
    answers: Vec<Answer>,
) -> (Option<Vec<String>>, Script) {
    let (listing, actions) = served(state, ports);
    let mut script = Script::new(answers);
    let args = choose(Some(&listing), &actions, &mut script);
    (args, script)
}

fn walk(answers: Vec<Answer>) -> (Option<Vec<String>>, Script) {
    let sessions = sessions();
    let ports = [port(&sessions[0], "window:1", 5173, "block:7")];
    walk_with(&state(sessions), &ports, answers)
}

fn argv(args: &[&str]) -> Option<Vec<String>> {
    Some(args.iter().map(|a| a.to_string()).collect())
}

#[test]
fn the_top_lists_sessions_then_actions_then_verbs() {
    let (_, script) = walk(vec![dismissed()]);
    let top = &script.prompts[0].1;
    let rest: Vec<&str> = top[2..].iter().map(String::as_str).collect();
    assert_eq!(
        rest,
        [
            "New session",
            "New session on attic",
            "Add host",
            "New tab…",
            "Rename…",
            "Clear name…",
            "Kill session…",
            "Close tab…",
            "Move right…",
            "Open port…",
            "Move left…",
            "Stop forward…",
            "Remove host…",
        ]
    );
    assert!(top.iter().any(|e| e.contains("play @ attic")), "{top:?}");
    assert!(top.iter().any(|e| e.contains("work  ·")), "{top:?}");
}

#[test]
fn a_tab_reads_by_its_name() {
    let work = session(
        "work",
        None,
        vec![tab("window:1", "Window 0a1b2c3d", vec![])],
    );
    let name = work.windows[0].name.clone();
    let (_, script) = walk_with(
        &state(vec![work]),
        &[],
        vec![containing("Rename"), dismissed()],
    );
    let entries = &script.prompts[1].1;
    assert!(entries.contains(&format!("{name} · work")), "{entries:?}");
}

#[test]
fn a_one_tab_session_toggles_at_once() {
    let (args, _) = walk(vec![containing("play")]);
    assert_eq!(args, argv(&[TOGGLE, "session:play"]));
}

#[test]
fn a_session_with_tabs_lists_them() {
    let (args, script) = walk(vec![containing("work"), containing("editor")]);
    assert_eq!(args, argv(&[TOGGLE, "window:1"]));
    assert_eq!(script.prompts[1].1.len(), 2);
}

#[test]
fn marks_what_is_shown() {
    let (_, script) = walk(vec![containing("work"), dismissed()]);
    let top = &script.prompts[0].1;
    let marked = |lines: &[String], text| {
        lines
            .iter()
            .any(|e| e.starts_with(SHOWN) && e.contains(text))
    };
    assert!(marked(top, "work"), "{top:?}");
    assert!(!marked(top, "play"), "{top:?}");
    assert!(marked(&script.prompts[1].1, "logs"));
}

#[test]
fn new_session_takes_a_typed_label() {
    let (args, script) = walk(vec![containing("New session"), typed("  build ")]);
    assert_eq!(args, argv(&["new", "--", "build"]));
    assert_eq!(script.prompts[1], ("label".to_string(), vec![]));

    let (args, _) = walk(vec![containing("New session"), typed("")]);
    assert_eq!(args, argv(&["new", "--"]));

    let (args, _) = walk(vec![containing("on attic"), typed("build")]);
    assert_eq!(args, argv(&["new", "--host=attic", "--", "build"]));
}

#[test]
fn a_verb_lists_its_targets() {
    let (args, script) = walk(vec![
        containing("Close tab"),
        containing("logs"),
        containing(YES),
    ]);
    assert_eq!(args, argv(&["close-tab", "window:2"]));
    assert_eq!(script.prompts[1].0, "Close tab");
    assert_eq!(script.prompts[1].1, ["editor · work", "logs · work"]);
}

#[test]
fn verbs_change_the_focused_session_only() {
    let targets = |verb| {
        walk(vec![containing(verb), dismissed()]).1.prompts[1]
            .1
            .clone()
    };
    assert_eq!(targets("New tab"), ["work"]);
    assert_eq!(targets("Kill"), ["work"]);
    assert_eq!(targets("Rename"), ["work", "editor · work", "logs · work"]);
    assert_eq!(targets("Close tab"), ["editor · work", "logs · work"]);
}

#[test]
fn kill_asks_first() {
    let kill = |answer| walk(vec![containing("Kill"), containing("work"), answer]).0;
    assert_eq!(kill(containing(YES)), argv(&["kill", "session:work"]));
    assert_eq!(kill(containing(NO)), None);
    assert_eq!(kill(dismissed()), None);
    assert_eq!(kill(typed("sure")), None);

    let (_, script) = walk(vec![containing("Kill"), containing("work"), dismissed()]);
    assert_eq!(script.prompts[2].0, "Kill “work” and end its programs?");
}

#[test]
fn renames_a_session_or_one_of_its_tabs() {
    let (args, script) = walk(vec![
        containing("Rename"),
        containing("work"),
        typed(" build "),
    ]);
    assert_eq!(args, argv(&["rename", "--", "session:work", "build"]));
    assert_eq!(script.prompts[2].1, Vec::<String>::new());

    let (args, _) = walk(vec![
        containing("Rename"),
        containing("logs"),
        typed("tail"),
    ]);
    assert_eq!(args, argv(&["rename", "--", "window:2", "tail"]));

    for untouched in ["", "logs"] {
        let (args, _) = walk(vec![
            containing("Rename"),
            containing("logs"),
            typed(untouched),
        ]);
        assert_eq!(args, None, "{untouched:?}");
    }

    let (args, _) = walk(vec![containing("Clear name"), containing("logs")]);
    assert_eq!(args, argv(&["rename", "--", "window:2"]), "Rex's own name");
}

#[test]
fn closing_a_tab_asks_first() {
    let close = |answer| walk(vec![containing("Close tab"), containing("editor"), answer]).0;
    assert_eq!(close(containing(YES)), argv(&["close-tab", "window:1"]));
    assert_eq!(close(containing(NO)), None);
}

#[test]
fn opens_a_port_and_stops_a_forward() {
    let (args, script) = walk(vec![containing("Open port"), containing("5173")]);
    assert_eq!(
        args,
        argv(&["open", "--block", "block:7", "http://localhost:5173/"])
    );
    assert_eq!(script.prompts[1].1, [":5173 · vite · editor · work"]);

    let (args, _) = walk(vec![containing("Stop forward"), containing("3001")]);
    assert_eq!(args, argv(&["unforward", "3001"]));
}

#[test]
fn adds_a_host_at_its_addresses_and_removes_one_after_asking() {
    let (args, _) = walk(vec![
        containing("Add host"),
        typed(" den  den.tail1234.ts.net unix:///tmp/den.sock "),
    ]);
    assert_eq!(
        args,
        argv(&[
            "add-host",
            "--",
            "den",
            "den.tail1234.ts.net",
            "unix:///tmp/den.sock"
        ])
    );

    let remove = |answer| walk(vec![containing("Remove host"), containing(ATTIC), answer]).0;
    assert_eq!(remove(containing(YES)), argv(&["remove-host", "--", ATTIC]));
    assert_eq!(remove(containing(NO)), None);
}

#[test]
fn dismissing_or_an_unknown_line_does_nothing() {
    assert_eq!(walk(vec![dismissed()]).0, None);
    assert_eq!(walk(vec![typed("nonsense")]).0, None);
    assert_eq!(walk(vec![containing("Rename"), typed("nonsense")]).0, None);
    assert_eq!(
        walk(vec![containing("Rename"), containing("work"), dismissed()]).0,
        None
    );
}

#[test]
fn offline_shows_one_line_and_does_nothing() {
    let mut script = Script::new(vec![containing(OFFLINE)]);
    assert_eq!(choose(None, &[], &mut script), None);
    assert_eq!(script.prompts[0].1, [OFFLINE]);
}

#[test]
fn repeated_labels_stay_apart() {
    let mut twin = session("work", None, vec![]);
    twin.session_id = "session:twin".into();
    let (listing, _) = served(&state(vec![session("work", None, vec![]), twin]), &[]);
    assert_eq!(session_lines(&listing).len(), 2);
}

#[test]
fn the_picker_command_gets_entries_and_prompt() {
    let mut picker = Picker {
        command: r#"grep -x "$REXTILE_PROMPT""#.to_string(),
    };
    let entries = ["a".to_string(), "b".to_string()];
    assert_eq!(picker.pick("b", &entries), Some("b".into()));
    assert_eq!(picker.pick("c", &entries), None);
}

/// Sessions of repeating labels and tabs of repeating names, with ports of repeating numbers.
fn draw_state(tc: &hegel::TestCase) -> (listing::Listing, Vec<ListedPort>) {
    let shapes: Vec<usize> = tc.draw(vecs(integers::<usize>().max_value(3)).max_size(4));
    let mut ids = 0..;
    let mut sessions = Vec::new();
    let mut ports = Vec::new();
    for (n, tabs) in shapes.into_iter().enumerate() {
        let tabs: Vec<_> = (0..tabs)
            .map(|_| tab(&format!("window:{}", ids.next().unwrap()), "Shell", vec![]))
            .collect();
        let mut session = session("work", None, tabs);
        session.session_id = format!("session:{n}");
        for tab in &session.windows {
            let numbers: Vec<u16> =
                tc.draw(vecs(integers::<u16>().min_value(1).max_value(3)).max_size(3));
            for (i, number) in numbers.into_iter().enumerate() {
                ports.push(port(
                    &session,
                    &tab.window_id,
                    number,
                    &format!("block:{i}"),
                ));
            }
        }
        sessions.push(session);
    }
    (state(sessions), ports)
}

#[hegel::test]
fn each_target_line_picks_its_own_action(tc: hegel::TestCase) {
    let (state, ports) = draw_state(&tc);
    let (listing, actions) = served(&state, &ports);
    let listed: Vec<Action> = actions.iter().filter(|a| a.listed).cloned().collect();

    for (verb, first) in verb_lines(&listed) {
        let lines = target_lines(&listed, &first.id);
        let mut read: Vec<&String> = lines.iter().map(|(line, _)| line).collect();
        read.sort();
        read.dedup();
        assert_eq!(read.len(), lines.len(), "{verb}: {lines:?}");

        for (line, action) in &lines {
            let line = line.clone();
            let mut script = Script::new(vec![
                Box::new({
                    let verb = verb.clone();
                    move |_| Some(verb.clone())
                }),
                Box::new(move |_| Some(line.clone())),
                agree(),
                agree(),
            ]);
            let args = choose(Some(&listing), &actions, &mut script).unwrap();
            assert!(args.starts_with(&action.command), "{args:?} {action:?}");
        }
    }
}

#[tokio::test]
async fn picks_with_the_daemons_picker_unless_told_otherwise() {
    let dir = scratch("menu-picker");
    let own = dir.join("rextile/config.toml");
    std::fs::create_dir_all(own.parent().unwrap()).unwrap();
    std::fs::write(&own, "menu = 'fuzzel --dmenu'").unwrap();
    // SAFETY: nextest runs each test in its own process, and nothing else reads the
    // environment yet.
    unsafe { std::env::set_var("XDG_CONFIG_HOME", &dir) };
    unsafe { std::env::set_var("XDG_RUNTIME_DIR", &dir) };
    assert_eq!(
        Picker::find(None).await.unwrap().command,
        "fuzzel --dmenu",
        "no daemon"
    );

    let _rig = Rig::start("menu-daemon", one_session).await;
    assert_eq!(Picker::find(None).await.unwrap().command, PICKER);

    let given = dir.join("given.toml");
    std::fs::write(&given, "menu = 'bemenu'").unwrap();
    let picker = Picker::find(Some(&given)).await.unwrap();
    assert_eq!(picker.command, "bemenu");
}

#[test]
fn restores_a_minimized_pane() {
    let tabs = vec![hiding("window:1", "editor", "tests", None)];
    let state = state(vec![session("work", None, tabs)]);
    let answers = vec![
        containing("Restore pane"),
        containing("tests · editor · work"),
    ];
    let (args, _) = walk_with(&state, &[], answers);
    assert_eq!(args, argv(&["show", "layer:1"]));
}

fn native(tab: Option<&str>, last: Option<&str>) -> Native {
    Native {
        window: "0xf".into(),
        class: "firefox".into(),
        tab: tab.map(str::to_string),
        last: last.map(str::to_string),
    }
}

fn send_from(native: &Native, answer: Answer) -> (Option<Place>, Vec<String>) {
    let (listing, _) = served(&state(sessions()), &[]);
    let mut script = Script::new(vec![answer]);
    let place = destination(&listing, native, &mut script);
    (place, script.prompts.remove(0).1)
}

#[test]
fn a_window_can_go_to_any_tab_the_last_shown_first() {
    let (place, entries) = send_from(&native(None, Some("window:3")), containing("editor"));
    assert_eq!(place, Some(Place::Tab("window:1".into())));
    assert_eq!(
        entries,
        ["  play @ attic · main", "  work · editor", "● work · logs"]
    );
    let (place, _) = send_from(&native(None, None), dismissed());
    assert_eq!(place, None);
}

#[test]
fn a_window_in_a_tab_can_leave_it_or_go_to_another() {
    let there = native(Some("window:2"), Some("window:2"));
    let (place, entries) = send_from(&there, containing(OUT));
    assert_eq!(place, Some(Place::Out));
    assert_eq!(entries, [OUT, "  work · editor", "  play @ attic · main"]);
}

/// Every tab can be picked, whatever sessions and tabs are called.
#[hegel::test]
fn each_tab_has_a_line_of_its_own(tc: hegel::TestCase) {
    let names = ["work", "work · logs", "logs", "Out of this tab"];
    let name =
        |tc: &hegel::TestCase| names[tc.draw(integers::<usize>().max_value(names.len() - 1))];
    let tabs = tc.draw(integers::<usize>().min_value(1).max_value(6));
    let ids: Vec<String> = (0..tabs).map(|n| format!("window:{n}")).collect();
    let sessions = ids
        .iter()
        .map(|id| session(name(&tc), None, vec![tab(id, name(&tc), vec![])]))
        .collect();
    let (listing, _) = served(&state(sessions), &[]);

    let picked: std::collections::BTreeSet<String> = (0..tabs)
        .map(|n| {
            let nth: Answer = Box::new(move |entries| entries.get(n).cloned());
            match destination(&listing, &native(None, None), &mut Script::new(vec![nth])) {
                Some(Place::Tab(tab)) => tab,
                other => panic!("{other:?}"),
            }
        })
        .collect();
    assert_eq!(picked, ids.into_iter().collect());
}
