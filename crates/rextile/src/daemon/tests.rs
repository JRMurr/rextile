use super::endings::MOST_ENDS;
use super::rig::{BLOCK, Clock, Rig, SESSION, TAB, one_session};
use crate::actions::Action;
use crate::model::Programs;
use crate::model::{
    Area, Direction, Intent, PROMPT_CLASS, SHELF, Split, TERMINAL_CREATOR, Tree, block_class,
    workspace,
};
use crate::testing::{
    Answer, FakeWm, PATIENCE, Speed, eventually, fake_rex, moment, scratch, view,
};
use crate::wm::{Event, Rearranged, Wm, Zoom};
use hegel::generators as gs;
use rextile_ipc::copying::{Move, Operation, To};
use rextile_ipc::{MoveTab, Native, NewSession, Place, Rename, RunAction, SendWindow, Side, open};
use rextile_ipc::{Request, send};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;
use tokio::io::AsyncWriteExt;
use tokio::time::timeout;

/// How soon a command must be answered, whatever else is slow.
const PROMPTLY: Duration = Duration::from_secs(1);

/// A refused request is logged, and the daemon goes on with what it could read.
#[tokio::test]
async fn a_refused_host_list_leaves_local_sessions_working() {
    let rig = Rig::start("refused-hosts", |method, payload| match method {
        "hosts.list" => Answer::Refuse("permission_denied"),
        _ => one_session(method, payload),
    })
    .await;

    rig.until(|listing| listing.contains(SESSION)).await;
    assert!(send(&Request::Ls).await.is_ok());
    assert!(!rig.daemon.is_finished(), "the daemon stopped");
}

/// A host that stops answering mid-read doesn't hold up commands on local sessions.
#[tokio::test]
async fn a_silent_host_leaves_local_commands_prompt() {
    let asked = Arc::new(AtomicBool::new(false));
    let attic_asked = asked.clone();
    let attic = fake_rex(&scratch("silent-attic"), move |method, _| match method {
        "session.attach_all" => Answer::Ok(json!({"sessions": [{"session_id": "session:x"}]})),
        "session.view" => {
            attic_asked.store(true, Ordering::SeqCst);
            Answer::Silence
        }
        _ => Answer::Ok(json!({})),
    });
    let rig = Rig::start("silent-host", move |method, payload| match method {
        "hosts.list" => Answer::Ok(json!({"hosts": [
            {"id": "host:attic", "label": "attic", "endpoints": [attic]},
        ]})),
        _ => one_session(method, payload),
    })
    .await;

    eventually("the attic to be read", || asked.load(Ordering::SeqCst)).await;
    let listed = timeout(PROMPTLY, send(&Request::Ls)).await;
    let listing = listed.expect("a prompt answer").unwrap();
    assert!(listing.to_string().contains(SESSION), "{listing}");
    assert!(!rig.daemon.is_finished());
}

/// Each focus is told to the host of its pane. One that doesn't answer holds up nothing.
#[tokio::test]
async fn a_silent_host_is_told_the_focus_and_leaves_commands_prompt() {
    const ATTICS: &str = "session:00000000-0000-0000-0000-0000000000a0";
    const ATTIC_TAB: &str = "window:00000000-0000-0000-0000-0000000000a1";
    let told = Arc::new(Mutex::new(Vec::new()));
    let attic_told = told.clone();
    let attic = fake_rex(
        &scratch("focus-attic"),
        move |method, payload| match method {
            "session.attach_all" => Answer::Ok(json!({"sessions": [{"session_id": ATTICS}]})),
            "session.view" => Answer::Ok(view(ATTICS, ATTIC_TAB, &[FLOATED, OVER])),
            "session.focus_block" => {
                attic_told.lock().unwrap().push(payload["block_id"].clone());
                Answer::Silence
            }
            _ => Answer::Ok(json!({})),
        },
    );
    let rig = Rig::start("focus-host", move |method, payload| match method {
        "hosts.list" => Answer::Ok(json!({"hosts": [
            {"id": "host:attic", "label": "attic", "endpoints": [attic]},
        ]})),
        _ => one_session(method, payload),
    })
    .await;
    rig.until(|listing| listing.contains(ATTICS)).await;

    send(&Request::Show(ATTIC_TAB.into())).await.unwrap();
    eventually("the attic to hear of it", || {
        !told.lock().unwrap().is_empty()
    })
    .await;
    rig.wm.focus(Some(&block_class(FLOATED)));
    let listed = timeout(PROMPTLY, send(&Request::Ls)).await;
    listed.expect("a prompt answer").unwrap();
    assert_eq!(told.lock().unwrap().len(), 1, "one at a time");
}

/// A host that is off when the daemon starts keeps no news back, and its sessions are no
/// news once it is on.
#[tokio::test]
async fn an_unread_host_silences_only_itself() {
    // Both states come from renames: the label is the state to report.
    let reported = |payload: &Value| {
        json!({"type": "session_event", "payload": {
            "session_id": SESSION, "event": {"type": "block_event", "payload": {
                "block_id": BLOCK, "creator_name": TERMINAL_CREATOR,
                "name": "program_status_changed", "payload": {"record": {
                    "state": payload["label"], "updated_at": "2026-12-21T00:00:00Z",
                }},
            }},
        }})
    };
    let attic_dir = scratch("unread-attic");
    let attic = format!("unix://{}", attic_dir.join("rex.sock").display());
    let rig = Rig::start("unread-host", move |method, payload| match method {
        "hosts.list" => Answer::Ok(json!({"hosts": [
            {"id": "host:attic", "label": "attic", "endpoints": [attic]},
        ]})),
        "session.set_label" => Answer::Then(json!({}), vec![reported(payload)]),
        _ => one_session(method, payload),
    })
    .await;
    rig.until(|listing| listing.contains(SESSION)).await;
    let (mut events, _open) = open(&Request::Events).await.unwrap();
    let mut told_after = async |state: &str| {
        let rename = Rename {
            target: SESSION.into(),
            label: state.into(),
        };
        send(&Request::Rename(rename)).await.unwrap();
        let line = timeout(PATIENCE, events.next_line()).await;
        let line = line.expect("an event").unwrap().unwrap();
        serde_json::from_str::<Value>(&line).unwrap()
    };

    let told = told_after("blocked").await;
    assert_eq!(told["level"], "needs_user", "{told}");

    const ATTICS: &str = "session:00000000-0000-0000-0000-0000000000a0";
    fake_rex(&attic_dir, |method, _| match method {
        "session.attach_all" => Answer::Ok(json!({"sessions": [{"session_id": ATTICS}]})),
        "session.view" => Answer::Ok(view(ATTICS, "window:attic", &["block:attic"])),
        _ => Answer::Ok(json!({})),
    });
    rig.until(|listing| listing.contains(ATTICS)).await;
    let told = told_after("working").await;
    assert_eq!(told["level"], "working", "{told}");
}

/// Every device can share one list of hosts, which then names the configured server too.
#[tokio::test]
async fn the_configured_servers_sessions_stay_its_own() {
    const SERVER_ID: &str = "eb5e47f5-7843-4736-b18e-4e37daedd952";
    let itself = scratch("twin-host").join("rex.sock");
    let itself = format!("unix://{}", itself.display());
    let rig = Rig::start("twin-host", move |method, payload| match method {
        "server.status" => Answer::Ok(json!({"host_id": SERVER_ID})),
        "hosts.list" => Answer::Ok(json!({"hosts": [
            {"id": "host:desk", "label": "desk", "endpoints": [itself]},
        ]})),
        "session.create" => Answer::Ok(json!({
            "session_id": SESSION, "initial_windows": [{"window_id": TAB}],
        })),
        _ => one_session(method, payload),
    })
    .await;
    rig.until(|listing| {
        let listing: Value = serde_json::from_str(listing).unwrap();
        listing["hosts"][0] == json!({"label": "desk", "connected": true})
    })
    .await;

    let own = |listing: Value| listing["sessions"][0]["host"].is_null();
    assert!(own(send(&Request::Ls).await.unwrap()), "as read");

    let new = NewSession {
        label: None,
        host: Some("desk".into()),
    };
    send(&Request::New(new)).await.unwrap();
    assert!(own(send(&Request::Ls).await.unwrap()), "after a change");
}

/// A change made here is read back at once, with whatever else changed: Rex's own event for
/// it is then skipped.
#[tokio::test]
async fn a_block_that_comes_with_a_change_gets_its_window() {
    const ADDED: &str = "block:00000000-0000-0000-0000-00000000dddd";
    let changes = [
        Request::Rename(Rename {
            target: SESSION.into(),
            label: "work".into(),
        }),
        Request::MoveTab(MoveTab {
            tab: TAB.into(),
            before: None,
            to: None,
        }),
    ];
    for (nth, change) in changes.iter().enumerate() {
        let changed = AtomicBool::new(false);
        let rig = Rig::start(&format!("added-{nth}"), move |method, payload| {
            if matches!(method, "session.set_label" | "session.move_window") {
                changed.store(true, Ordering::SeqCst);
            }
            if method != "session.view" || !changed.load(Ordering::SeqCst) {
                return one_session(method, payload);
            }
            let mut view = view(SESSION, TAB, &[BLOCK, ADDED]);
            view["revision"] = json!(2);
            Answer::Ok(view)
        })
        .await;
        rig.until(|listing| listing.contains(SESSION)).await;
        send(&Request::Show(TAB.into())).await.unwrap();

        send(change).await.unwrap();
        assert_eq!(
            rig.wm.classes(&workspace(SESSION, TAB)),
            BTreeSet::from([block_class(BLOCK), block_class(ADDED)]),
            "after {change:?}"
        );
        rig.daemon.abort();
    }
}

