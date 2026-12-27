//! Stand-ins for a Rex server and for a window manager, so tests can drive the daemon and panes.

mod alike;
mod wm;

use std::time::{Duration, Instant};

use anyhow::Result;
use futures_util::FutureExt;
use serde_json::{Value, json};
use tokio::io::{AsyncWriteExt, DuplexStream};

use crate::model::{Direction, Split, TERMINAL_CREATOR, Tree};
use crate::wm::{Event, Events};
pub use alike::{ByHand, does_as_the_fake};
pub use rex_fake::{Answer, PATIENCE, fake_rex, scratch};
pub use wm::{FakeWm, Like, Speed};

/// A `session.view` result: one tab holding `blocks`, side by side.
pub fn view(session: &str, window: &str, blocks: &[&str]) -> Value {
    let block_info: Vec<Value> = blocks
        .iter()
        .map(|b| json!({"block_id": b, "label": "shell", "creator_name": TERMINAL_CREATOR}))
        .collect();
    let mut layout = json!({"block_id": blocks.last().expect("a block")});
    for block in blocks.iter().rev().skip(1) {
        layout = json!({"split": {
            "direction": "horizontal",
            "ratio": 0.5,
            "before": {"block_id": block},
            "after": layout,
        }});
    }
    json!({
        "session_id": session,
        "label": "work",
        "revision": 1,
        "active_window_id": window,
        "windows": [{
            "window_id": window,
            "label": "tab",
            "layers": [{"kind": "tiled", "layout": layout, "blocks": block_info}],
        }],
    })
}

/// Cut `raw` in parts, anywhere.
pub fn draw_parts(tc: &hegel::TestCase, mut raw: &[u8]) -> Vec<Vec<u8>> {
    use hegel::generators::integers;

    let mut parts = Vec::new();
    while !raw.is_empty() {
        let size = integers::<usize>().min_value(1).max_value(raw.len());
        let (part, rest) = raw.split_at(tc.draw(size));
        parts.push(part.to_vec());
        raw = rest;
    }
    parts
}

/// The events `open` reads from a socket that gets `parts` one by one. Whoever waits for the next
/// event gives up after each part, and asks again.
pub fn read_parts<E: Events>(
    parts: Vec<Vec<u8>>,
    open: impl FnOnce(DuplexStream) -> E,
) -> Result<Vec<Event>> {
    let size = parts.iter().map(Vec::len).sum::<usize>().max(1);
    let runtime = tokio::runtime::Builder::new_current_thread().build()?;
    runtime.block_on(async {
        let (mut to, from) = tokio::io::duplex(size);
        let mut events = open(from);
        let mut read = Vec::new();
        for part in parts {
            to.write_all(&part).await?;
            while let Some(event) = events.next().now_or_never() {
                read.extend(event?);
            }
        }

        drop(to);
        while let Some(event) = events.next().await? {
            read.push(event);
        }
        Ok(read)
    })
}

/// Let others run a moment, by the real clock whatever tokio's does.
pub async fn moment() {
    const MOMENT: Duration = Duration::from_millis(2);
    let slept = tokio::task::spawn_blocking(|| std::thread::sleep(MOMENT));
    slept.await.expect("sleeping doesn't panic");
}

/// Wait until `check` holds, or fail after [`PATIENCE`], by the real clock.
pub async fn eventually(what: &str, mut check: impl FnMut() -> bool) {
    let deadline = Instant::now() + PATIENCE;
    while !check() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        moment().await;
    }
}

/// A split tree of `blocks`, in that order.
pub fn draw_tree(tc: &hegel::TestCase, blocks: &[String]) -> Tree {
    use hegel::generators::{integers, sampled_from};

    if let [block] = blocks {
        return Tree::Leaf(block.clone());
    }
    let cut = tc.draw(integers::<usize>().min_value(1).max_value(blocks.len() - 1));
    let (before, after) = blocks.split_at(cut);
    Tree::Split(Box::new(Split {
        direction: tc.draw(sampled_from(vec![
            Direction::Horizontal,
            Direction::Vertical,
        ])),
        ratio: f64::from(tc.draw(integers::<u8>().min_value(10).max_value(90))) / 100.0,
        before: draw_tree(tc, before),
        after: draw_tree(tc, after),
    }))
}
