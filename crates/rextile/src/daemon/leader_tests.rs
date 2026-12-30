//! Rex's key bindings after a leader key: what runs, and that the user's binds come back.

use std::sync::{Arc, Mutex};

use anyhow::Result;
use rextile_pane::ipc::{Request, open, send};
use rextile_pane::leader::{Chosen, wait};
use rextile_pane::operate::Task;
use serde_json::{Value, json};
use tokio::io::{BufReader, Lines};
use tokio::net::unix::{OwnedReadHalf, OwnedWriteHalf};
use tokio::sync::oneshot;
use tokio::task::JoinHandle;
use tokio::time::timeout;

use super::rig::{BLOCK, Rig, SESSION, TAB, one_session};
use crate::model::block_class;
use crate::testing::{Answer, FakeWm, PATIENCE, eventually, fake_rex, scratch, view};
use crate::wm::Binds;

const BROWSER: &str = "firefox";
const FORWARD: &str = "client.key.forward";

type Calls = Arc<Mutex<Vec<(String, Value)>>>;

/// A daemon whose Rex has bindings, and the focused window of one of its panes.
struct Led {
    rig: Rig,
    /// What was run on Rex.
    calls: Calls,
    tasks: (Lines<BufReader<OwnedReadHalf>>, OwnedWriteHalf),
}

impl Led {
    async fn start(name: &str) -> Self {
        let calls = Calls::default();
        let called = calls.clone();
        let rig = Rig::start(name, move |method, payload| {
            if matches!(method, "client.action" | "client.key" | "block.close") {
                called
                    .lock()
                    .unwrap()
                    .push((method.into(), payload.clone()));
            }
            match method {
                "client.keymap" => Answer::Ok(json!({"bindings": [
                    {"keys": ["j"], "action": "down", "args": {}, "mode": "resize"},
                    {"keys": ["ctrl+b", "u"], "action": "hello", "args": {"loud": true}},
                ]})),
                "client.action" if payload["action"] != "hello" => Answer::Refuse("not_found"),
                _ => one_session(method, payload),
            }
        })
        .await;
        rig.until(|listing| listing.contains(SESSION)).await;
        send(&Request::Show(TAB.into())).await.unwrap();
        let tasks = open(&Request::Operations(BLOCK.into())).await.unwrap();
        let led = Self { rig, calls, tasks };
        led.focus_pane();
        led
    }

    fn focus_pane(&self) {
        self.rig.wm.focus(Some(&block_class(BLOCK)));
    }

    /// Its window waits, with the binds off.
    async fn wait(&self) -> Waiting {
        let (choose, chosen) = oneshot::channel();
        let done = tokio::spawn(wait(BLOCK.into(), chosen));
        eventually("the binds to be off", || !self.rig.wm.has_binds()).await;
        Waiting { choose, done }
    }

    async fn run(&self, chosen: Chosen) -> Result<()> {
        let waiting = self.wait().await;
        waiting.choose.send(chosen).unwrap();
        let done = timeout(PATIENCE, waiting.done).await.unwrap().unwrap();
        assert!(self.rig.wm.has_binds());
        done
    }

    fn called(&self) -> Vec<(String, Value)> {
        std::mem::take(&mut self.calls.lock().unwrap())
    }
}

struct Waiting {
    choose: oneshot::Sender<Chosen>,
    done: JoinHandle<Result<()>>,
}

impl Waiting {
    /// The binds came back by themselves, and the window hears of it.
    async fn ends(self, wm: &FakeWm, why: &str) {
        eventually(why, || wm.has_binds()).await;
        let done = timeout(PATIENCE, self.done).await.expect(why).unwrap();
        done.expect(why);
    }
}

fn chosen(action: &str, args: Value) -> Chosen {
    Chosen {
        action: action.into(),
        args,
        key: json!({"key": "key_u"}),
        prefix: vec!["ctrl+b".into()],
    }
}

