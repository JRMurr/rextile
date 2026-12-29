//! What changed between two states, for scripts that react to it: `rextile events` and the
//! `hook` setting. Pure: the daemon keeps the last state and runs the hook.

use serde::Serialize;

use crate::listing::{Level, Listing, SessionEntry, TabEntry};

#[derive(Clone, Debug, PartialEq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum Event {
    SessionCreated(Place),
    SessionClosed(Place),
    TabCreated(Place),
    TabClosed(Place),
    TabShown(Place),
    /// A tab's notice went to another level, such as from working to needs_user.
    Notice {
        #[serde(flatten)]
        place: Place,
        level: Level,
        text: String,
        /// The program that reports it, as it names itself.
        app: Option<String>,
        message: Option<String>,
    },
    /// `host` is `None` for the configured server.
    HostConnected {
        host: Option<String>,
    },
    HostDisconnected {
        host: Option<String>,
    },
}

impl Event {
    /// Its `event` field, such as `tab_shown`.
    pub fn name(&self) -> &'static str {
        match self {
            Event::SessionCreated(_) => "session_created",
            Event::SessionClosed(_) => "session_closed",
            Event::TabCreated(_) => "tab_created",
            Event::TabClosed(_) => "tab_closed",
            Event::TabShown(_) => "tab_shown",
            Event::Notice { .. } => "notice",
            Event::HostConnected { .. } => "host_connected",
            Event::HostDisconnected { .. } => "host_disconnected",
        }
    }
}

/// Where it happened.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct Place {
    pub session_id: String,
    pub session: String,
    /// Where its programs run; `None` on the configured server.
    pub host: Option<String>,
    pub tab_id: Option<String>,
    pub tab: Option<String>,
}

/// What happened from `before` to `after`.
pub fn between(before: &Listing, after: &Listing) -> Vec<Event> {
    let mut events = hosts(before, after);

    for session in &after.sessions {
        let Some(was) = find(&before.sessions, session) else {
            events.push(Event::SessionCreated(Place::of(session, None)));
            continue;
        };
        for tab in &session.windows {
            let Some(old) = was.windows.iter().find(|t| t.window_id == tab.window_id) else {
                events.push(Event::TabCreated(Place::of(session, Some(tab))));
                continue;
            };
            events.extend(tab_changes(session, old, tab));
        }

        let gone = was
            .windows
            .iter()
            .filter(|t| !session.windows.iter().any(|n| n.window_id == t.window_id));
        events.extend(gone.map(|tab| Event::TabClosed(Place::of(was, Some(tab)))));
    }

    let gone = before
        .sessions
        .iter()
        .filter(|s| find(&after.sessions, s).is_none());
    events.extend(gone.map(|session| Event::SessionClosed(Place::of(session, None))));
    events
}

fn find<'a>(sessions: &'a [SessionEntry], like: &SessionEntry) -> Option<&'a SessionEntry> {
    sessions.iter().find(|s| s.session_id == like.session_id)
}

fn tab_changes(session: &SessionEntry, old: &TabEntry, tab: &TabEntry) -> Vec<Event> {
    let mut events = Vec::new();
    if tab.shown && !old.shown {
        events.push(Event::TabShown(Place::of(session, Some(tab))));
    }

    let level = |t: &TabEntry| t.notice.as_ref().map(|n| n.level);
    let Some(notice) = tab.notice.as_ref().filter(|_| level(tab) != level(old)) else {
        return events;
    };
    let report = tab.report();
    events.push(Event::Notice {
        place: Place::of(session, Some(tab)),
        level: notice.level,
        text: notice.text.clone(),
        app: report.and_then(|r| r.app.clone()),
        message: report.and_then(|r| r.msg.clone()),
    });
    events
}

