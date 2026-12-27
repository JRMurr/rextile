use hegel::generators::{integers, sampled_from, vecs};

use super::*;

const ATTIC: &str = "attic";
const STATES: [State; 5] = [
    State::Idle,
    State::Done,
    State::Working,
    State::Error,
    State::Blocked,
];

fn block(title: &str, state: Option<State>) -> BlockEntry {
    let record = |state| Record {
        state,
        ..Record::default()
    };
    BlockEntry {
        block_id: "block:1".into(),
        title: title.into(),
        records: state.map(record).into_iter().collect(),
    }
}

pub(crate) fn tab(id: &str, label: &str, blocks: Vec<BlockEntry>) -> TabEntry {
    let status = Status::of(blocks.iter().flat_map(|b| &b.records));
    TabEntry {
        window_id: id.into(),
        label: label.into(),
        name: tab_name(label, &blocks),
        workspace: format!("rex-{id}"),
        notice: Notice::of(status, false, &blocks),
        blocks,
        status,
        active: false,
        opened: false,
        shown: false,
        unseen_done: false,
        minimized: vec![],
    }
}

/// A tab with one minimized pane.
pub(crate) fn hiding(id: &str, label: &str, title: &str, state: Option<State>) -> TabEntry {
    let hidden = MinimizedEntry::new("layer:1", vec![block(title, state)], false);
    TabEntry {
        minimized: vec![hidden],
        ..tab(id, label, vec![block("vim", None), block(title, state)])
    }
}

pub(crate) fn reporting(id: &str, label: &str, state: State) -> TabEntry {
    tab(id, label, vec![block("", Some(state))])
}

pub(crate) fn session(label: &str, host: Option<&str>, windows: Vec<TabEntry>) -> SessionEntry {
    SessionEntry {
        session_id: format!("session:{label}"),
        label: label.into(),
        host: host.map(str::to_string),
        relayed: false,
        windows,
    }
}

fn attic(connected: bool) -> Vec<HostEntry> {
    vec![HostEntry {
        label: ATTIC.into(),
        connected,
    }]
}

fn overview(connected: bool, hosts: Vec<HostEntry>, sessions: Vec<SessionEntry>) -> Overview {
    Listing::new(connected, hosts, sessions, vec![], None).overview
}

/// Each row's kind and name.
fn lines(overview: &Overview) -> Vec<(RowKind, &str)> {
    let rows = overview.rows.iter();
    rows.map(|row| (row.kind, row.name.as_str())).collect()
}

fn text(notice: &Option<Notice>) -> Option<(Level, &str)> {
    notice.as_ref().map(|n| (n.level, n.text.as_str()))
}

#[test]
fn the_listing_names_its_version_and_forwards() {
    let forward = ForwardEntry {
        local: 5173,
        host: ATTIC.into(),
        port: 5173,
    };
    let listing = Listing::new(true, vec![], vec![], vec![forward], None);

    let json = serde_json::to_value(&listing).unwrap();
    assert_eq!(json["version"], VERSION);
    assert_eq!(json["forwards"][0]["host"], ATTIC);
}

#[test]
fn an_unnamed_tab_goes_by_its_program() {
    let editor = || block("vim", None);
    let agent = || block("Fix the login test", Some(State::Idle));

    for label in ["", "Shell", "Window 6b7b30be"] {
        assert_eq!(tab_name(label, &[editor(), agent()]), "Fix the login test");
        assert_eq!(tab_name(label, &[block("", None), editor()]), "vim");
        assert_eq!(tab_name(label, &[block("", None)]), label);
    }
    for label in [
        "Big rearch",
        "Window 6b7b30bx",
        "Window 6b7b30be2",
        "Shells",
    ] {
        assert_eq!(tab_name(label, &[agent()]), label);
    }
}