/// The layout takes up a drag at once. If Rex never hears of it, Rex's tree goes back in.
#[tokio::test]
async fn a_resize_rex_misses_is_undone() {
    const OTHER: &str = "block:00000000-0000-0000-0000-00000000dddd";
    for name in ["refused", "away"] {
        let rig = Rig::start(
            &format!("missed-{name}"),
            move |method, payload| match method {
                "session.view" => Answer::Ok(view(SESSION, TAB, &[BLOCK, OTHER])),
                "session.resize_pane" if name == "refused" => Answer::Refuse("internal"),
                "session.resize_pane" => Answer::HangUp,
                _ => one_session(method, payload),
            },
        )
        .await;
        rig.until(|listing| listing.contains(OTHER)).await;

        let given = side_by_side(OTHER, 0.5);
        assert_eq!(rig.wm.arranged(), std::slice::from_ref(&given), "{name}");
        rig.wm.tell(Event::Arranged(Intent::Resize {
            direction: Direction::Horizontal,
            before: BLOCK.into(),
            after: OTHER.into(),
            ratio: 0.7,
        }));
        eventually("Rex's tree to go back in", || {
            rig.wm.arranged() == [given.clone(), given.clone()]
        })
        .await;
        rig.daemon.abort();
    }
}

/// Where only the windows tell what the user did, Rex gets it, and they aren't laid out again.
#[tokio::test]
async fn a_resize_no_event_tells_reaches_rex() {
    const OTHER: &str = "block:00000000-0000-0000-0000-00000000dddd";
    let resized = Arc::new(AtomicBool::new(false));
    let rex_resized = resized.clone();
    let rig = Rig::start("untold-resize", move |method, payload| {
        if method == "session.resize_pane" {
            assert_eq!(payload["ratio"], 0.7);
            rex_resized.store(true, Ordering::SeqCst);
        }
        if method != "session.view" {
            return one_session(method, payload);
        }
        let mut view = view(SESSION, TAB, &[BLOCK, OTHER]);
        if rex_resized.load(Ordering::SeqCst) {
            view["revision"] = json!(2);
            view["windows"][0]["layers"][0]["layout"]["split"]["ratio"] = json!(0.7);
        }
        Answer::Ok(view)
    })
    .await;
    rig.until(|listing| listing.contains(OTHER)).await;

    rig.wm.rearrange(Rearranged {
        tab: workspace(SESSION, TAB),
        was: side_by_side(OTHER, 0.5),
        now: side_by_side(OTHER, 0.7),
    });
    eventually("Rex to be told", || resized.load(Ordering::SeqCst)).await;
    // Answered only after the daemon is done with the change.
    send(&Request::Show(TAB.into())).await.unwrap();
    assert_eq!(rig.wm.arranged(), [side_by_side(OTHER, 0.5)]);
}

/// The tab's block and `other` next to each other.
fn side_by_side(other: &str, ratio: f64) -> Tree {
    Tree::Split(Box::new(Split {
        direction: Direction::Horizontal,
        ratio,
        before: Tree::Leaf(BLOCK.into()),
        after: Tree::Leaf(other.into()),
    }))
}

/// Listing ports asks every pane, and one that never answers takes up the whole timeout.
#[tokio::test]
async fn a_silent_pane_leaves_other_commands_prompt() {
    let clock = Clock::stop();
    for (name, request) in [("ports", Request::Ports), ("actions", Request::Actions)] {
        let asked = Arc::new(AtomicBool::new(false));
        let pane_asked = asked.clone();
        let rig = Rig::start(&format!("silent-{name}"), move |method, payload| {
            if method != "block.method" || payload["method"] != "ports" {
                return one_session(method, payload);
            }
            pane_asked.store(true, Ordering::SeqCst);
            Answer::Silence
        })
        .await;
        rig.until(|listing| listing.contains(SESSION)).await;

        let slow = tokio::spawn(async move { send(&request).await });
        eventually("the pane to be asked", || asked.load(Ordering::SeqCst)).await;
        let listed = tokio::spawn(send(&Request::Ls));
        eventually("ls", || listed.is_finished()).await;
        assert!(listed.await.unwrap().is_ok(), "ls during {name}");
        assert!(!slow.is_finished(), "{name}");
        assert!(clock.finish(slow).await.is_ok(), "{name}");
        rig.daemon.abort();
    }
}

/// One pane that never answers doesn't hide what the others listen on.
#[tokio::test]
async fn a_silent_pane_leaves_other_ports_listed() {
    const QUIET: &str = "block:00000000-0000-0000-0000-00000000dddd";
    let clock = Clock::stop();
    let asked = Arc::new(AtomicUsize::new(0));
    let panes_asked = asked.clone();
    let rig = Rig::start("other-ports", move |method, payload| match method {
        "session.view" => Answer::Ok(view(SESSION, TAB, &[BLOCK, QUIET])),
        "block.method" if payload["method"] != "ports" => one_session(method, payload),
        "block.method" => {
            panes_asked.fetch_add(1, Ordering::SeqCst);
            match payload["block_id"] == QUIET {
                true => Answer::Silence,
                false => Answer::Ok(json!({"ports": [{"port": 5173, "address": "127.0.0.1"}]})),
            }
        }
        _ => one_session(method, payload),
    })
    .await;
    rig.until(|listing| listing.contains(QUIET)).await;

    let ports = tokio::spawn(send(&Request::Ports));
    eventually("the panes to be asked", || {
        asked.load(Ordering::SeqCst) == 2
    })
    .await;
    let ports = clock.finish(ports).await.unwrap();
    assert_eq!(ports[0]["listener"]["port"], 5173, "{ports}");
}

/// One session that can't be read doesn't keep the others out.
#[tokio::test]
async fn a_refused_view_leaves_other_sessions_working() {
    // Read first: IDs are read in order.
    const OTHER: &str = "session:00000000-0000-0000-0000-000000000001";
    let rig = Rig::start("refused-view", |method, payload| match method {
        "session.attach_all" => Answer::Ok(json!({"sessions": [
            {"session_id": OTHER}, {"session_id": SESSION},
        ]})),
        "session.view" if payload["session_id"] == OTHER => Answer::Refuse("internal"),
        _ => one_session(method, payload),
    })
    .await;

    rig.until(|listing| listing.contains(SESSION)).await;
}

/// It is shown before its windows are there, so nothing has the focus then.
#[tokio::test]
async fn a_moved_tab_keeps_the_focused_pane() {
    const OTHER: &str = "session:00000000-0000-0000-0000-0000000000a0";
    const BESIDE: &str = "block:00000000-0000-0000-0000-00000000dddd";

    let moved = AtomicBool::new(false);
    let rig = Rig::start("move-focus", move |method, payload| {
        let holder = match moved.load(Ordering::SeqCst) {
            true => OTHER,
            false => SESSION,
        };
        match method {
            "session.attach_all" => Answer::Ok(json!({"sessions": [
                {"session_id": SESSION}, {"session_id": OTHER},
            ]})),
            "session.view" => {
                let session = payload["session_id"].as_str().unwrap();
                let mut view = view(session, TAB, &[BLOCK, BESIDE]);
                if session != holder {
                    view["windows"] = json!([]);
                }
                view["revision"] = json!(1 + u32::from(holder == OTHER));
                Answer::Ok(view)
            }
            "session.transfer_window" => {
                moved.store(true, Ordering::SeqCst);
                Answer::Ok(json!({}))
            }
            _ => one_session(method, payload),
        }
    })
    .await;
    rig.until(|listing| listing.contains(SESSION) && listing.contains(OTHER))
        .await;
    send(&Request::Show(TAB.into())).await.unwrap();
    let class = block_class(BESIDE);
    rig.wm.focus(Some(&class));

    let to_other = MoveTab {
        tab: TAB.into(),
        before: None,
        to: Some(OTHER.into()),
    };
    send(&Request::MoveTab(to_other)).await.unwrap();
    assert!(rig.wm.classes(&workspace(OTHER, TAB)).contains(&class));
    assert_eq!(rig.wm.focused_class(), Some(class));
}

/// A label two sessions share names neither, whatever is asked of it.
#[tokio::test]
async fn a_shared_label_is_refused() {
    const TWIN: &str = "session:00000000-0000-0000-0000-0000000000a0";
    const TWINS_TAB: &str = "window:00000000-0000-0000-0000-0000000000b0";
    let rig = Rig::start("shared-label", |method, payload| match method {
        "session.attach_all" => Answer::Ok(json!({"sessions": [
            {"session_id": SESSION}, {"session_id": TWIN},
        ]})),
        "session.view" if payload["session_id"] == TWIN => {
            Answer::Ok(view(TWIN, TWINS_TAB, &["block:twin"]))
        }
        "session.new_window" => Answer::Ok(json!({"window_id": TAB})),
        _ => one_session(method, payload),
    })
    .await;
    rig.until(|listing| listing.contains(SESSION) && listing.contains(TWIN))
        .await;

    let asking = |target: &str| {
        let target = target.to_string();
        [
            Request::Show(target.clone()),
            Request::Hide(target.clone()),
            Request::Toggle(Some(target.clone())),
            Request::NewTab(target.clone()),
            Request::Rename(Rename {
                target: target.clone(),
                label: "play".into(),
            }),
            Request::MoveTab(MoveTab {
                tab: TAB.into(),
                before: None,
                to: Some(target.clone()),
            }),
            Request::Kill(target),
        ]
    };
    for request in asking("work") {
        let refused = send(&request).await;
        let refused = refused.expect_err(&format!("{request:?}")).to_string();
        assert!(
            refused.contains(SESSION) && refused.contains(TWIN),
            "{request:?}: {refused}"
        );
    }
    for request in asking(TWIN) {
        let done = send(&request).await;
        assert!(done.is_ok(), "{request:?}: {done:?}");
    }
}