/// The configured server first, then each host by label.
fn hosts(before: &Listing, after: &Listing) -> Vec<Event> {
    let mut reach = vec![(None, before.connected, after.connected)];
    for host in &after.hosts {
        let Some(was) = before.hosts.iter().find(|h| h.label == host.label) else {
            continue;
        };
        reach.push((Some(host.label.clone()), was.connected, host.connected));
    }

    let changed = reach.into_iter().filter(|(_, was, is)| was != is);
    changed
        .map(|(host, _, connected)| match connected {
            true => Event::HostConnected { host },
            false => Event::HostDisconnected { host },
        })
        .collect()
}

impl Place {
    fn of(session: &SessionEntry, tab: Option<&TabEntry>) -> Self {
        Self {
            session_id: session.session_id.clone(),
            session: session.label.clone(),
            host: session.host.clone(),
            tab_id: tab.map(|t| t.window_id.clone()),
            tab: tab.map(|t| t.name.clone()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::listing::HostEntry;
    use crate::listing::tests::{draw_sessions, reporting, session, tab};
    use crate::status::State;

    const ATTIC: &str = "attic";

    fn listing(connected: bool, sessions: Vec<SessionEntry>) -> Listing {
        let hosts = vec![HostEntry {
            label: ATTIC.into(),
            connected: true,
        }];
        Listing::new(connected, hosts, sessions, vec![], None)
    }

    fn names(events: &[Event]) -> Vec<String> {
        let name = |e: &Event| {
            serde_json::to_value(e).unwrap()["event"]
                .as_str()
                .unwrap()
                .to_string()
        };
        events.iter().map(name).collect()
    }

    #[hegel::test]
    fn nothing_happens_without_a_change(tc: hegel::TestCase) {
        let sessions = draw_sessions(&tc);
        let events = between(&listing(true, sessions.clone()), &listing(true, sessions));
        assert_eq!(events, []);
    }

    #[test]
    fn a_session_and_a_tab_come_and_go() {
        let shell = || tab("window:1", "Shell", vec![]);
        let none = listing(true, vec![]);
        let one = listing(true, vec![session("work", None, vec![shell()])]);
        let two = listing(
            true,
            vec![session(
                "work",
                None,
                vec![shell(), tab("window:2", "Shell", vec![])],
            )],
        );

        assert_eq!(names(&between(&none, &one)), ["session_created"]);
        assert_eq!(names(&between(&one, &two)), ["tab_created"]);
        assert_eq!(names(&between(&two, &one)), ["tab_closed"]);
        assert_eq!(names(&between(&one, &none)), ["session_closed"]);
    }

    #[test]
    fn a_tab_that_comes_to_need_the_user_tells_so() {
        let at = |state| {
            listing(
                true,
                vec![session(
                    "work",
                    None,
                    vec![reporting("window:1", "Shell", state)],
                )],
            )
        };

        let events = between(&at(State::Working), &at(State::Blocked));
        let [Event::Notice { place, level, .. }] = events.as_slice() else {
            panic!("{events:?}");
        };
        assert_eq!(*level, Level::NeedsUser);
        assert_eq!(place.tab_id.as_deref(), Some("window:1"));
        assert_eq!(place.session, "work");
    }

    #[test]
    fn a_tab_shown_tells_so() {
        let at = |shown| {
            let tab = TabEntry {
                shown,
                ..tab("window:1", "Shell", vec![])
            };
            listing(true, vec![session("work", None, vec![tab])])
        };

        assert_eq!(names(&between(&at(false), &at(true))), ["tab_shown"]);
        assert_eq!(between(&at(true), &at(false)), []);
    }

    #[test]
    fn a_server_going_away_says_so_and_its_sessions_stay() {
        let at = |connected| listing(connected, vec![session("work", None, vec![])]);

        let events = between(&at(true), &at(false));
        assert_eq!(events, [Event::HostDisconnected { host: None }]);
        assert_eq!(
            between(&at(false), &at(true)),
            [Event::HostConnected { host: None }]
        );
    }
}
