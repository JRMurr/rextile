use std::sync::Mutex;

use hegel::generators as gs;
use rextile_pane::ipc::{Rename, Request, send};
use serde_json::{Value, json};
use tokio::time::timeout;

use super::super::rig::{BLOCK, Rig, SESSION, TAB, one_session};
use super::*;
use crate::model::TERMINAL_CREATOR;
use crate::testing::{Answer, PATIENCE, eventually, fake_rex, scratch, view};
use crate::wm::Event;

const OTHER: &str = "block:00000000-0000-0000-0000-00000000dddd";
/// Long enough for a second notification to come after the first.
const A_WHILE: Duration = Duration::from_millis(200);

fn text(title: &str, body: &str) -> Text {
    Text {
        title: title.into(),
        body: body.into(),
    }
}

fn event(session: &str, block: &str, text: &Text) -> Value {
    json!({"type": "session_event", "payload": {
        "session_id": session, "event": {"type": "block_event", "payload": {
            "block_id": block, "creator_name": TERMINAL_CREATOR, "name": EVENT,
            "payload": {"title": text.title, "body": text.body},
        }},
    }})
}

fn show(block: &str, text: Text, stay: Stay) -> Order {
    Order::Show(Notification {
        block: block.into(),
        text,
        stay,
    })
}

impl Rig {
    async fn order(&mut self) -> Order {
        let order = timeout(PATIENCE, self.desk.orders.recv()).await;
        order.expect("an order in time").unwrap()
    }

    /// The next order that isn't about focus.
    async fn shown(&mut self) -> Order {
        loop {
            match self.order().await {
                Order::Clear(_) => {}
                show => return show,
            }
        }
    }
}