#[test]
fn a_notice_says_what_a_tab_is_up_to() {
    let notice = |state, kind, unseen| {
        let blocks = [block("", Some(state))];
        Notice::of(Status { state, kind }, unseen, &blocks)
    };
    for (state, kind, unseen, expected) in [
        (
            State::Blocked,
            None,
            false,
            (Level::NeedsUser, "Needs input"),
        ),
        (
            State::Blocked,
            Some(Kind::Permission),
            false,
            (Level::NeedsUser, "Needs approval"),
        ),
        (
            State::Blocked,
            Some(Kind::Question),
            false,
            (Level::NeedsUser, "Question"),
        ),
        (
            State::Blocked,
            Some(Kind::Auth),
            false,
            (Level::NeedsUser, "Needs sign-in"),
        ),
        (State::Error, None, true, (Level::Error, "Error")),
        (State::Working, None, true, (Level::Working, "Working")),
        (State::Done, None, true, (Level::Done, "Done")),
        (State::Idle, None, true, (Level::Done, "Done")),
        (State::Done, None, false, (Level::Quiet, "Done")),
        (State::Idle, None, false, (Level::Quiet, "Idle")),
    ] {
        let notice = notice(state, kind, unseen);
        assert_eq!(text(&notice), Some(expected), "{state:?} {kind:?} {unseen}");
    }
    assert_eq!(
        Notice::of(Status::default(), false, &[block("fish", None)]),
        None
    );
}

#[test]
fn a_row_shows_the_most_urgent_program_and_its_message() {
    let record = |state, app: &str, msg: Option<&str>| Record {
        state,
        app: Some(app.into()),
        msg: msg.map(str::to_string),
        ..Record::default()
    };
    let running = |records| BlockEntry {
        records,
        ..block("", None)
    };
    let blocks = vec![
        running(vec![record(State::Idle, "codex", Some("Ready"))]),
        running(vec![record(
            State::Working,
            "claude-code",
            Some("Reading\n  the tests "),
        )]),
    ];
    let sessions = || {
        vec![session(
            "work",
            Some(ATTIC),
            vec![tab("window:1", "Shell", blocks.clone())],
        )]
    };
    let shown = |connected| {
        let overview = overview(true, attic(connected), sessions());
        let row = overview
            .rows
            .into_iter()
            .find(|r| r.kind == RowKind::Tab)
            .unwrap();
        (row.app, row.message)
    };

    let app = Some("claude-code".to_string());
    assert_eq!(shown(true), (app.clone(), Some("Reading the tests".into())));
    // What it was doing when last heard from says nothing about now.
    assert_eq!(shown(false), (app, None));

    let silent = Row::tab(
        &sessions()[0],
        &tab("window:2", "Shell", vec![block("fish", None)]),
    );
    assert_eq!((silent.app, silent.message), (None, None));
}

#[test]
fn a_session_is_a_row_above_its_tabs() {
    let sessions = vec![
        session("tix", None, vec![tab("window:1", "Big rearch", vec![])]),
        session("empty", None, vec![]),
        session(
            "pair",
            None,
            vec![
                tab("window:2", "left", vec![]),
                tab("window:3", "right", vec![]),
            ],
        ),
    ];
    let overview = overview(true, vec![], sessions);
    assert_eq!(
        lines(&overview),
        [
            (RowKind::Host, "local"),
            (RowKind::Session, "tix"),
            (RowKind::Tab, "Big rearch"),
            (RowKind::Session, "empty"),
            (RowKind::Session, "pair"),
            (RowKind::Tab, "left"),
            (RowKind::Tab, "right"),
        ]
    );
    let targets: Vec<_> = overview.rows.iter().map(|r| r.target.as_deref()).collect();
    assert_eq!(
        targets,
        [
            None,
            Some("session:tix"),
            Some("window:1"),
            Some("session:empty"),
            Some("session:pair"),
            Some("window:2"),
            Some("window:3"),
        ]
    );
}

#[test]
fn sessions_that_need_the_user_come_first() {
    let sessions = vec![
        session(
            "quiet",
            None,
            vec![reporting("window:1", "a", State::Working)],
        ),
        session(
            "mixed",
            Some(ATTIC),
            vec![
                reporting("window:2", "b", State::Idle),
                reporting("window:3", "c", State::Blocked),
            ],
        ),
        session("other", Some(ATTIC), vec![]),
    ];
    let overview = overview(true, attic(true), sessions);
    assert_eq!(
        lines(&overview),
        [
            (RowKind::Session, "mixed"),
            (RowKind::Tab, "b"),
            (RowKind::Tab, "c"),
            (RowKind::Host, "local"),
            (RowKind::Session, "quiet"),
            (RowKind::Tab, "a"),
            (RowKind::Host, ATTIC),
            (RowKind::Session, "other"),
        ]
    );
    assert_eq!(overview.rows[0].host.as_deref(), Some(ATTIC));
}