#[tokio::test]
async fn the_leader_gives_the_focused_window_rex_s_bindings() {
    let mut led = Led::start("leader-keymap").await;
    // Until its window is known.
    let given = async { while send(&Request::RexKey).await.is_err() {} };
    timeout(PATIENCE, given).await.unwrap();
    let line = timeout(PATIENCE, led.tasks.0.next_line()).await.unwrap();
    let Task::Lead { bindings } = serde_json::from_str(&line.unwrap().unwrap()).unwrap() else {
        panic!("another task");
    };
    // That of a mode is left out.
    let [hello] = &bindings[..] else {
        panic!("{bindings:?}");
    };
    assert_eq!(hello.keys, ["ctrl+b", "u"]);
    assert!(led.rig.wm.has_binds(), "the window is yet to ask");
}

#[tokio::test]
async fn the_leader_works_in_rextile_term_s_panes_only() {
    let led = Led::start("leader-where").await;
    led.rig.wm.focus(Some(BROWSER));
    let told = send(&Request::RexKey).await.unwrap_err().to_string();
    assert!(told.contains("isn't a Rex pane"), "{told}");

    let Led { rig, tasks, .. } = led;
    drop(tasks);
    rig.wm.focus(Some(&block_class(BLOCK)));
    // Until its window is known to be gone.
    let refused = async {
        loop {
            let told = send(&Request::RexKey).await.err();
            if told.is_some_and(|why| why.to_string().contains("only rextile-term's")) {
                return;
            }
        }
    };
    timeout(PATIENCE, refused).await.unwrap();
    assert!(rig.wm.has_binds());
}

#[tokio::test]
async fn what_is_chosen_runs_on_the_waiting_pane() {
    let led = Led::start("leader-run").await;
    led.run(chosen("hello", json!({"loud": true})))
        .await
        .unwrap();
    let action = json!({
        "action": "hello", "args": {"loud": true}, "origin": "key",
        "session_id": SESSION, "block_id": BLOCK, "servers": [],
    });
    assert_eq!(led.called(), [("client.action".into(), action)]);

    led.run(chosen(FORWARD, Value::Null)).await.unwrap();
    let key = json!({
        "session_id": SESSION, "block_id": BLOCK,
        "key": {"key": "key_u"}, "prefix": ["ctrl+b"],
    });
    assert_eq!(led.called(), [("client.key".into(), key)]);

    led.run(chosen("pane.close", Value::Null)).await.unwrap();
    let [(method, closed)] = &led.called()[..] else {
        panic!("one call");
    };
    assert_eq!(
        (method.as_str(), &closed["block_id"]),
        ("block.close", &json!(BLOCK))
    );
}

#[tokio::test]
async fn an_action_rextile_lacks_is_told() {
    let led = Led::start("leader-lacks").await;
    let entering = chosen("client.mode.enter", json!({"mode": "resize"}));
    let told = led.run(entering).await.unwrap_err();
    let told = format!("{told:#}");
    assert!(
        told.contains("rextile doesn't have client.mode.enter"),
        "{told}"
    );
}

const ATTICS: &str = "session:00000000-0000-0000-0000-0000000000a0";
const ATTIC_TAB: &str = "window:00000000-0000-0000-0000-0000000000a1";
/// The attic's pane.
const AWAY: &str = "block:00000000-0000-0000-0000-0000000000a2";

/// A daemon whose Rex lists a second server, the attic, with the focus in its pane. Each server
/// notes the calls that aren't the daemon's own.
struct Apart {
    rig: Rig,
    home: Calls,
    attic: Calls,
}