/// A shell's window closed by hand comes back at once; a user's program that quit runs again
/// only when its tab is next shown.
#[tokio::test]
async fn a_program_that_quit_runs_again_when_its_tab_is_shown() {
    const CANVAS: &str = "com.example.canvas.page";
    const PAGE: &str = "block:00000000-0000-0000-0000-00000000dddd";
    let programs = Programs::from([(CANVAS.into(), "my-canvas".into())]);
    let rig = Rig::with("program-quits", programs, |method, payload| match method {
        "session.view" => {
            let mut view = view(SESSION, TAB, &[BLOCK, PAGE]);
            let page = &mut view["windows"][0]["layers"][0]["blocks"][1];
            page["flavor"] = json!(CANVAS);
            page["ui"] = json!(["web"]);
            Answer::Ok(view)
        }
        _ => one_session(method, payload),
    })
    .await;
    rig.until(|listing| listing.contains(PAGE)).await;

    let tab = workspace(SESSION, TAB);
    let (shell, page) = (block_class(BLOCK), block_class(PAGE));
    let both = BTreeSet::from([shell.clone(), page.clone()]);
    rig.wm.show(&tab).await.unwrap();
    eventually("both windows", || rig.wm.classes(&tab) == both).await;

    rig.wm.quit(&page).await;
    rig.wm.quit(&shell).await;
    eventually("the shell's window again", || rig.wm.spawns(&shell) == 2).await;
    assert_eq!(rig.wm.spawns(&page), 1);

    rig.wm.hide(&tab).await.unwrap();
    rig.wm.show(&tab).await.unwrap();
    eventually("the program again", || rig.wm.classes(&tab) == both).await;
    assert_eq!(rig.wm.spawns(&page), 2);
}

/// Such as one that can't read Rex's snapshot: it would open and close for ever.
#[tokio::test]
async fn a_pane_that_keeps_ending_stays_closed_until_its_tab_is_shown() {
    let rig = Rig::start("pane-fails", one_session).await;
    rig.until(|listing| listing.contains(SESSION)).await;
    let (tab, class) = (workspace(SESSION, TAB), block_class(BLOCK));
    let open = || !rig.wm.classes(&tab).is_empty();
    rig.wm.show(&tab).await.unwrap();

    for _ in 0..MOST_ENDS {
        eventually("the pane", open).await;
        rig.wm.quit(&class).await;
    }
    // Time for another.
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(rig.wm.spawns(&class), MOST_ENDS);

    rig.wm.hide(&tab).await.unwrap();
    rig.wm.show(&tab).await.unwrap();
    eventually("the pane again", open).await;
}

/// The arguments of each `client.reply`.
type Replies = Arc<Mutex<Vec<Value>>>;

/// A Rex whose action asks a question once the daemon follows it. Notes each reply.
fn asking(
    prompt: Value,
    then: Vec<Value>,
) -> (
    impl Fn(&str, &Value) -> Answer + Send + Sync + 'static,
    Replies,
) {
    let replies = Replies::default();
    let noted = replies.clone();
    let asks = json!({"type": "client_prompt_requested", "payload": {
        "call_id": "1", "action": "checkout", "prompt": prompt, "timeout_ms": 300_000,
    }});
    let handler = move |method: &str, payload: &Value| match method {
        "client.reply" => {
            noted.lock().unwrap().push(payload.clone());
            Answer::Ok(json!({}))
        }
        // The last thing the daemon reads of a host.
        "hosts.list" => {
            let events = std::iter::once(asks.clone()).chain(then.clone());
            Answer::Then(json!({"hosts": []}), events.collect())
        }
        _ => one_session(method, payload),
    };
    (handler, replies)
}

fn branch() -> Value {
    json!({"kind": "input", "title": "Branch", "value": "main"})
}

/// The question the window opened last was opened for.
async fn asked(rig: &Rig) -> String {
    eventually("a prompt window", || !rig.wm.popups().is_empty()).await;
    let command = rig.wm.popups().pop().unwrap();
    command.rsplit('\'').nth(1).unwrap().to_string()
}

#[tokio::test]
async fn an_action_s_question_is_answered_from_its_window() {
    let (handler, replies) = asking(branch(), vec![]);
    let rig = Rig::start("prompt-answer", handler).await;

    let (mut lines, mut window) = open(&Request::Prompt(asked(&rig).await)).await.unwrap();
    let question = lines.next_line().await.unwrap().unwrap();
    assert!(
        question.contains("checkout") && question.contains("main"),
        "{question}"
    );
    window.write_all(b"{\"text\":\"dev\"}\n").await.unwrap();

    eventually("the reply", || !replies.lock().unwrap().is_empty()).await;
    let expected = json!({"call_id": "1", "result": {"text": "dev"}});
    assert_eq!(*replies.lock().unwrap(), [expected]);
}

#[tokio::test]
async fn closing_a_question_s_window_cancels_it() {
    let (handler, replies) = asking(branch(), vec![]);
    let rig = Rig::start("prompt-cancel", handler).await;

    let (mut lines, window) = open(&Request::Prompt(asked(&rig).await)).await.unwrap();
    lines.next_line().await.unwrap().unwrap();
    drop((lines, window));

    eventually("the reply", || !replies.lock().unwrap().is_empty()).await;
    let expected = json!({"call_id": "1", "result": {"cancelled": true}});
    assert_eq!(*replies.lock().unwrap(), [expected]);
}

/// Such as when it's answered on another device.
#[tokio::test]
async fn a_question_that_ends_elsewhere_closes_its_window_unanswered() {
    let (ask, replies) = asking(branch(), vec![]);
    let rig = Rig::start("prompt-ended", move |method, payload| match method {
        "session.set_label" => {
            let ended = json!({"type": "client_prompt_ended", "payload": {
                "call_id": "1", "reason": "answered",
            }});
            Answer::Then(json!({}), vec![ended])
        }
        _ => ask(method, payload),
    })
    .await;

    let (mut lines, _window) = open(&Request::Prompt(asked(&rig).await)).await.unwrap();
    lines.next_line().await.unwrap().unwrap();
    let rename = Rename {
        target: SESSION.into(),
        label: "ends the question".into(),
    };
    send(&Request::Rename(rename)).await.unwrap();

    let closed = timeout(PATIENCE, lines.next_line()).await;
    assert_eq!(closed.expect("the window to be let go").unwrap(), None);
    assert!(replies.lock().unwrap().is_empty());
}

/// From a later Rex: another client may know how.
#[tokio::test]
async fn a_question_of_an_unknown_kind_is_turned_down() {
    let (handler, replies) = asking(json!({"kind": "colour", "title": "Paint"}), vec![]);
    let rig = Rig::start("prompt-unknown", handler).await;

    eventually("the reply", || !replies.lock().unwrap().is_empty()).await;
    assert_eq!(replies.lock().unwrap()[0]["error"]["code"], "not_supported");
    assert!(rig.wm.popups().is_empty());
}

/// Rex asks the daemon where no pane owns the block: its tab was never shown.
#[tokio::test]
async fn the_daemon_answers_what_it_cant_do() {
    let event = json!({"type": "client_perform_requested", "payload": {
        "call_id": "2", "action": "client.window.zoom", "block_id": BLOCK,
    }});
    let (handler, replies) = asking(branch(), vec![event]);
    let _rig = Rig::start("perform-unknown", handler).await;

    eventually("the reply", || !replies.lock().unwrap().is_empty()).await;
    let reply = replies.lock().unwrap()[0].clone();
    assert_eq!(
        (&reply["call_id"], &reply["error"]["code"]),
        (&json!("2"), &json!("refused"))
    );
}

/// Its question can stay open for minutes.
#[tokio::test]
async fn a_running_action_holds_up_no_other_command() {
    let rig = Rig::start("run-action", |method, payload| match method {
        "client.keymap" => Answer::Ok(json!({"bindings": [], "actions": [
            {"name": "checkout", "kind": "lua", "title": "Switch branch"},
        ]})),
        "client.action" if payload["action"] == "checkout" => Answer::Silence,
        "client.action" => Answer::Refuse("not_found"),
        _ => one_session(method, payload),
    })
    .await;
    rig.until(|listing| listing.contains(SESSION)).await;

    let actions = send(&Request::Actions).await.unwrap().to_string();
    assert!(actions.contains("Switch branch"), "{actions}");

    let run = |name: &str| {
        Request::Run(RunAction {
            name: name.into(),
            host: None,
        })
    };
    let _running = open(&run("checkout")).await.unwrap();
    let listed = timeout(PROMPTLY, send(&Request::Ls)).await;
    assert!(listed.expect("a prompt answer").is_ok());

    let missing = send(&run("chekout")).await.unwrap_err().to_string();
    assert!(missing.contains("not_found"), "{missing}");
}

/// Rex runs an action and what changes the layout one at a time on each connection.
#[tokio::test]
async fn a_running_action_holds_up_no_split() {
    let (running, noted) = (
        Arc::new(AtomicBool::new(false)),
        Arc::new(AtomicBool::new(false)),
    );
    let (ran, split) = (running.clone(), noted.clone());
    let rig = Rig::start("action-split", move |method, payload| match method {
        "client.action" => {
            ran.store(true, Ordering::SeqCst);
            Answer::Stall
        }
        "session.new_split" => {
            split.store(true, Ordering::SeqCst);
            Answer::Ok(json!({}))
        }
        _ => one_session(method, payload),
    })
    .await;
    rig.until(|listing| listing.contains(SESSION)).await;
    send(&Request::Show(TAB.into())).await.unwrap();
    rig.wm.focus(Some(&block_class(BLOCK)));

    let checkout = Request::Run(RunAction {
        name: "checkout".into(),
        host: None,
    });
    let _running = open(&checkout).await.unwrap();
    eventually("the action to run", || running.load(Ordering::SeqCst)).await;

    let splitting = timeout(PROMPTLY, send(&Request::Split(Side::Right))).await;
    splitting.expect("a prompt split").unwrap();
    assert!(noted.load(Ordering::SeqCst));
    let listed = timeout(PROMPTLY, send(&Request::Ls)).await;
    listed.expect("a prompt answer").unwrap();
}

