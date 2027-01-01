//! Stand-ins for a Rex server and for a window manager, so tests can drive the daemon and panes.

mod alike;
mod wm;

use std::cell::{Cell, RefCell};
use std::time::{Duration, Instant};

use anyhow::Result;
use futures_util::FutureExt;
use serde_json::{Value, json};
use tokio::io::{AsyncWriteExt, DuplexStream};
use tokio::runtime::RngSeed;

use crate::model::{Direction, Split, TERMINAL_CREATOR, Tree};
use crate::wm::{Event, Events};
pub use alike::{ByHand, INTO_AN_EMPTY_TAB, does_as_the_fake, follows_the_fake};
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

thread_local! {
    static LOG: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
    /// When this thread's simulation began, if it had one.
    static START: Cell<Option<tokio::time::Instant>> = const { Cell::new(None) };
}

/// Run `test` on a clock that jumps ahead once all wait. The same `seed` has it go the same way
/// each time, if nothing in it uses another thread or reads the real clock.
pub fn simulate<T>(seed: u64, test: impl Future<Output = T>) -> T {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        // Which branch a `select!` looks at first.
        .rng_seed(RngSeed::from_bytes(&seed.to_le_bytes()))
        .start_paused(true)
        .build()
        .expect("a runtime");
    runtime.block_on(async {
        START.set(Some(tokio::time::Instant::now()));
        test.await
    })
}

/// Whether this thread runs a simulation, or did.
pub fn is_simulated() -> bool {
    START.get().is_some()
}

/// Note what happens in a simulation, for [`logged`].
pub fn log(what: impl FnOnce() -> String) {
    let Some(start) = START.get() else { return };
    let time = start.elapsed();
    LOG.with_borrow_mut(|log| log.push(format!("{time:?} {}", what())));
}

/// What this thread's simulations noted since the last look, each after the time it was.
pub fn logged() -> Vec<String> {
    LOG.take()
}

/// Tells what was noted since it was made, if the test fails.
pub struct Trace<F: Fn(&str)> {
    from: usize,
    tell: F,
}

impl<F: Fn(&str)> Trace<F> {
    pub fn new(tell: F) -> Self {
        let from = LOG.with_borrow(Vec::len);
        Self { from, tell }
    }
}

impl<F: Fn(&str)> Drop for Trace<F> {
    fn drop(&mut self) {
        /// More than that is hard to read, and the last steps say most.
        const MOST: usize = 300;
        /// What the IDs in tests have in common.
        const ALIKE: &str = "00000000-0000-0000-0000-";

        if !std::thread::panicking() {
            return;
        }
        let log = logged();
        let lines = log.get(self.from..).unwrap_or_default();
        let last = &lines[lines.len().saturating_sub(MOST)..];
        (self.tell)(&last.join("\n").replace(ALIKE, ""));
    }
}

/// The time to give up by: the real one, or a simulation's.
pub fn now() -> Instant {
    match is_simulated() {
        true => tokio::time::Instant::now().into_std(),
        false => Instant::now(),
    }
}

/// Let others run a moment, by the real clock whatever tokio's does. In a simulation, let them
/// run until all wait.
pub async fn moment() {
    const MOMENT: Duration = Duration::from_millis(2);
    if is_simulated() {
        return tokio::time::sleep(MOMENT).await;
    }
    let slept = tokio::task::spawn_blocking(|| std::thread::sleep(MOMENT));
    slept.await.expect("sleeping doesn't panic");
}

/// Wait until `check` holds, or fail after [`PATIENCE`].
pub async fn eventually(what: &str, mut check: impl FnMut() -> bool) {
    let deadline = now() + PATIENCE;
    while !check() {
        assert!(now() < deadline, "timed out waiting for {what}");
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
