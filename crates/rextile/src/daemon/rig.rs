//! A daemon running against a fake Rex and a fake window manager, for tests.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use serde_json::{Value, json};
use tokio::net::UnixListener;
use tokio::task::{JoinHandle, JoinSet};

use super::{
    Around, Launcher, TICK,
    last::Last,
    notify::{Desk, Notifier},
    run_in,
};
use crate::model::Programs;
use crate::testing::{
    Answer, FakeWm, PATIENCE, fake_rex, is_simulated, moment, now, scratch, view,
};
use rextile_ipc::{Request, send};

pub const SESSION: &str = "session:00000000-0000-0000-0000-00000000aaaa";
pub const TAB: &str = "window:00000000-0000-0000-0000-00000000bbbb";
pub const BLOCK: &str = "block:00000000-0000-0000-0000-00000000cccc";

/// How long a window has to open.
pub const SPAWN_TIMEOUT: Duration = Duration::from_secs(10);

/// The picker the daemon was started with.
pub const PICKER: &str = "wofi --dmenu";

/// Tokio's clock, stopped until this is dropped: time passes only by [`Self::pass`]. Stop it
/// before what is to go by it starts.
///
/// Paused, tokio's clock would jump to the next timer whenever all tasks wait, also for a
/// socket. It doesn't while blocking work runs, such as waiting for this to be dropped.
///
/// In a simulation, the clock is to jump. All ends of its sockets are on one thread, so what was
/// sent is there before all tasks wait.
pub enum Clock {
    Held {
        _until_dropped: std::sync::mpsc::Sender<()>,
    },
    Simulated,
}

impl Clock {
    pub fn stop() -> Self {
        if is_simulated() {
            return Self::Simulated;
        }
        let (held, dropped) = std::sync::mpsc::channel::<()>();
        tokio::task::spawn_blocking(move || dropped.recv());
        tokio::time::pause();
        Self::Held {
            _until_dropped: held,
        }
    }

    /// Let time pass, a tick at a time, with a moment for what is due in each.
    pub async fn pass(&self, time: Duration) {
        let end = tokio::time::Instant::now() + time;
        while tokio::time::Instant::now() < end {
            match self {
                Self::Held { .. } => tokio::time::advance(TICK).await,
                Self::Simulated => tokio::time::sleep(TICK).await,
            }
            moment().await;
        }
    }

    /// Let time pass until `task` is over.
    pub async fn finish<T>(&self, task: JoinHandle<T>) -> T {
        let deadline = now() + PATIENCE;
        while !task.is_finished() {
            assert!(now() < deadline, "it never ends");
            self.pass(TICK).await;
        }
        task.await.unwrap()
    }
}

pub struct Rig {
    pub daemon: JoinHandle<anyhow::Result<()>>,
    pub wm: FakeWm,
    /// Stopped, if the test says when time passes.
    pub clock: Option<Clock>,
    /// How many windows the user closed.
    pub quits: usize,
    /// Commands whose answer the test hasn't waited for.
    pub running: JoinSet<anyhow::Result<Value>>,
    /// In place of the notification server.
    pub desk: Desk,
    endpoint: String,
    launcher: Launcher,
    dir: PathBuf,
}

impl Rig {
    /// A daemon following a Rex that answers with `handler`. The daemon's socket and files go
    /// in a directory of the test's own.
    pub async fn start(
        name: &str,
        handler: impl Fn(&str, &Value) -> Answer + Send + Sync + 'static,
    ) -> Self {
        Self::with(name, Programs::new(), handler).await
    }

    /// The same, for a user with `programs`.
    pub async fn with(
        name: &str,
        programs: Programs,
        handler: impl Fn(&str, &Value) -> Answer + Send + Sync + 'static,
    ) -> Self {
        let dir = scratch(name);
        // SAFETY: nextest runs each test in its own process, and nothing reads the environment
        // concurrently yet.
        unsafe { std::env::set_var("XDG_RUNTIME_DIR", &dir) };

        let endpoint = fake_rex(&dir, handler);
        let wm = FakeWm::default();
        let launcher = Launcher {
            term: "rextile-term".into(),
            rex: "rex".into(),
            exe: "rextile".into(),
            spawn_timeout: SPAWN_TIMEOUT,
            programs: Arc::new(programs),
        };
        let (daemon, desk) = run(&wm, &endpoint, &launcher, &dir);
        Self {
            daemon,
            wm,
            clock: None,
            quits: 0,
            running: JoinSet::new(),
            desk,
            endpoint,
            launcher,
            dir,
        }
    }

    /// Stop the daemon and start another, over the same Rex and windows.
    pub async fn restart(&mut self) {
        self.daemon.abort();
        let _ = (&mut self.daemon).await;
        std::fs::remove_file(rextile_ipc::socket().unwrap()).unwrap();
        (self.daemon, self.desk) = run(&self.wm, &self.endpoint, &self.launcher, &self.dir);
    }

    /// Restart the daemon with `term` as its terminal.
    pub async fn update(&mut self, term: &str) {
        self.launcher.term = term.into();
        self.restart().await;
    }

    /// Wait until the daemon is at rest, as it tells itself.
    pub async fn settle(&self) {
        let settled = tokio::time::timeout(PATIENCE, send(&Request::Settle)).await;
        let Ok(settled) = settled else {
            let why = send(&Request::Unsettled).await;
            panic!("the daemon is not at rest: {why:?}");
        };
        settled.expect("the daemon to tell");
    }

    /// Wait until `ls --json` gives what `check` accepts, or fail if the daemon stops first.
    pub async fn until(&self, check: impl Fn(&str) -> bool) {
        /// A slow Rex may be asked much, and that time costs nothing.
        const SIMULATED: Duration = Duration::from_secs(60);
        let patience = match is_simulated() {
            true => SIMULATED,
            false => PATIENCE,
        };
        let deadline = now() + patience;
        loop {
            assert!(!self.daemon.is_finished(), "the daemon stopped");
            if let Ok(listing) = send(&Request::Ls).await
                && check(&listing.to_string())
            {
                return;
            }
            assert!(now() < deadline, "timed out");
            moment().await;
        }
    }
}

fn run(
    wm: &FakeWm,
    endpoint: &str,
    launcher: &Launcher,
    dir: &Path,
) -> (JoinHandle<anyhow::Result<()>>, Desk) {
    let (notifier, desk) = Notifier::new();
    let listener = UnixListener::bind(rextile_ipc::socket().unwrap()).unwrap();
    let around = Around {
        wm: Arc::new(wm.clone()),
        last: Last::read(dir.join("last-tab")),
        notifier,
        listener,
    };
    let daemon = tokio::spawn(run_in(
        around,
        endpoint.into(),
        launcher.clone(),
        None,
        PICKER.into(),
    ));
    (daemon, desk)
}

/// The answers of a Rex holding one session with one tab of one block.
pub fn one_session(method: &str, _payload: &Value) -> Answer {
    match method {
        "server.status" => Answer::Ok(json!({})),
        "session.attach_all" => Answer::Ok(json!({"sessions": [{"session_id": SESSION}]})),
        "session.view" => Answer::Ok(view(SESSION, TAB, &[BLOCK])),
        "hosts.list" => Answer::Ok(json!({"hosts": []})),
        _ => Answer::Ok(json!({})),
    }
}
