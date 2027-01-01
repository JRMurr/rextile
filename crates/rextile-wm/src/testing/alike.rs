//! Holds a real window manager to what [`FakeWm`] does, which the daemon's tests rely on.

use std::collections::BTreeSet;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use anyhow::Result;
use async_trait::async_trait;

use super::{FakeWm, Like, PATIENCE, moment};
use crate::model::{block_class, class_block};
use crate::wm::{Manner, Wm};

/// What a user does by themselves in a window manager.
#[async_trait]
pub trait ByHand: Wm {
    const LIKE: Like;

    /// Look at a workspace that is no tab.
    async fn leave(&self) -> Result<()>;

    /// Take the window of `class` to that workspace, and focus it there.
    async fn take_out(&self, class: &str) -> Result<()>;
}

const TABS: [&str; 2] = ["rex-0000000e-0000000a", "rex-0000000e-0000000b"];

/// A class no window had yet: sway goes by the first tab a class was opened in, also once its
/// window is gone.
fn new_class() -> String {
    static OPENED: AtomicUsize = AtomicUsize::new(0);
    let n = OPENED.fetch_add(1, Ordering::Relaxed);
    // Nor in another test, which has a process of its own.
    block_class(&format!("block:twin{}-{n}", std::process::id()))
}

/// Windows, tabs and the focus end up in `real` as in the fake.
pub fn does_as_the_fake<W: ByHand>(tc: &hegel::TestCase, real: &W) {
    use hegel::generators::{integers, sampled_from};

    const STEPS: usize = 12;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        let fake = begin(real).await;
        let mut steps = Vec::new();

        for _ in 0..tc.draw(integers::<usize>().min_value(4).max_value(STEPS)) {
            let what = [
                "spawn",
                "spawn",
                "show",
                "show",
                "hide",
                "move",
                "close",
                "focus",
                "take out",
                "release",
                "focus there",
            ];
            let what = tc.draw(sampled_from(what.to_vec()));
            let tab = tc.draw(sampled_from(TABS.to_vec()));
            let open = fake.open();
            if open.is_empty()
                && matches!(
                    what,
                    "move" | "close" | "focus" | "focus there" | "take out" | "release"
                )
            {
                continue;
            }
            // Sway then focuses a pane in it. The fake doesn't, for the daemon not to count on it.
            let again = fake.shown().as_deref() == Some(tab) && fake.focused_class().is_none();
            if what == "show" && again {
                continue;
            }
            let class = match what {
                "spawn" => new_class(),
                "show" | "hide" => String::new(),
                _ => tc.draw(sampled_from(open)),
            };
            let told = format!("{what} {class} {tab}");
            tc.note(&told);
            steps.push(told);
            step(real, &fake, (what, &class, tab), &steps).await;
        }
    });
}

/// A window moved into a tab on screen without one gets the focus only once it is given.
pub const INTO_AN_EMPTY_TAB: &[(&str, usize, usize)] = &[
    ("show", 0, 0),
    ("spawn", 0, 1),
    ("move", 0, 0),
    ("focus there", 0, 0),
    // As it was, for the next test.
    ("close", 0, 0),
    ("hide", 0, 0),
];

/// These steps too: what to do, with which window by number, and in which of [`TABS`].
pub async fn follows_the_fake<W: ByHand>(real: &W, steps: &[(&str, usize, usize)]) {
    let fake = begin(real).await;
    let classes: Vec<String> = steps.iter().map(|_| new_class()).collect();
    let told: Vec<String> = steps.iter().map(|step| format!("{step:?}")).collect();
    for (n, (what, window, tab)) in steps.iter().enumerate() {
        let now = (*what, classes[*window].as_str(), TABS[*tab]);
        step(real, &fake, now, &told[..=n]).await;
    }
}

/// No windows, and no tab on screen.
async fn begin<W: ByHand>(real: &W) -> FakeWm {
    let fake = FakeWm::default();
    fake.set_like(W::LIKE);
    // Of an earlier case or test, maybe on another output.
    for tab in real.shown_tabs().await.unwrap() {
        real.hide(&tab).await.unwrap();
    }
    real.leave().await.unwrap();
    for window in real.windows().await.unwrap() {
        real.close(&window.address).await.unwrap();
    }
    settle(real, &fake, &[]).await;
    fake
}