impl Apart {
    /// While an action runs, its server asks for a call on the attic, which answers `split`.
    async fn start(name: &str, split: fn() -> Answer) -> Self {
        let attic = Calls::default();
        let noted = attic.clone();
        let endpoint = fake_rex(
            &scratch(&format!("{name}-attic")),
            move |method, payload| {
                if matches!(
                    method,
                    "client.action" | "session.new_split" | "client.reply"
                ) {
                    noted.lock().unwrap().push((method.into(), payload.clone()));
                }
                match method {
                    "session.attach_all" => {
                        Answer::Ok(json!({"sessions": [{"session_id": ATTICS}]}))
                    }
                    "session.view" => Answer::Ok(view(ATTICS, ATTIC_TAB, &[AWAY])),
                    "session.new_split" => split(),
                    _ => Answer::Ok(json!({})),
                }
            },
        );

        let home = Calls::default();
        let noted = home.clone();
        let rig = Rig::start(name, move |method, payload| {
            if matches!(
                method,
                "client.action" | "session.new_split" | "client.reply"
            ) {
                noted.lock().unwrap().push((method.into(), payload.clone()));
            }
            match method {
                "hosts.list" => Answer::Ok(json!({"hosts": [
                    {"id": "host:attic", "label": "attic", "endpoints": [endpoint]},
                ]})),
                "client.action" => {
                    let server = &payload["servers"][0]["id"];
                    let events = server.is_string().then(|| wants_split(server));
                    Answer::Then(json!({"client_actions": []}), events.into_iter().collect())
                }
                _ => one_session(method, payload),
            }
        })
        .await;
        rig.until(|listing| listing.contains(ATTICS)).await;
        send(&Request::Show(ATTIC_TAB.into())).await.unwrap();
        rig.wm.focus(Some(&block_class(AWAY)));
        Self { rig, home, attic }
    }

    async fn run(&self, action: &str) -> Result<()> {
        let (choose, waited) = oneshot::channel();
        choose.send(chosen(action, Value::Null)).unwrap();
        let ran = timeout(PATIENCE, wait(AWAY.into(), waited)).await.unwrap();
        assert!(self.rig.wm.has_binds());
        ran
    }
}

fn wants_split(server: &Value) -> Value {
    json!({"type": "client_call_requested", "payload": {
        "call_id": "7", "server": server, "method": "session.new_split",
        "args": {"anchor_id": AWAY},
    }})
}

/// The arguments of the calls of `method`, once there is one.
async fn heard(calls: &Calls, method: &str) -> Vec<Value> {
    let of = || {
        let calls = calls.lock().unwrap();
        let of = calls.iter().filter(|(name, _)| name == method);
        of.map(|(_, args)| args.clone()).collect::<Vec<_>>()
    };
    eventually(method, || !of().is_empty()).await;
    of()
}

#[tokio::test]
async fn an_action_reaches_the_server_of_another_host_s_pane() {
    let split = || Answer::Ok(json!({"block_id": "block:new"}));
    let apart = Apart::start("leader-apart", split).await;
    apart.run("hello").await.unwrap();

    let [ran] = &heard(&apart.home, "client.action").await[..] else {
        panic!("one action");
    };
    assert_eq!(ran["session_id"], ATTICS);
    assert_eq!(ran["block_id"], AWAY);
    assert_eq!(ran["server"], "attic");
    assert_eq!(ran["servers"][0]["name"], "attic");

    let splits = heard(&apart.attic, "session.new_split").await;
    assert_eq!(splits, [json!({"anchor_id": AWAY})]);
    let replies = heard(&apart.home, "client.reply").await;
    let expected = json!({"call_id": "7", "result": {"block_id": "block:new"}});
    assert_eq!(replies, [expected]);
}

#[tokio::test]
async fn an_action_hears_why_another_server_refused() {
    let apart = Apart::start("leader-apart-no", || Answer::Refuse("conflict")).await;
    apart.run("hello").await.unwrap();
    let replies = heard(&apart.home, "client.reply").await;
    assert_eq!(replies[0]["error"]["code"], "conflict");
}

/// Rex takes those on the block's own server only.
#[tokio::test]
async fn a_block_s_own_action_runs_on_its_server() {
    let apart = Apart::start("leader-apart-block", || Answer::Silence).await;
    apart.run("com.superlogical.terminal.reset").await.unwrap();
    let ran = heard(&apart.attic, "client.action").await;
    assert_eq!(ran[0]["block_id"], AWAY);
    assert_eq!(ran[0]["server"], Value::Null);
    assert!(apart.home.lock().unwrap().is_empty());
}