/// It may act on what Rex has focused, and runs on a connection of its own.
#[tokio::test]
async fn an_action_waits_until_rex_has_the_focus() {
    let ran = Arc::new(AtomicBool::new(false));
    let (asked, noted) = (Arc::new(AtomicBool::new(false)), ran.clone());
    let focusing = asked.clone();
    let rig = Rig::start("action-focus", move |method, payload| match method {
        "session.view" => Answer::Ok(view(SESSION, TAB, &[BLOCK, ASIDE])),
        "session.focus_block" => {
            focusing.store(true, Ordering::SeqCst);
            Answer::Silence
        }
        // How the test has the focus answered.
        "session.set_label" => Answer::Late(json!({}), json!({}), vec![]),
        "client.action" => {
            noted.store(true, Ordering::SeqCst);
            Answer::Ok(json!({"client_actions": []}))
        }
        _ => one_session(method, payload),
    })
    .await;
    rig.until(|listing| listing.contains(SESSION)).await;
    send(&Request::Show(TAB.into())).await.unwrap();
    let both = || rig.wm.classes(&workspace(SESSION, TAB)).len() == 2;
    eventually("both panes", both).await;
    rig.wm.focus(Some(&block_class(ASIDE)));
    eventually("Rex to hear of the focus", || asked.load(Ordering::SeqCst)).await;

    let running = tokio::spawn(run_queueing(json!([]), None));
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(!ran.load(Ordering::SeqCst), "it ran before");

    let label = Rename {
        target: SESSION.into(),
        label: "answered".into(),
    };
    send(&Request::Rename(label)).await.unwrap();
    timeout(PATIENCE, running).await.unwrap().unwrap().unwrap();
}

const NEW: &str = "session:00000000-0000-0000-0000-0000000000f0";
const NEW_TAB: &str = "window:00000000-0000-0000-0000-0000000000f1";
const LATER_TAB: &str = "window:00000000-0000-0000-0000-0000000000f2";

/// A session no event told of, with two tabs.
fn unheard(method: &str, payload: &Value) -> Answer {
    if method != "session.view" || payload["session_id"] != NEW {
        return one_session(method, payload);
    }
    let mut both = view(NEW, NEW_TAB, &["block:new"]);
    let later = view(NEW, LATER_TAB, &["block:later"])["windows"][0].take();
    both["windows"].as_array_mut().unwrap().push(later);
    Answer::Ok(both)
}

/// A Rex whose action queues what its name says, in JSON.
fn queueing(method: &str, payload: &Value) -> Answer {
    if method != "client.action" {
        return unheard(method, payload);
    }
    assert_eq!(payload["origin"], "palette");
    let queued: Value = serde_json::from_str(payload["action"].as_str().unwrap()).unwrap();
    Answer::Ok(json!({"client_actions": queued}))
}

async fn run_queueing(queued: Value, host: Option<&str>) -> anyhow::Result<Value> {
    send(&Request::Run(RunAction {
        name: queued.to_string(),
        host: host.map(String::from),
    }))
    .await
}

fn select(args: Value) -> Value {
    json!({"action": "session.select", "args": args})
}

#[tokio::test]
async fn an_action_shows_the_session_it_queued() {
    let rig = Rig::start("queue-select", queueing).await;
    rig.until(|listing| listing.contains(SESSION)).await;

    let queued = json!([
        {"action": "client.sidebar.toggle"},
        select(json!({"session_id": NEW})),
    ]);
    run_queueing(queued, None).await.unwrap();
    assert_eq!(rig.wm.shown(), Some(workspace(NEW, NEW_TAB)));

    let queued = json!([select(json!({"session_id": NEW, "window_id": LATER_TAB}))]);
    run_queueing(queued, None).await.unwrap();
    assert_eq!(rig.wm.shown(), Some(workspace(NEW, LATER_TAB)));
}

/// A daemon that has just shown the first tab of session `NEW`, whose windows open slowly, over
/// another tab. Returns the workspaces of both, the new one first.
async fn arriving(name: &str, clock: Option<&Clock>) -> (Rig, String, String) {
    let rig = Rig::start(name, queueing).await;
    rig.until(|listing| listing.contains(SESSION)).await;
    let (new, old) = (workspace(NEW, NEW_TAB), workspace(SESSION, TAB));

    send(&Request::Show(TAB.into())).await.unwrap();
    eventually("its window", || !rig.wm.classes(&old).is_empty()).await;
    if let Some(clock) = clock {
        clock.pass(Duration::from_secs(1)).await;
    }
    rig.wm.set_speed(Speed::Held);
    let queued = json!([select(json!({"session_id": NEW}))]);
    run_queueing(queued, None).await.unwrap();
    assert!(rig.wm.classes(&new).is_empty(), "its window is there");
    (rig, new, old)
}

/// The window manager focuses the old tab's window as a menu gives up the keyboard, and shows that
/// tab with it.
#[tokio::test]
async fn a_new_tab_outlasts_a_menu_that_closes_over_it() {
    let (rig, new, old) = arriving("menu-closes", None).await;

    // Hyprland does so twice.
    for _ in 0..2 {
        rig.wm.show(&old).await.unwrap();
        eventually("the new tab again", || rig.wm.shown() == Some(new.clone())).await;
    }
}

#[tokio::test]
async fn a_tab_shown_by_hand_stays_though_one_before_has_no_window_yet() {
    let clock = Clock::stop();
    let (rig, _, old) = arriving("by-hand", Some(&clock)).await;

    clock.pass(Duration::from_secs(3)).await;
    rig.wm.show(&old).await.unwrap();
    clock.pass(Duration::from_secs(1)).await;
    assert_eq!(rig.wm.shown(), Some(old));
}

/// What comes after it may count on it.
#[tokio::test]
async fn a_queued_action_that_fails_is_told_and_ends_the_queue() {
    let rig = Rig::start("queue-fails", queueing).await;
    rig.until(|listing| listing.contains(SESSION)).await;

    let queued = json!([
        select(json!({"session_id": NEW, "window_id": TAB})),
        select(json!({"session_id": SESSION})),
    ]);
    let told = run_queueing(queued, None).await.unwrap_err().to_string();
    assert!(told.contains(TAB), "{told}");
    assert_eq!(rig.wm.shown(), None);
}

const ASIDE: &str = "block:00000000-0000-0000-0000-0000000000f3";

/// What becomes of `BLOCK` while an action runs.
#[derive(Clone, Copy, PartialEq)]
enum Fate {
    Stays,
    Closes,
}

/// A daemon that shows a tab of two panes, `BLOCK` and `ASIDE`, and the methods called on Rex
/// that change it, each with its block. While an action runs, the focus moves to `ASIDE`.
async fn distracted(name: &str, fate: Fate) -> (Rig, Arc<Mutex<Vec<(String, Value)>>>) {
    let changes = Arc::new(Mutex::new(Vec::new()));
    let (noted, wm) = (changes.clone(), Arc::new(OnceLock::<FakeWm>::new()));
    let (seen, ran) = (wm.clone(), AtomicBool::new(false));
    let rig = Rig::start(name, move |method, payload| {
        let block = match method {
            "session.new_split" => &payload["anchor_id"],
            "block.close" | "session.zoom_block" | "session.float_block" => &payload["block_id"],
            _ => &Value::Null,
        };
        if !block.is_null() {
            noted.lock().unwrap().push((method.into(), block.clone()));
        }
        match method {
            "client.action" => {
                // The user goes on to the other pane.
                seen.get().unwrap().focus(Some(&block_class(ASIDE)));
                ran.store(true, Ordering::SeqCst);
                queueing(method, payload)
            }
            "session.view" if fate == Fate::Closes && ran.load(Ordering::SeqCst) => {
                Answer::Ok(view(SESSION, TAB, &[ASIDE]))
            }
            "session.view" => Answer::Ok(view(SESSION, TAB, &[BLOCK, ASIDE])),
            _ => one_session(method, payload),
        }
    })
    .await;
    assert!(wm.set(rig.wm.clone()).is_ok());

    rig.until(|listing| listing.contains(SESSION)).await;
    send(&Request::Show(TAB.into())).await.unwrap();
    let both = || rig.wm.classes(&workspace(SESSION, TAB)).len() == 2;
    eventually("both panes", both).await;
    (rig, changes)
}

#[tokio::test]
async fn queued_pane_actions_act_on_the_pane_the_action_ran_on() {
    let (rig, changes) = distracted("queue-pane", Fate::Stays).await;
    let cases = [
        ("pane.split.right", "session.new_split"),
        ("pane.zoom", "session.zoom_block"),
        ("pane.float", "session.float_block"),
        ("pane.close", "block.close"),
    ];
    for (action, method) in cases {
        rig.wm.focus(Some(&block_class(BLOCK)));
        changes.lock().unwrap().clear();
        let queued = json!([{"action": action}]);
        run_queueing(queued, None).await.unwrap();
        let expected = [(method.to_string(), json!(BLOCK))];
        assert_eq!(*changes.lock().unwrap(), expected, "{action}");
    }
}