/// Do this in both, the last of `steps`.
async fn step<W: ByHand>(
    real: &W,
    fake: &FakeWm,
    (what, class, tab): (&str, &str, &str),
    steps: &[String],
) {
    // The user takes it to a workspace of their own, and looks at it there.
    if what == "take out" {
        real.take_out(class).await.unwrap();

        fake.take_out(&class_block(class).unwrap());
        fake.focus(Some(class));
        if let Some(shown) = fake.shown() {
            fake.hide(&shown).await.unwrap();
        }
        return settle(real, fake, steps).await;
    }
    for wm in [real as &dyn Wm, fake] {
        let windows = wm.windows().await.unwrap();
        let window = windows.into_iter().find(|w| w.class == class);
        let address = window
            .as_ref()
            .map(|w| w.address.as_str())
            .unwrap_or_default();
        match what {
            "spawn" => {
                let foot = format!("foot --app-id {class} sleep 600");
                wm.spawn(&foot, class, tab, Manner::Tiled).await.unwrap();
            }
            "show" => wm.show(tab).await.unwrap(),
            "hide" => wm.hide(tab).await.unwrap(),
            "move" => wm.move_to(address, tab).await.unwrap(),
            "close" => wm.close(address).await.unwrap(),
            "release" => wm.release(address).await.unwrap(),
            "focus there" => {
                let home = window.as_ref().and_then(|w| w.hidden.as_deref());
                if let Some(home) = home {
                    wm.focus_on_screen(home, address).await.unwrap();
                }
            }
            // The daemon focuses one in no tab only where the user is.
            _ => {
                let home = window.as_ref().and_then(|w| w.hidden.clone());
                if home.is_some() || fake.shown().is_none() {
                    wm.give_focus(address).await.unwrap();
                }
            }
        }
    }
    settle(real, fake, steps).await;
}

/// What of the windows the fake has to get right.
#[derive(Debug, PartialEq)]
struct Seen {
    /// The class and tab of each.
    windows: BTreeSet<(String, Option<String>)>,
    shown: BTreeSet<String>,
    focused: Option<(String, Option<String>)>,
}

impl Seen {
    async fn of(wm: &dyn Wm) -> Self {
        let windows = wm.windows().await.unwrap().into_iter();
        let focused = wm.focused().await.unwrap();
        Self {
            windows: windows.map(|w| (w.class, w.hidden)).collect(),
            shown: wm.shown_tabs().await.unwrap(),
            focused: focused.map(|w| (w.class, w.hidden)),
        }
    }

    /// Whether they are the same but for which window of the same tab has the focus.
    fn but_for_the_mouse(&self, other: &Self) -> bool {
        let tab = |seen: &Self| seen.focused.as_ref().map(|(_, tab)| tab.clone());
        self.windows == other.windows && self.shown == other.shown && tab(self) == tab(other)
    }
}

/// Wait until `real` is as the fake is. Once it wasn't, not for long: hegel then looks for a
/// smaller case, which takes many.
async fn settle(real: &dyn Wm, fake: &FakeWm, steps: &[String]) {
    const BRIEFLY: Duration = Duration::from_millis(300);
    static DIFFERED: AtomicBool = AtomicBool::new(false);
    let patience = match DIFFERED.load(Ordering::Relaxed) {
        true => BRIEFLY,
        false => PATIENCE,
    };
    let deadline = Instant::now() + patience;
    let wanted = Seen::of(fake).await;
    loop {
        let is = Seen::of(real).await;
        if is == wanted {
            return;
        }
        if fake.guessed() && is.but_for_the_mouse(&wanted) {
            let (class, _) = is.focused.expect("the fake's has the focus");
            return fake.pick(&class);
        }
        if Instant::now() > deadline {
            let differed = format!("it: {is:?}, the fake: {wanted:?}");
            // What hegel ends on may differ for being slow only.
            if !DIFFERED.swap(true, Ordering::Relaxed) {
                eprintln!("first differed after {steps:#?}: {differed}");
            }
            panic!("{differed}");
        }
        moment().await;
    }
}