/// It could otherwise run anything on the user's other machines.
#[tokio::test]
async fn another_host_can_t_have_calls_made() {
    let replies = Calls::default();
    let noted = replies.clone();
    let attic = fake_rex(&scratch("relay-attic"), move |method, payload| {
        if method == "client.reply" {
            noted.lock().unwrap().push((method.into(), payload.clone()));
        }
        match method {
            "session.attach_all" => {
                Answer::Then(json!({"sessions": []}), vec![wants_split(&json!("local"))])
            }
            _ => Answer::Ok(json!({})),
        }
    });
    let _rig = Rig::start("relay-host", move |method, payload| match method {
        "hosts.list" => Answer::Ok(json!({"hosts": [
            {"id": "host:attic", "label": "attic", "endpoints": [attic]},
        ]})),
        "session.new_split" => panic!("called for another host"),
        _ => one_session(method, payload),
    })
    .await;
    let replies = heard(&replies, "client.reply").await;
    assert_eq!(replies[0]["error"]["code"], "refused");
}

#[tokio::test]
async fn a_function_does_nothing_in_another_host_s_pane() {
    let attic = fake_rex(&scratch("leader-attic"), |method, _| match method {
        "session.attach_all" => Answer::Ok(json!({"sessions": [{"session_id": ATTICS}]})),
        "session.view" => Answer::Ok(view(ATTICS, ATTIC_TAB, &[AWAY])),
        _ => Answer::Ok(json!({})),
    });
    let rig = Rig::start("leader-host", move |method, payload| match method {
        "hosts.list" => Answer::Ok(json!({"hosts": [
            {"id": "host:attic", "label": "attic", "endpoints": [attic]},
        ]})),
        "client.key" => panic!("a pane this server doesn't have"),
        _ => one_session(method, payload),
    })
    .await;
    rig.until(|listing| listing.contains(ATTICS)).await;
    send(&Request::Show(ATTIC_TAB.into())).await.unwrap();
    rig.wm.focus(Some(&block_class(AWAY)));

    let (choose, waited) = oneshot::channel();
    choose.send(chosen(FORWARD, Value::Null)).unwrap();
    let told = timeout(PATIENCE, wait(AWAY.into(), waited)).await.unwrap();
    let told = told.unwrap_err().to_string();
    assert!(told.contains("another host's panes"), "{told}");
    assert!(rig.wm.has_binds());
}

/// The worst that can go wrong is a user left without binds.
#[tokio::test]
async fn the_binds_come_back_when() {
    let led = Led::start("leader-back").await;
    let wm = &led.rig.wm;

    let waiting = led.wait().await;
    drop(waiting.choose);
    eventually("it is canceled", || wm.has_binds()).await;

    // As when its process dies.
    let waiting = led.wait().await;
    waiting.done.abort();
    eventually("the window is gone", || wm.has_binds()).await;

    let waiting = led.wait().await;
    wm.focus(Some(BROWSER));
    waiting.ends(wm, "another window has the focus").await;

    led.focus_pane();
    let waiting = led.wait().await;
    wm.focus(None);
    waiting.ends(wm, "no window has the focus").await;

    led.focus_pane();
    let waiting = led.wait().await;
    wm.turn_binds(Binds::On);
    waiting.ends(wm, "the window manager turned them on").await;

    assert_eq!(led.called(), []);
}

#[tokio::test]
async fn a_window_without_the_focus_can_t_take_the_binds() {
    let led = Led::start("leader-late").await;
    led.rig.wm.focus(Some(BROWSER));
    let (_choose, chosen) = oneshot::channel();
    let told = timeout(PATIENCE, wait(BLOCK.into(), chosen)).await.unwrap();
    let told = told.unwrap_err().to_string();
    assert!(told.contains("the focus is elsewhere"), "{told}");
    assert!(led.rig.wm.has_binds());
}

/// The last daemon and its windows may all have died.
#[tokio::test]
async fn a_daemon_turns_on_the_binds_left_off() {
    let mut led = Led::start("leader-left").await;
    led.rig.daemon.abort();
    let _ = (&mut led.rig.daemon).await;
    led.rig.wm.turn_binds(Binds::Off);
    led.rig.daemon = tokio::spawn(async { Ok(()) });
    led.rig.restart().await;
    eventually("the next one to turn them on", || led.rig.wm.has_binds()).await;
}