#[test]
fn an_unreachable_server_says_so_once() {
    let blocked = |id| vec![reporting(id, "stuck", State::Blocked)];
    let sessions = || {
        vec![
            session("here", None, blocked("window:1")),
            session("there", Some(ATTIC), blocked("window:2")),
        ]
    };

    // Nothing can be done about a tab out of reach: it isn't put first or counted.
    let host_away = overview(true, attic(false), sessions());
    assert_eq!(
        lines(&host_away),
        [
            (RowKind::Session, "here"),
            (RowKind::Tab, "stuck"),
            (RowKind::Host, "local"),
            (RowKind::Host, ATTIC),
            (RowKind::Session, "there"),
            (RowKind::Tab, "stuck"),
        ]
    );
    assert_eq!(host_away.counts.needs_user, 1);
    let away: Vec<_> = host_away.rows.iter().map(|r| r.away).collect();
    assert_eq!(away, [false, false, false, true, true, true]);
    assert_eq!(
        text(&host_away.rows[3].notice),
        Some((Level::Quiet, "Disconnected"))
    );

    let alone = overview(false, vec![], sessions()[..1].to_vec());
    assert!(alone.rows.iter().all(|r| r.away));
    assert_eq!(
        text(&alone.rows[0].notice),
        Some((Level::Quiet, "Disconnected"))
    );
    assert_eq!(text(&alone.rows[1].notice), None);
}

/// A new session is made from its header.
#[test]
fn every_server_has_a_header_also_with_nothing_to_list() {
    let headers = |hosts| {
        let overview = overview(true, hosts, vec![]);
        let rows = overview.rows.into_iter();
        rows.map(|r| (r.kind, r.name, r.host)).collect::<Vec<_>>()
    };
    let local = (RowKind::Host, "local".to_string(), None);
    let other = (RowKind::Host, ATTIC.to_string(), Some(ATTIC.to_string()));

    assert_eq!(headers(vec![]), std::slice::from_ref(&local));
    assert_eq!(headers(attic(true)), [local, other]);
}

#[test]
fn a_relayed_session_needs_both_servers() {
    let relayed = || SessionEntry {
        relayed: true,
        ..session(
            "relayed",
            Some(ATTIC),
            vec![tab("window:1", "Shell", vec![])],
        )
    };
    for (local, host) in [(true, true), (true, false), (false, true), (false, false)] {
        let overview = overview(local, attic(host), vec![relayed()]);
        let row = overview.rows.iter().find(|r| r.name == "relayed").unwrap();
        assert_eq!(row.away, !(local && host), "{local} {host}");
    }
}

#[test]
fn the_current_tab_is_the_last_shown() {
    let shown = |id, label| TabEntry {
        shown: true,
        ..tab(id, label, vec![])
    };
    let current = |tabs, last| {
        let sessions = vec![session("work", None, tabs)];
        let listing = Listing::new(true, vec![], sessions, vec![], last);
        listing.overview.current.map(|c| (c.target, c.tab))
    };

    let hidden = || tab("window:1", "a", vec![]);
    assert_eq!(current(vec![hidden()], Some("rex-window:1")), None);

    let two = || vec![hidden(), shown("window:2", "b"), shown("window:3", "Shell")];
    let first = ("window:2".to_string(), Some("b".to_string()));
    assert_eq!(current(two(), None), Some(first.clone()));
    assert_eq!(current(two(), Some("rex-window:1")), Some(first));
    assert_eq!(
        current(two(), Some("rex-window:3")),
        Some(("window:3".into(), None))
    );
}

#[test]
fn the_focused_session_is_the_shown_tabs_else_the_last_shown_else_the_first() {
    let shown = |id| TabEntry {
        shown: true,
        ..tab(id, "Shell", vec![])
    };
    let focused = |work: TabEntry, last| {
        let ops = session("ops", None, vec![tab("window:1", "Shell", vec![])]);
        let sessions = vec![ops, session("work", None, vec![work])];
        Listing::new(true, vec![], sessions, vec![], last)
            .overview
            .focused
    };
    let work = || Some("session:work".to_string());

    assert_eq!(focused(shown("window:2"), Some("rex-window:1")), work());
    assert_eq!(
        focused(tab("window:2", "Shell", vec![]), Some("rex-window:2")),
        work()
    );
    assert_eq!(
        focused(tab("window:2", "Shell", vec![]), None),
        Some("session:ops".into())
    );

    let none = Listing::new(true, vec![], vec![], vec![], Some("rex-window:2"));
    assert_eq!(none.overview.focused, None);
}