/// A daemon whose Rex tells of one of `sent`, in turn, at each [`next`].
async fn sending(name: &str, sent: Vec<(&'static str, Text)>) -> Rig {
    let sent = Mutex::new(sent.into_iter());
    let rig = Rig::start(name, move |method, payload| match method {
        "session.view" => {
            let mut view = view(SESSION, TAB, &[BLOCK, OTHER]);
            view["windows"][0]["focused_block_id"] = json!(BLOCK);
            Answer::Ok(view)
        }
        // It took that in, and is to tell so.
        "session.focus_block" => Answer::Ok(json!({"revision": 2})),
        "session.set_label" => {
            let (block, text) = sent.lock().unwrap().next().expect("one to send");
            Answer::Then(json!({}), vec![event(SESSION, block, &text)])
        }
        _ => one_session(method, payload),
    })
    .await;
    rig.until(|listing| listing.contains(SESSION)).await;
    rig
}

async fn next() {
    let rename = Rename {
        target: SESSION.into(),
        label: "next".into(),
    };
    send(&Request::Rename(rename)).await.unwrap();
}

#[tokio::test]
async fn a_program_in_a_tab_never_opened_notifies() {
    let sent = vec![
        (BLOCK, text("Build", "done")),
        (OTHER, text("", "a\u{85}b")),
    ];
    let mut rig = sending("notify-hidden", sent).await;

    next().await;
    let build = show(BLOCK, text("Build", "done"), Stay::Usual);
    assert_eq!(rig.order().await, build);

    next().await;
    let named = show(OTHER, text("work · tab", "ab"), Stay::Usual);
    assert_eq!(
        rig.order().await,
        named,
        "a title of its tab's, as it has none"
    );
}

#[tokio::test]
async fn a_focused_pane_s_goes_soon_and_focusing_takes_back() {
    let build = text("Build", "done");
    let sent = vec![(BLOCK, build.clone()), (OTHER, build.clone())];
    let mut rig = sending("notify-focused", sent).await;
    send(&Request::Show(TAB.into())).await.unwrap();
    eventually("the panes", || {
        rig.wm.classes(&workspace(SESSION, TAB)).len() == 2
    })
    .await;

    rig.wm.focus(Some(&block_class(BLOCK)));
    next().await;
    assert_eq!(rig.shown().await, show(BLOCK, build.clone(), Stay::Glance));
    next().await;
    assert_eq!(rig.shown().await, show(OTHER, build, Stay::Usual));

    rig.wm.focus(Some(&block_class(OTHER)));
    assert_eq!(rig.order().await, Order::Clear(OTHER.into()));
}

/// Sway tells of the focus passing over the other panes of a tab when it nests them anew.
#[tokio::test]
async fn focus_that_passes_over_a_pane_takes_nothing_back() {
    let mut rig = sending("notify-passed", vec![]).await;
    send(&Request::Show(TAB.into())).await.unwrap();
    eventually("the panes", || {
        rig.wm.classes(&workspace(SESSION, TAB)).len() == 2
    })
    .await;
    rig.wm.focus(Some(&block_class(BLOCK)));
    tokio::time::sleep(A_WHILE).await;
    while rig.desk.orders.try_recv().is_ok() {}

    for block in [OTHER, BLOCK] {
        let class = block_class(block);
        rig.wm.tell(Event::WindowFocused { class });
    }
    assert_eq!(rig.order().await, Order::Clear(BLOCK.into()));
}

/// Rex has another pane focused there.
#[tokio::test]
async fn a_click_opens_the_tab_on_the_pane() {
    let rig = sending("notify-click-new", vec![]).await;
    rig.desk.clicks.send(OTHER.into()).unwrap();
    eventually("the panes", || {
        rig.wm.classes(&workspace(SESSION, TAB)).len() == 2
    })
    .await;
    tokio::time::sleep(A_WHILE).await;
    assert_eq!(rig.wm.focused_class(), Some(block_class(OTHER)));
}

#[tokio::test]
async fn a_click_shows_the_tab_and_focuses_the_pane() {
    let rig = sending("notify-click", vec![]).await;
    send(&Request::Show(TAB.into())).await.unwrap();
    eventually("the panes", || {
        rig.wm.classes(&workspace(SESSION, TAB)).len() == 2
    })
    .await;
    rig.wm.focus(Some(&block_class(OTHER)));
    send(&Request::Hide(TAB.into())).await.unwrap();

    rig.desk.clicks.send(BLOCK.into()).unwrap();
    let tab = workspace(SESSION, TAB);
    eventually("the tab", || rig.wm.shown() == Some(tab.clone())).await;
    let class = Some(block_class(BLOCK));
    eventually("the pane", || rig.wm.focused_class() == class).await;
}

/// A list of hosts that names the configured server has the daemon connect to it twice.
#[tokio::test]
async fn a_server_listed_twice_notifies_once() {
    let itself = scratch("notify-twin").join("rex.sock");
    let itself = format!("unix://{}", itself.display());
    let rig = Rig::start("notify-twin", move |method, payload| match method {
        "server.status" => Answer::Ok(json!({"host_id": "eb5e47f5"})),
        "hosts.list" => Answer::Ok(json!({"hosts": [
            {"id": "host:desk", "label": "desk", "endpoints": [itself]},
        ]})),
        "session.attach_all" => Answer::Then(
            json!({"sessions": [{"session_id": SESSION}]}),
            vec![event(SESSION, BLOCK, &text("Build", "done"))],
        ),
        _ => one_session(method, payload),
    });
    notifies_once(rig.await, "desk").await;
}

/// The host that runs a block for another server has a session for it, without tabs.
#[tokio::test]
async fn a_block_run_on_a_host_notifies_once() {
    const CARRIER: &str = "session:00000000-0000-0000-0000-0000000000a0";
    let build = || text("Build", "done");
    let attic = fake_rex(&scratch("notify-attic"), move |method, _| match method {
        "session.attach_all" => Answer::Then(
            json!({"sessions": [{"session_id": CARRIER}]}),
            vec![event(CARRIER, "block:carried", &build())],
        ),
        "session.view" => Answer::Ok(json!({
            "revision": 0, "session_id": CARRIER, "label": "work (remote)",
        })),
        _ => Answer::Ok(json!({})),
    });
    let rig = Rig::start("notify-relayed", move |method, payload| match method {
        "hosts.list" => Answer::Ok(json!({"hosts": [
            {"id": "host:attic", "label": "attic", "endpoints": [attic]},
        ]})),
        "session.attach_all" => Answer::Then(
            json!({"sessions": [{"session_id": SESSION}]}),
            vec![event(SESSION, BLOCK, &build())],
        ),
        _ => one_session(method, payload),
    });
    notifies_once(rig.await, "attic").await;
}

async fn notifies_once(mut rig: Rig, host: &str) {
    rig.until(|listing| {
        let listing: Value = serde_json::from_str(listing).unwrap();
        listing["hosts"][0] == json!({"label": host, "connected": true})
    })
    .await;
    let build = show(BLOCK, text("Build", "done"), Stay::Usual);
    assert_eq!(rig.order().await, build);
    // The second would have come right after the host did.
    tokio::time::sleep(A_WHILE).await;
    assert!(rig.desk.orders.try_recv().is_err());
}

/// However a program floods, some of it shows, spaced out, and other panes' does too.
#[hegel::test]
fn a_flood_is_thinned_by_pane(tc: hegel::TestCase) {
    let start = Instant::now();
    let mut now = start;
    let mut limits = Limits::default();
    let mut last: BTreeMap<&str, (Instant, Text)> = BTreeMap::new();

    for _ in 0..tc.draw(gs::integers::<usize>().max_value(30)) {
        now += Duration::from_millis(tc.draw(gs::integers::<u64>().max_value(6000)));
        let block = tc.draw(gs::sampled_from(vec![BLOCK, OTHER]));
        let text = text("", tc.draw(gs::sampled_from(vec!["done", "failed"])));

        let due = match last.get(block) {
            None => true,
            Some((at, shown)) if *shown == text => now - *at >= SAME_GAP,
            Some((at, _)) => now - *at >= GAP,
        };
        assert_eq!(limits.allow(block, &text, now), due);
        if due {
            last.insert(block, (now, text));
        }
    }
}

#[hegel::test]
fn escaped_text_holds_no_markup_and_reads_the_same(tc: hegel::TestCase) {
    let text = tc.draw(gs::from_regex("[<>&a-z;\"é]{0,20}").fullmatch(true));
    let escaped = escape(&text);
    assert!(!escaped.contains(['<', '>']), "{escaped}");

    let read = escaped
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&amp;", "&");
    assert_eq!(read, text);
}