#[tokio::test]
async fn queued_copy_mode_steps_go_to_the_pane_the_action_ran_on() {
    let (rig, _) = distracted("queue-copy", Fate::Stays).await;
    let (mut asked, _open) = open(&Request::Operations(BLOCK.into())).await.unwrap();
    rig.wm.focus(Some(&block_class(BLOCK)));

    let queued = json!([
        {"action": "pane.copy_mode.enter", "args": {}},
        {"action": "pane.copy_mode.move", "args": {"to": "down", "count": 2}},
        {"action": "pane.copy"},
    ]);
    // Until its window is known.
    while run_queueing(queued.clone(), None).await.is_err() {
        rig.wm.focus(Some(&block_class(BLOCK)));
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    let down = Move {
        to: To::Down,
        count: Some(2),
        select: false,
    };
    for expected in [Operation::Enter, Operation::Move(down), Operation::Copy] {
        let line = timeout(PATIENCE, asked.next_line()).await.unwrap().unwrap();
        let told: Operation = serde_json::from_str(&line.unwrap()).unwrap();
        assert_eq!(told, expected);
    }
}

#[tokio::test]
async fn a_queued_pane_action_fails_once_its_pane_is_gone() {
    let (rig, changes) = distracted("queue-gone", Fate::Closes).await;
    rig.wm.focus(Some(&block_class(BLOCK)));

    let queued = json!([{"action": "pane.close"}]);
    let told = run_queueing(queued, None).await.unwrap_err().to_string();
    assert!(told.contains(BLOCK), "{told}");
    assert_eq!(*changes.lock().unwrap(), []);
}

#[tokio::test]
async fn a_queued_pane_action_fails_if_the_action_ran_on_no_pane() {
    let (rig, changes) = distracted("queue-paneless", Fate::Stays).await;
    rig.wm.focus(None);

    let queued = json!([{"action": "pane.close"}]);
    let told = run_queueing(queued, None).await.unwrap_err().to_string();
    assert!(told.contains("ran on no pane"), "{told}");
    assert_eq!(*changes.lock().unwrap(), []);
}

#[tokio::test]
async fn an_action_on_a_host_shows_its_sessions() {
    let attic = fake_rex(&scratch("queue-attic"), |method, payload| match method {
        "session.attach_all" => Answer::Ok(json!({"sessions": []})),
        _ => queueing(method, payload),
    });
    let rig = Rig::start("queue-host", move |method, payload| match method {
        "hosts.list" => Answer::Ok(json!({"hosts": [
            {"id": "host:attic", "label": "attic", "endpoints": [attic]},
        ]})),
        "session.view" if payload["session_id"] == NEW => Answer::Refuse("session_not_found"),
        _ => one_session(method, payload),
    })
    .await;
    rig.until(|listing| {
        let listing: Value = serde_json::from_str(listing).unwrap();
        listing["hosts"][0] == json!({"label": "attic", "connected": true})
    })
    .await;

    let queued = json!([select(json!({"session_id": NEW}))]);
    run_queueing(queued, Some("attic")).await.unwrap();
    assert_eq!(rig.wm.shown(), Some(workspace(NEW, NEW_TAB)));
}

/// Rex asks the client that ran the action, not the pane that owns its block.
#[tokio::test]
async fn another_client_has_the_daemon_show_a_session() {
    let asks = |call: &str, action: &str| {
        json!({"type": "client_perform_requested", "payload": {
            "call_id": call, "action": action, "args": {"session_id": NEW}, "block_id": BLOCK,
        }})
    };
    let events = vec![asks("2", "session.select"), asks("3", "pane.close")];
    let (handler, replies) = asking(branch(), events);
    let rig = Rig::start("perform-select", move |method, payload| match method {
        "session.view" => unheard(method, payload),
        "block.close" => panic!("Rex would hold it until the action ends"),
        _ => handler(method, payload),
    })
    .await;

    eventually("the replies", || replies.lock().unwrap().len() == 2).await;
    let mut replies = replies.lock().unwrap().clone();
    replies.sort_by_key(|reply| reply["call_id"].to_string());
    assert_eq!(replies[0], json!({"call_id": "2", "result": null}));
    assert_eq!(replies[1]["error"]["code"], "refused");
    assert_eq!(rig.wm.shown(), Some(workspace(NEW, NEW_TAB)));
}

/// A list of hosts that names the configured server has the daemon connect to it twice.
#[tokio::test]
async fn the_configured_server_asks_once() {
    let itself = scratch("twin-prompt").join("rex.sock");
    let itself = format!("unix://{}", itself.display());
    let rig = Rig::start("twin-prompt", move |method, payload| match method {
        "server.status" => Answer::Ok(json!({"host_id": "eb5e47f5"})),
        "hosts.list" => Answer::Ok(json!({"hosts": [
            {"id": "host:desk", "label": "desk", "endpoints": [itself]},
        ]})),
        "session.attach_all" => {
            let asks = json!({"type": "client_prompt_requested", "payload": {
                "call_id": "1", "action": "checkout", "prompt": branch(),
            }});
            Answer::Then(json!({"sessions": [{"session_id": SESSION}]}), vec![asks])
        }
        _ => one_session(method, payload),
    })
    .await;

    rig.until(|listing| {
        let listing: Value = serde_json::from_str(listing).unwrap();
        listing["hosts"][0] == json!({"label": "desk", "connected": true})
    })
    .await;
    // The second would have come right after the host did.
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(rig.wm.popups().len(), 1);
}

const FLOATED: &str = "block:00000000-0000-0000-0000-00000000dddd";
const OVER: &str = "block:00000000-0000-0000-0000-00000000eeee";

/// Something a Rex client does to the one tab.
type Change = fn(&mut Value);

/// A layer that holds one block over the tab.
fn floating(block: &str, bounds: [f64; 4]) -> Value {
    json!({
        "kind": "floating", "bounds": bounds, "layer_id": format!("layer:{block}"),
        "layout": {"rect": bounds, "block_id": block},
        "blocks": [{"block_id": block, "label": "shell", "creator_name": TERMINAL_CREATOR}],
    })
}

/// A daemon that shows a tab of a Rex, starting as `first`; each rename of the session makes the
/// next of `changes` to the tab's layers.
async fn changing(name: &str, first: Value, changes: Vec<Change>) -> Rig {
    let state = Mutex::new((first, changes.into_iter()));
    let rig = Rig::start(name, move |method, payload| {
        let (view, changes) = &mut *state.lock().unwrap();
        if method == "session.set_label" {
            changes.next().expect("a change")(&mut view["windows"][0]["layers"]);
            view["revision"] = json!(view["revision"].as_u64().unwrap() + 1);
        }
        match method {
            "session.view" => Answer::Ok(view.clone()),
            _ => one_session(method, payload),
        }
    })
    .await;
    rig.until(|listing| listing.contains(SESSION)).await;
    send(&Request::Show(TAB.into())).await.unwrap();
    rig
}

/// Make the next change, and wait until the daemon has followed it.
async fn next_change() {
    let rename = Rename {
        target: SESSION.into(),
        label: "work".into(),
    };
    send(&Request::Rename(rename)).await.unwrap();
}

/// A block floated in Rex floats here, where Rex has it, and is tiled again when Rex does so.
#[tokio::test]
async fn a_floated_block_floats_until_it_is_tiled_again() {
    let start = view(SESSION, TAB, &[BLOCK, FLOATED]);
    let rig = changing(
        "floated",
        start,
        vec![
            |layers| {
                *layers = view(SESSION, TAB, &[BLOCK])["windows"][0]["layers"].clone();
                let layer = floating(FLOATED, [0.2, 0.2, 0.5, 0.5]);
                layers.as_array_mut().unwrap().push(layer);
            },
            |layers| layers[1] = floating(FLOATED, [0.1, 0.1, 0.5, 0.5]),
            |layers| {
                *layers = view(SESSION, TAB, &[BLOCK, FLOATED])["windows"][0]["layers"].clone()
            },
        ],
    )
    .await;
    let class = block_class(FLOATED);
    assert_eq!(rig.wm.floats(), []);

    next_change().await;
    let at = |area: [f64; 4]| [(class.clone(), area.into())];
    eventually("the block to float", || {
        rig.wm.floats() == at([0.2, 0.2, 0.5, 0.5])
    })
    .await;
    assert_eq!(rig.wm.arranged().last(), Some(&Tree::Leaf(BLOCK.into())));
    next_change().await;
    eventually("the block to move", || {
        rig.wm.floats() == at([0.1, 0.1, 0.5, 0.5])
    })
    .await;
    next_change().await;
    eventually("the block to be tiled", || rig.wm.floats().is_empty()).await;
    assert_eq!(rig.wm.spawns(&class), 1, "in the window it had");
}

/// Blocks float in Rex's order, and only what Rex moves is moved: the user may have moved others.
#[tokio::test]
async fn floating_blocks_follow_rexs_order() {
    let mut start = view(SESSION, TAB, &[BLOCK]);
    let layers = start["windows"][0]["layers"].as_array_mut().unwrap();
    layers.push(floating(FLOATED, [0.2, 0.2, 0.5, 0.5]));
    layers.push(floating(OVER, [0.3, 0.3, 0.5, 0.5]));
    let rig = changing(
        "float-order",
        start,
        vec![|layers| layers.as_array_mut().unwrap().swap(1, 2)],
    )
    .await;
    let [low, high] = [
        (block_class(FLOATED), [0.2, 0.2, 0.5, 0.5].into()),
        (block_class(OVER), [0.3, 0.3, 0.5, 0.5].into()),
    ];

    eventually("both to float", || {
        rig.wm.floats() == [low.clone(), high.clone()]
    })
    .await;
    let placed = rig.wm.floated();
    next_change().await;
    eventually("the other to be in front", || {
        rig.wm.floats() == [high.clone(), low.clone()]
    })
    .await;
    assert_eq!(rig.wm.floated(), placed, "moved for nothing");
}

/// The window manager raises a window that is dragged, though Rex has its layer in front already.
#[tokio::test]
async fn a_dragged_float_goes_back_behind_its_layers_other_block() {
    const HALVES: [[f64; 4]; 2] = [[0.2, 0.2, 0.3, 0.6], [0.5, 0.2, 0.3, 0.6]];

    let mut first = layers(&[BLOCK], &[FLOATED]);
    let half = |block: &str, rect: [f64; 4]| json!({"block_id": block, "rect": rect});
    first[1]["layout"] = json!({"split": {
        "direction": "horizontal", "ratio": 0.5,
        "before": half(FLOATED, HALVES[0]), "after": half(OVER, HALVES[1]),
    }});
    first[1]["blocks"] = json!([FLOATED, OVER].map(|block| {
        json!({"block_id": block, "label": "shell", "creator_name": TERMINAL_CREATOR})
    }));
    let (rig, _) = layered("float-pair", first, |_, _, _| {}).await;
    let order = [
        (block_class(FLOATED), HALVES[0].into()),
        (block_class(OVER), HALVES[1].into()),
    ];
    eventually("both to float", || rig.wm.floats() == order).await;

    // Raised, but not moved.
    rig.wm.drag(FLOATED, HALVES[0].into());
    eventually("the order to be Rex's again", || rig.wm.floats() == order).await;
}

/// A minimized block runs on with its window out of the tab, stays listed, and gets the window
/// back when Rex restores it.
#[tokio::test]
async fn a_minimized_block_s_window_leaves_the_tab_until_it_is_back() {
    let mut start = view(SESSION, TAB, &[BLOCK]);
    let layers = start["windows"][0]["layers"].as_array_mut().unwrap();
    layers.push(floating(FLOATED, [0.2, 0.2, 0.5, 0.5]));
    let rig = changing(
        "minimized",
        start,
        vec![|layers| layers[1]["state"] = json!("minimized"), |layers| {
            layers[1]["state"] = json!("normal")
        }],
    )
    .await;
    let (tab, class) = (workspace(SESSION, TAB), block_class(FLOATED));
    eventually("the block to float", || rig.wm.floats().len() == 1).await;

    next_change().await;
    eventually("its window to leave", || {
        !rig.wm.classes(&tab).contains(&class)
    })
    .await;
    rig.until(|listing| listing.contains(FLOATED)).await;
    next_change().await;
    eventually("it to be back", || rig.wm.classes(&tab).contains(&class)).await;
    assert_eq!(rig.wm.spawns(&class), 1);
}

/// The tab stays, with nothing in its layout.
#[tokio::test]
async fn a_tab_of_floating_blocks_only_is_kept() {
    let rig = changing(
        "only-floats",
        view(SESSION, TAB, &[BLOCK]),
        vec![|layers| {
            layers[0]["layout"] = Value::Null;
            layers[0]["blocks"] = json!([]);
            let layer = floating(BLOCK, [0.2, 0.2, 0.5, 0.5]);
            layers.as_array_mut().unwrap().push(layer);
        }],
    )
    .await;

    next_change().await;
    eventually("the block to float", || rig.wm.floats().len() == 1).await;
    assert_eq!(rig.wm.forgotten(), 0, "the tab was left");
}

/// The requests a fake Rex got that change its layers.
type Asked = Arc<Mutex<Vec<(String, Value)>>>;

/// The layers of a tab with `tiled` side by side, and `over` in floating layers over them.
fn layers(tiled: &[&str], over: &[&str]) -> Value {
    let mut layers = view(SESSION, TAB, tiled)["windows"][0]["layers"].clone();
    let floats = over.iter().map(|b| floating(b, [0.2, 0.2, 0.6, 0.6]));
    layers.as_array_mut().unwrap().extend(floats);
    layers
}

/// A daemon that shows a tab, starting with `first`; its Rex changes the layers by `apply`.
async fn layered(
    name: &str,
    first: Value,
    apply: impl Fn(&str, &Value, &mut Value) + Send + Sync + 'static,
) -> (Rig, Asked) {
    const CHANGES: [&str; 5] = [
        "session.raise_layer",
        "session.resize_layer",
        "session.float_block",
        "session.move_block",
        "session.set_layer_state",
    ];
    let asked = Asked::default();
    let requests = asked.clone();
    let mut start = view(SESSION, TAB, &[BLOCK]);
    start["windows"][0]["layers"] = first;
    let state = Mutex::new(start);

    let rig = Rig::start(name, move |method, payload| {
        let mut view = state.lock().unwrap();
        if CHANGES.contains(&method) {
            let request = (method.to_string(), payload.clone());
            requests.lock().unwrap().push(request);
            apply(method, payload, &mut view["windows"][0]["layers"]);
            view["revision"] = json!(view["revision"].as_u64().unwrap() + 1);
        }
        match method {
            "session.view" => Answer::Ok(view.clone()),
            _ => one_session(method, payload),
        }
    })
    .await;
    rig.until(|listing| listing.contains(SESSION)).await;
    send(&Request::Show(TAB.into())).await.unwrap();
    (rig, asked)
}

/// The focused pane floats, and goes back beside the neighbour it had.
#[tokio::test]
async fn float_floats_the_focused_pane_and_tiles_it_again() {
    let first = layers(&[FLOATED, BLOCK, OVER], &[]);
    let (rig, asked) = layered("float-key", first.clone(), move |method, _, now| {
        *now = match method {
            "session.float_block" => layers(&[BLOCK, OVER], &[FLOATED]),
            _ => first.clone(),
        };
    })
    .await;
    rig.wm.focus(None);
    assert!(send(&Request::Float).await.is_err(), "nothing is focused");

    rig.wm.focus(Some(&block_class(FLOATED)));
    send(&Request::Float).await.unwrap();
    assert_eq!(rig.wm.floats().len(), 1);
    send(&Request::Float).await.unwrap();
    assert_eq!(rig.wm.floats(), []);
    let float = json!({"session_id": SESSION, "block_id": FLOATED, "bounds": [0.2, 0.2, 0.6, 0.6]});
    let back = json!({
        "session_id": SESSION, "block_id": FLOATED, "anchor_block_id": BLOCK,
        "direction": "horizontal", "side": "before", "ratio": 0.5,
    });
    assert_eq!(
        asked.lock().unwrap()[..],
        [
            ("session.float_block".to_string(), float),
            ("session.move_block".to_string(), back),
        ]
    );
}

/// One that Rex floated goes beside the last tiled pane; without any, it stays.
#[tokio::test]
async fn float_tiles_a_pane_that_rex_floated() {
    let (rig, asked) = layered(
        "float-rexs",
        layers(&[BLOCK, OVER], &[FLOATED]),
        |_, _, _| {},
    )
    .await;
    rig.wm.focus(Some(&block_class(FLOATED)));
    send(&Request::Float).await.unwrap();
    let to = asked.lock().unwrap()[0].1["anchor_block_id"].clone();
    assert_eq!(to, OVER);
    rig.daemon.abort();

    let mut alone = layers(&[BLOCK], &[FLOATED]);
    alone[0]["layout"] = Value::Null;
    alone[0]["blocks"] = json!([]);
    let (rig, asked) = layered("float-alone", alone, |_, _, _| {}).await;
    rig.wm.focus(Some(&block_class(FLOATED)));
    assert!(send(&Request::Float).await.is_err());
    assert!(asked.lock().unwrap().is_empty());
}

/// Panes come back in the opposite order they were minimized in; those minimized elsewhere last,
/// from front to back.
#[tokio::test]
async fn restore_brings_back_the_pane_minimized_last() {
    let mut first = layers(&[BLOCK], &["block:elsewhere", FLOATED, OVER]);
    first[1]["state"] = json!("minimized");
    let (rig, asked) = layered("minimize", first, |_, payload, now| {
        let mut layers = now.as_array_mut().unwrap().iter_mut();
        let layer = layers.find(|l| l["layer_id"] == payload["layer_id"]);
        layer.expect("the layer")["state"] = payload["state"].clone();
    })
    .await;
    let tab = workspace(SESSION, TAB);

    rig.wm.focus(Some(&block_class(BLOCK)));
    assert!(send(&Request::Minimize).await.is_err(), "it is tiled");
    for block in [OVER, FLOATED] {
        rig.wm.focus(Some(&block_class(block)));
        send(&Request::Minimize).await.unwrap();
        assert!(!rig.wm.classes(&tab).contains(&block_class(block)));
        assert!(rig.wm.classes(SHELF).contains(&block_class(block)));
    }
    asked.lock().unwrap().clear();

    // Hidden, and nothing focused.
    rig.wm.focus(None);
    send(&Request::Hide(TAB.into())).await.unwrap();
    for block in [FLOATED, OVER, "block:elsewhere"] {
        send(&Request::Restore).await.unwrap();
        assert!(rig.wm.classes(&tab).contains(&block_class(block)));
        assert_eq!(rig.wm.spawns(&block_class(block)), 1, "it kept its window");
        let (method, payload) = asked.lock().unwrap().pop().unwrap();
        assert_eq!(method, "session.set_layer_state");
        assert_eq!(
            payload,
            json!({
                "session_id": SESSION, "layer_id": format!("layer:{block}"),
                "state": "normal", "focus": true,
            })
        );
    }
    assert!(rig.wm.shown_tabs().await.unwrap().contains(&tab));
    assert!(send(&Request::Restore).await.is_err(), "none is left");
}

/// It comes back where Rex has it, even if it went elsewhere meanwhile, and takes the focus.
#[tokio::test]
async fn a_restored_pane_is_placed_anew_and_focused() {
    let first = layers(&[BLOCK], &[OVER, FLOATED]);
    let (rig, _) = layered("restored", first, |_, payload, now| {
        let mut layers = now.as_array_mut().unwrap().iter_mut();
        let layer = layers.find(|l| l["layer_id"] == payload["layer_id"]);
        layer.expect("the layer")["state"] = payload["state"].clone();
    })
    .await;
    eventually("both to float", || rig.wm.floats().len() == 2).await;
    let class = block_class(OVER);
    rig.wm.focus(Some(&class));
    send(&Request::Minimize).await.unwrap();
    rig.wm.focus(Some(&block_class(BLOCK)));
    let placed = rig.wm.floated();

    send(&Request::Show(format!("layer:{OVER}"))).await.unwrap();
    eventually("it to be placed", || rig.wm.floated() == placed + 1).await;
    eventually("it to be focused", || {
        rig.wm.focused_class().as_deref() == Some(class.as_str())
    })
    .await;
    assert!(send(&Request::Show(format!("layer:{OVER}"))).await.is_err());
}

/// Whatever Rex does to the floating panes meanwhile, a question stays in front of them.
#[tokio::test]
async fn a_question_stays_in_front_of_floating_panes() {
    // Each takes the place of the layers before it.
    let changes = [
        layers(&[BLOCK], &[OVER, FLOATED]),
        layers(&[BLOCK], &[OVER, FLOATED, "block:new"]),
        layers(&[BLOCK], &[FLOATED]),
    ];
    let mut start = view(SESSION, TAB, &[BLOCK]);
    start["windows"][0]["layers"] = layers(&[BLOCK], &[FLOATED, OVER]);
    let state = Mutex::new((start, changes.clone().into_iter()));
    let rig = Rig::start("prompt-front", move |method, payload| {
        let (view, changes) = &mut *state.lock().unwrap();
        match method {
            "session.view" => Answer::Ok(view.clone()),
            "session.set_label" if payload["label"] == "ask" => Answer::Then(
                json!({}),
                vec![json!({"type": "client_prompt_requested", "payload": {
                    "call_id": "1", "action": "checkout", "prompt": branch(), "timeout_ms": 300_000,
                }})],
            ),
            "session.set_label" => {
                view["windows"][0]["layers"] = changes.next().expect("a change");
                view["revision"] = json!(view["revision"].as_u64().unwrap() + 1);
                Answer::Ok(json!({}))
            }
            _ => one_session(method, payload),
        }
    })
    .await;
    rig.until(|listing| listing.contains(SESSION)).await;
    send(&Request::Show(TAB.into())).await.unwrap();
    eventually("both to float", || rig.wm.floats().len() == 2).await;

    let ask = Rename {
        target: SESSION.into(),
        label: "ask".into(),
    };
    send(&Request::Rename(ask)).await.unwrap();
    eventually("the question", || !rig.wm.popups().is_empty()).await;
    for now in changes {
        next_change().await;
        let floats = now.as_array().unwrap().len() - 1;
        eventually("the floats to follow", || rig.wm.floats().len() == floats).await;
        eventually("the question to be in front", || {
            rig.wm.front().as_deref() == Some(PROMPT_CLASS)
        })
        .await;
    }
}

/// Rex hears where the user leaves a floating window, which then stays put.
#[tokio::test]
async fn a_dragged_float_goes_to_rex() {
    let first = layers(&[BLOCK], &[FLOATED, OVER]);
    let (rig, asked) = layered("dragged", first, |method, payload, now| {
        let layers = now.as_array_mut().unwrap();
        let mut each = layers.iter();
        let at = each.position(|l| l["layer_id"] == payload["layer_id"]);
        let mut layer = layers.remove(at.expect("the layer"));
        match method {
            "session.raise_layer" => layers.push(layer),
            _ => {
                layer["layout"]["rect"] = payload["bounds"].clone();
                layers.insert(at.unwrap(), layer);
            }
        }
    })
    .await;
    eventually("both to float", || rig.wm.floats().len() == 2).await;
    let class = block_class(FLOATED);
    let place = || {
        let mut floats = rig.wm.floats().into_iter();
        floats.find(|(c, _)| *c == class).unwrap().1
    };
    let methods = || {
        let asked = std::mem::take(&mut *asked.lock().unwrap());
        asked
            .into_iter()
            .map(|(method, _)| method)
            .collect::<Vec<_>>()
    };
    let placed = rig.wm.floated();

    rig.wm.drag(FLOATED, [0.1, 0.3, 0.5, 0.4].into());
    eventually("Rex to hear", || asked.lock().unwrap().len() == 2).await;
    let (_, sent) = asked.lock().unwrap()[1].clone();
    assert_eq!(sent["bounds"], json!([0.1, 0.3, 0.5, 0.4]));
    assert_eq!(methods(), ["session.raise_layer", "session.resize_layer"]);
    send(&Request::Show(TAB.into())).await.unwrap();
    assert_eq!(rig.wm.floated(), placed, "it was moved again");
    assert_eq!(rig.wm.front(), Some(class.clone()));

    // A click moves nothing.
    rig.wm.drag(FLOATED, [0.1, 0.3, 0.5, 0.4].into());
    // Out of the tab, twice: Rex has it at the edge already the second time.
    for _ in 0..2 {
        rig.wm.drag(FLOATED, [0.8, -0.2, 0.5, 0.4].into());
        eventually("it to come back in", || {
            place() == Area::from([0.5, 0.0, 0.5, 0.4])
        })
        .await;
        assert_eq!(methods(), ["session.resize_layer"]);
    }
}

/// Which block of the tab a fake Rex has zoomed.
type Zoomed = Arc<Mutex<Option<String>>>;

/// A daemon that shows a tab of three blocks. A rename of the session to a block's ID has another
/// client of Rex zoom it, and one to anything else restore it.
async fn zooming(name: &str, refusal: Option<&'static str>) -> (Rig, Zoomed) {
    let zoomed = Zoomed::default();
    let rexs = zoomed.clone();
    let revision = Mutex::new(1);
    let focused = Mutex::new(BLOCK.to_string());
    let rig = Rig::start(name, move |method, payload| {
        let mut zoomed = rexs.lock().unwrap();
        let mut revision = revision.lock().unwrap();
        let mut focused = focused.lock().unwrap();
        // A change of it ends the zoom of another.
        let mut focus = |block: &str, zoomed: &mut Option<String>| {
            *focused = block.into();
            zoomed.take_if(|zoomed| zoomed != block);
        };
        match method {
            "session.view" => {
                let mut view = view(SESSION, TAB, &[BLOCK, FLOATED, OVER]);
                view["windows"][0]["focused_block_id"] = json!(*focused);
                view["revision"] = json!(*revision);
                view["windows"][0]["tiled_zoomed_block_id"] = json!(*zoomed);
                return Answer::Ok(view);
            }
            "session.zoom_block" => {
                if let Some(code) = refusal {
                    return Answer::Refuse(code);
                }
                let block = payload["block_id"].as_str().map(str::to_string);
                focus(block.as_deref().unwrap(), &mut zoomed);
                if payload["zoom"] == true {
                    *zoomed = block;
                } else if *zoomed == block {
                    *zoomed = None;
                }
            }
            "session.set_label" => {
                let label = payload["label"].as_str().unwrap();
                *zoomed = label.starts_with("block:").then(|| label.to_string());
                if zoomed.is_some() {
                    focus(label, &mut zoomed);
                }
            }
            "session.focus_block" => focus(payload["block_id"].as_str().unwrap(), &mut zoomed),
            _ => return one_session(method, payload),
        }
        *revision += 1;
        Answer::Then(json!({"revision": *revision}), vec![changed(*revision)])
    })
    .await;
    rig.until(|listing| listing.contains(SESSION)).await;
    (rig, zoomed)
}

fn changed(revision: u64) -> Value {
    json!({"type": "session_event", "payload": {
        "session_id": SESSION,
        "event": {"type": "session_view_changed", "payload": {"revision": revision}},
    }})
}

async fn zoom_elsewhere(block: Option<&str>) {
    let rename = Rename {
        target: SESSION.into(),
        label: block.unwrap_or("none").into(),
    };
    send(&Request::Rename(rename)).await.unwrap();
}

/// Wait until both the windows and Rex have `block` fill the tab, or none.
async fn fills(rig: &Rig, rexs: &Zoomed, block: Option<&str>) {
    let (tab, class) = (workspace(SESSION, TAB), block.map(block_class));
    eventually(&format!("{block:?} to fill the tab"), || {
        rig.wm.filling(&tab) == class && rexs.lock().unwrap().as_deref() == block
    })
    .await;
}

#[tokio::test]
async fn zoom_zooms_the_focused_pane_and_restores_it() {
    let (rig, rexs) = zooming("zoom-key", None).await;
    send(&Request::Show(TAB.into())).await.unwrap();
    rig.wm.focus(None);
    assert!(send(&Request::Zoom).await.is_err(), "nothing is focused");

    rig.wm.focus(Some(&block_class(FLOATED)));
    send(&Request::Zoom).await.unwrap();
    fills(&rig, &rexs, Some(FLOATED)).await;
    send(&Request::Zoom).await.unwrap();
    fills(&rig, &rexs, None).await;
}

/// Rex heard of the user's focus before another client zoomed: it isn't told again.
#[tokio::test]
async fn a_zoom_made_elsewhere_outlasts_the_focus_before_it() {
    // Whether the daemon hears of the focus twice is up to chance.
    for _ in 0..10 {
        let (rig, rexs) = zooming("zoom-late", None).await;
        send(&Request::Show(TAB.into())).await.unwrap();
        fills(&rig, &rexs, None).await;
        rig.wm.focus(Some(&block_class(FLOATED)));
        rig.wm.focus(Some(&block_class(OVER)));
        zoom_elsewhere(Some(BLOCK)).await;
        fills(&rig, &rexs, Some(BLOCK)).await;

        send(&Request::Hide(TAB.into())).await.unwrap();
        send(&Request::Show(TAB.into())).await.unwrap();
        for _ in 0..10 {
            moment().await;
        }
        fills(&rig, &rexs, Some(BLOCK)).await;
        rig.daemon.abort();
    }
}

/// Windows that open beside a zoomed one take the focus, and with it the zoom: that is no wish of
/// the user's.
#[tokio::test]
async fn a_tab_zoomed_before_it_opens_stays_so() {
    let (rig, rexs) = zooming("zoom-open", None).await;
    zoom_elsewhere(Some(BLOCK)).await;
    send(&Request::Show(TAB.into())).await.unwrap();
    fills(&rig, &rexs, Some(BLOCK)).await;

    // It gets another window, zoomed too.
    rig.wm.quit(&block_class(BLOCK)).await;
    eventually("another window", || rig.wm.spawns(&block_class(BLOCK)) == 2).await;
    fills(&rig, &rexs, Some(BLOCK)).await;
}

/// The pane that fills the tab has the focus, if the tab has.
#[tokio::test]
async fn a_tab_zoomed_while_hidden_shows_zoomed() {
    let (rig, rexs) = zooming("zoom-hidden", None).await;
    send(&Request::Show(TAB.into())).await.unwrap();
    rig.wm.focus(Some(&block_class(BLOCK)));
    send(&Request::Hide(TAB.into())).await.unwrap();
    zoom_elsewhere(Some(OVER)).await;

    send(&Request::Show(TAB.into())).await.unwrap();
    fills(&rig, &rexs, Some(OVER)).await;
    assert_eq!(rig.wm.focused_class(), Some(block_class(OVER)));

    rig.wm.focus(Some("firefox"));
    zoom_elsewhere(Some(BLOCK)).await;
    fills(&rig, &rexs, Some(BLOCK)).await;
    assert_eq!(rig.wm.focused_class().as_deref(), Some("firefox"));
}

#[tokio::test]
async fn a_zoom_that_rex_refuses_is_undone() {
    let (rig, rexs) = zooming("zoom-refused", Some("conflict")).await;
    send(&Request::Show(TAB.into())).await.unwrap();
    fills(&rig, &rexs, None).await;

    rig.wm.zoom_by_hand(BLOCK, Zoom::In);
    fills(&rig, &rexs, None).await;
}

/// Who zooms or restores what.
#[derive(Clone, Debug)]
enum Zooming {
    Elsewhere(Option<&'static str>),
    ByHand(&'static str, Zoom),
    Focus(&'static str),
    /// The tab is hidden and shown again.
    Reshown,
}

/// Whoever zooms or restores a pane, the other side follows.
#[hegel::test(test_cases = 15)]
fn windows_and_rex_agree_on_the_zoom(tc: hegel::TestCase) {
    let blocks = || gs::sampled_from(vec![BLOCK, FLOATED, OVER]);
    let mut steps = Vec::new();
    for _ in 0..tc.draw(gs::integers::<usize>().min_value(1).max_value(6)) {
        let block = tc.draw(blocks());
        steps.push(match tc.draw(gs::integers::<u8>().max_value(5)) {
            0 => Zooming::Elsewhere(None),
            1 => Zooming::Elsewhere(Some(block)),
            2 => Zooming::ByHand(block, Zoom::In),
            3 => Zooming::ByHand(block, Zoom::Out),
            4 => Zooming::Focus(block),
            _ => Zooming::Reshown,
        });
    }

    let mut runtime = tokio::runtime::Builder::new_current_thread();
    let runtime = runtime.enable_all().build().unwrap();
    runtime.block_on(async {
        let (rig, rexs) = zooming("zoom-any", None).await;
        send(&Request::Show(TAB.into())).await.unwrap();
        fills(&rig, &rexs, None).await;

        let mut wanted = None;
        for step in steps {
            wanted = match step {
                Zooming::Elsewhere(block) => {
                    zoom_elsewhere(block).await;
                    block
                }
                Zooming::ByHand(block, zoom) => {
                    rig.wm.zoom_by_hand(block, zoom);
                    (zoom == Zoom::In).then_some(block)
                }
                // On another pane, it ends the zoom.
                Zooming::Focus(block) => {
                    rig.wm.focus(Some(&block_class(block)));
                    wanted.filter(|zoomed| *zoomed == block)
                }
                Zooming::Reshown => {
                    send(&Request::Hide(TAB.into())).await.unwrap();
                    send(&Request::Show(TAB.into())).await.unwrap();
                    wanted
                }
            };
            fills(&rig, &rexs, wanted).await;
        }
        rig.daemon.abort();
    });
}

const FIREFOX: &str = "firefox";

/// Where the focused window of another program is, as the daemon tells.
async fn native() -> Native {
    let native = send(&Request::Native).await.unwrap();
    serde_json::from_value(native).unwrap()
}

async fn send_native(to: Place) {
    let window = native().await.window;
    send(&Request::Send(SendWindow { window, to }))
        .await
        .unwrap();
}

#[tokio::test]
async fn another_program_s_window_goes_into_a_tab_and_out() {
    let rig = Rig::start("send", one_session).await;
    rig.until(|listing| listing.contains(SESSION)).await;
    rig.wm.focus(Some(FIREFOX));
    let was = native().await;
    assert_eq!((was.tab, was.last), (None, None));

    let home = workspace(SESSION, TAB);
    send_native(Place::Tab(TAB.into())).await;
    let both = BTreeSet::from([FIREFOX.to_string(), block_class(BLOCK)]);
    assert_eq!(rig.wm.classes(&home), both);
    assert_eq!(rig.wm.shown(), Some(home.clone()));
    assert_eq!(rig.wm.focused_class().as_deref(), Some(FIREFOX));
    let is = native().await;
    assert_eq!(is.tab.as_deref(), Some(TAB));
    assert_eq!(is.last.as_deref(), Some(TAB));

    send_native(Place::Out).await;
    assert_eq!(rig.wm.classes(&home), BTreeSet::from([block_class(BLOCK)]));
    assert_eq!(rig.wm.focused_class().as_deref(), Some(FIREFOX));
}

#[tokio::test]
async fn sending_is_an_action_only_with_another_program_s_window_focused() {
    let rig = Rig::start("send-action", one_session).await;
    rig.until(|listing| listing.contains(SESSION)).await;
    let sends = async || {
        let actions = send(&Request::Actions).await.unwrap();
        let actions: Vec<Action> = serde_json::from_value(actions).unwrap();
        let sends = actions.into_iter().filter(|a| a.id == "send");
        sends.map(|a| a.target).collect::<Vec<_>>()
    };

    assert_eq!(sends().await, []);
    rig.wm.focus(Some(FIREFOX));
    assert_eq!(sends().await, [Some(TAB.to_string())]);

    send(&Request::Show(TAB.into())).await.unwrap();
    rig.wm.focus(Some(&block_class(BLOCK)));
    assert_eq!(sends().await, []);
}

#[tokio::test]
async fn a_pane_is_not_sent() {
    let rig = Rig::start("send-pane", one_session).await;
    rig.until(|listing| listing.contains(SESSION)).await;
    send(&Request::Show(TAB.into())).await.unwrap();
    rig.wm.focus(Some(&block_class(BLOCK)));

    let refused = send(&Request::Native).await.unwrap_err().to_string();
    assert!(refused.contains("Rex pane"), "{refused}");
    let pane = rig.wm.windows().await.unwrap().remove(0).address;
    let to = Place::Out;
    let sent = send(&Request::Send(SendWindow { window: pane, to })).await;
    assert!(sent.is_err());
}

#[tokio::test]
async fn a_closed_tab_leaves_other_programs_windows_to_the_user() {
    let closed = AtomicBool::new(false);
    let rig = Rig::start("send-closed", move |method, payload| match method {
        "session.close_window" => {
            closed.store(true, Ordering::SeqCst);
            Answer::Ok(json!({}))
        }
        "session.view" if closed.load(Ordering::SeqCst) => {
            let mut view = view(SESSION, TAB, &[BLOCK]);
            view["windows"] = json!([]);
            view["revision"] = json!(2);
            Answer::Ok(view)
        }
        _ => one_session(method, payload),
    })
    .await;
    rig.until(|listing| listing.contains(SESSION)).await;
    rig.wm.focus(Some(FIREFOX));
    send_native(Place::Tab(TAB.into())).await;

    send(&Request::CloseTab(TAB.into())).await.unwrap();
    assert_eq!(rig.wm.open(), [FIREFOX]);
    assert_eq!(rig.wm.classes(&workspace(SESSION, TAB)), BTreeSet::new());
}

/// The old one's windows close before the daemon knows Rex's tabs.
#[tokio::test]
async fn an_updated_terminal_opens_the_panes_anew() {
    let mut rig = Rig::start("term-updated", one_session).await;
    rig.until(|listing| listing.contains(SESSION)).await;
    send(&Request::Show(TAB.into())).await.unwrap();
    let class = block_class(BLOCK);
    eventually("the pane", || rig.wm.open().contains(&class)).await;

    rig.wm.end_by("new-term --font Hack --replace");
    rig.update("new-term --font Hack").await;
    eventually("another window", || rig.wm.spawns(&class) == 2).await;
    eventually("the pane again", || rig.wm.open().contains(&class)).await;
}