/// Sessions on either server, with any number of tabs in any state.
pub(crate) fn draw_sessions(tc: &hegel::TestCase) -> Vec<SessionEntry> {
    let shapes: Vec<Vec<State>> =
        tc.draw(vecs(vecs(sampled_from(STATES.to_vec())).max_size(4)).max_size(6));
    let mut windows = 0..;
    shapes
        .into_iter()
        .enumerate()
        .map(|(n, states)| {
            let remote = tc.draw(integers::<u8>().max_value(1)) == 1;
            let tabs = states
                .into_iter()
                .map(|state| {
                    let id = format!("window:{}", windows.next().unwrap());
                    reporting(&id, "Shell", state)
                })
                .collect();
            session(&format!("s{n}"), remote.then_some(ATTIC), tabs)
        })
        .collect()
}

#[hegel::test]
fn every_session_has_one_row_and_its_tabs_follow(tc: hegel::TestCase) {
    let sessions = draw_sessions(&tc);
    let hosts = match tc.draw(integers::<u8>().max_value(2)) {
        0 => attic(false),
        _ => attic(true),
    };
    let overview = overview(true, hosts, sessions.clone());

    let mut listed: Vec<Vec<&str>> = Vec::new();
    for row in &overview.rows {
        let target = row.target.as_deref();
        match row.kind {
            RowKind::Host => {}
            RowKind::Session => listed.push(vec![target.unwrap()]),
            RowKind::Tab | RowKind::Minimized => listed.last_mut().unwrap().push(target.unwrap()),
        }
    }
    let mut held: Vec<Vec<&str>> = sessions
        .iter()
        .map(|s| {
            let tabs = s.windows.iter().map(|w| w.window_id.as_str());
            std::iter::once(s.session_id.as_str()).chain(tabs).collect()
        })
        .collect();
    listed.sort();
    held.sort();
    assert_eq!(listed, held);
}

#[hegel::test]
fn no_session_that_needs_the_user_is_below_one_that_does_not(tc: hegel::TestCase) {
    let sessions = draw_sessions(&tc);
    let overview = overview(true, attic(true), sessions.clone());

    let needs = |row: &&Row| {
        let held = sessions
            .iter()
            .find(|s| Some(&s.session_id) == row.target.as_ref());
        held.unwrap().windows.iter().any(TabEntry::needs_user)
    };
    let order: Vec<bool> = overview
        .rows
        .iter()
        .filter(|r| r.kind == RowKind::Session)
        .map(|r| needs(&r))
        .collect();
    assert!(
        order.is_sorted_by(|above, below| above >= below),
        "{order:?}"
    );
}

#[test]
fn a_minimized_pane_has_a_row_under_its_tab() {
    let held = |state| {
        let tabs = vec![
            hiding("window:1", "editor", "tests", state),
            tab("window:2", "logs", vec![]),
        ];
        session("work", Some(ATTIC), tabs)
    };
    let shown = overview(true, attic(true), vec![held(Some(State::Blocked))]);
    assert_eq!(
        lines(&shown),
        [
            (RowKind::Session, "work"),
            (RowKind::Tab, "editor"),
            (RowKind::Minimized, "tests"),
            (RowKind::Tab, "logs"),
            (RowKind::Host, "local"),
            (RowKind::Host, ATTIC),
        ]
    );
    let row = &shown.rows[2];
    assert_eq!(row.target.as_deref(), Some("layer:1"));
    assert_eq!(text(&row.notice), Some((Level::NeedsUser, "Needs input")));
    // The pane counts for its tab only once.
    assert_eq!((shown.counts.minimized, shown.counts.needs_user), (1, 1));

    let away = overview(true, attic(false), vec![held(None)]);
    assert_eq!(away.counts.minimized, 0);

    let untitled = MinimizedEntry::new("layer:1", vec![block("", None)], false);
    assert_eq!(untitled.name, UNNAMED);
}
