//! `rextile pane` as its window runs it: on a terminal, against a fake Rex or a real one.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use rustix::process::{Pid, Signal, kill_process};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{UnixListener, UnixStream};
use tokio::process::{Child, Command};
use tokio::sync::{Notify, broadcast, watch};
use tokio::time::{sleep, timeout};

use rex_fake::{Answer, PATIENCE, Play, fake_rex_streaming, scratch};

const SESSION: &str = "session:a";
const BLOCK: &str = "block:1";
/// Where a test moves the block's tab.
const DESTINATION: &str = "session:b";
/// How soon a pane told to stop must be gone.
const PROMPTLY: Duration = Duration::from_secs(2);

const SHELL: &[u8] = include_bytes!("../../../fixtures/stream/shell.bin");
const UNREADABLE: &str = "can't read Rex's snapshot";

/// 16 zero bytes, as `data.connect` gives a ticket.
const TICKET: &str = "AAAAAAAAAAAAAAAAAAAAAA";

fn answer(method: &str, _payload: &Value) -> Answer {
    match method {
        "data.connect" => Answer::Ok(json!({"ticket": TICKET})),
        _ => Answer::Ok(json!({})),
    }
}

/// The width and height of a test terminal's cells, in pixels.
const CELL: (u16, u16) = (10, 21);

/// A pane on a new terminal, whose other end is given too.
fn pane(dir: &Path, endpoint: &str) -> (Child, std::fs::File) {
    sized_pane(dir, endpoint, (80, 24))
}

/// The same, on a terminal of this many columns and rows. It can't reach the session these
/// tests run in: not its window manager, nor its daemon.
fn sized_pane(dir: &Path, endpoint: &str, size: (u16, u16)) -> (Child, std::fs::File) {
    pane_of(dir, endpoint, (SESSION, BLOCK), size)
}

/// The same, showing this block of this session.
fn pane_of(
    dir: &Path,
    endpoint: &str,
    (session, block): (&str, &str),
    (columns, rows): (u16, u16),
) -> (Child, std::fs::File) {
    use rustix::pty::{OpenptFlags, grantpt, openpt, ptsname, unlockpt};
    use rustix::termios::{Winsize, tcsetwinsize};

    let screen = openpt(OpenptFlags::RDWR | OpenptFlags::NOCTTY).unwrap();
    grantpt(&screen).unwrap();
    unlockpt(&screen).unwrap();
    let size = Winsize {
        ws_row: rows,
        ws_col: columns,
        ws_xpixel: columns * CELL.0,
        ws_ypixel: rows * CELL.1,
    };
    tcsetwinsize(&screen, size).unwrap();
    let name = ptsname(&screen, Vec::new()).unwrap();
    let terminal = std::fs::File::options()
        .read(true)
        .write(true)
        .open(name.to_str().unwrap())
        .unwrap();

    let child = Command::new(env!("CARGO_BIN_EXE_rextile"))
        .args(["pane", "--endpoint", endpoint, session, block])
        .env("XDG_RUNTIME_DIR", dir)
        .env_remove("HYPRLAND_INSTANCE_SIGNATURE")
        .env_remove("SWAYSOCK")
        .stdin(Stdio::from(terminal.try_clone().unwrap()))
        .stdout(Stdio::from(terminal.try_clone().unwrap()))
        .stderr(Stdio::from(terminal))
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    (child, screen.into())
}

/// A pane waiting for a snapshot that never comes stops when its window goes away.
async fn stops_on(name: &str, signal: Signal) {
    let dir = scratch(name);
    let waiting = Arc::new(AtomicBool::new(false));
    let opened = waiting.clone();
    let endpoint = fake_rex_streaming(&dir, answer, move |_| {
        opened.store(true, Ordering::SeqCst);
        Play::Hold(Vec::new())
    });
    let (mut child, _screen) = pane(&dir, &endpoint);
    timeout(PATIENCE, async {
        while !waiting.load(Ordering::SeqCst) {
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the pane to open its stream");

    let pid = Pid::from_raw(child.id().unwrap() as i32).unwrap();
    kill_process(pid, signal).unwrap();
    let ended = timeout(PROMPTLY, child.wait()).await;
    ended.expect("the pane to stop").unwrap();
}

#[tokio::test]
async fn a_pane_without_its_snapshot_stops_on_hangup() {
    stops_on("hangup", Signal::HUP).await;
}

#[tokio::test]
async fn a_pane_without_its_snapshot_stops_on_terminate() {
    stops_on("terminate", Signal::TERM).await;
}

/// A live pane whose window was killed, which took its terminal, stops when told to.
#[tokio::test]
async fn a_pane_without_its_terminal_stops_on_terminate() {
    const SHOWN: &str = "the program's output";

    let dir = scratch("no-terminal");
    let endpoint = fake_rex_streaming(&dir, answer, |_| {
        let mut shown = SHELL.to_vec();
        shown.extend_from_slice(SHOWN.as_bytes());
        Play::Hold(shown)
    });
    let (mut child, screen) = pane(&dir, &endpoint);
    shows(screen, SHOWN).await;

    // Given time to notice, if it does.
    sleep(Duration::from_millis(200)).await;
    let pid = Pid::from_raw(child.id().unwrap() as i32).unwrap();
    // It may have stopped already.
    let _ = kill_process(pid, Signal::TERM);
    let ended = timeout(PROMPTLY, child.wait()).await;
    ended.expect("the pane to stop").unwrap();
}

/// Until the pane has written `text`; gives all it wrote.
async fn shows(screen: std::fs::File, text: &'static str) -> String {
    shows_telling(screen, text, |_| {}).await
}

/// The same; `tell` hears all that was shown, each time there is more.
async fn shows_telling(
    mut screen: std::fs::File,
    text: &'static str,
    tell: impl Fn(&str) + Send + 'static,
) -> String {
    let read = tokio::task::spawn_blocking(move || {
        use std::io::Read;

        let mut shown = Vec::new();
        let mut buffer = [0; 4096];
        loop {
            // Reading fails once the pane and its terminal are gone.
            let read = screen.read(&mut buffer).unwrap_or(0);
            shown.extend_from_slice(&buffer[..read]);
            let said = String::from_utf8_lossy(&shown).into_owned();
            tell(&said);
            if said.contains(text) || read == 0 {
                return said;
            }
        }
    });
    timeout(PATIENCE, read).await.expect(text).unwrap()
}

#[tokio::test]
async fn a_pane_given_a_damaged_snapshot_says_so_and_fails() {
    let dir = scratch("damaged");
    let mut damaged = SHELL.to_vec();
    damaged[0] ^= 0xff;
    let endpoint = fake_rex_streaming(&dir, answer, move |_| Play::Hold(damaged.clone()));
    let (mut child, screen) = pane(&dir, &endpoint);

    let said = shows(screen, UNREADABLE).await;
    assert!(said.contains(UNREADABLE), "{said:?}");
    let ended = timeout(PATIENCE, child.wait()).await;
    assert!(!ended.expect("the pane to end").unwrap().success());
}

/// The stream drops, and the first try to resume it fails: only the program's output is seen.
#[tokio::test]
async fn reconnecting_writes_nothing_over_the_program() {
    const PAINTED: &str = "output before the drop";
    const RESUMED: &str = "output after the drop";

    let dir = scratch("reconnect-quietly");
    // Before its snapshot was painted, a pane asks for another in place of resuming.
    let painted = Arc::new(Notify::new());
    let cut = painted.clone();
    let endpoint = fake_rex_streaming(&dir, answer, move |nth| match nth {
        0 => Play::CutOn([SHELL, PAINTED.as_bytes()].concat(), cut.clone()),
        1 => Play::HangUp,
        _ => Play::Hold(RESUMED.into()),
    });
    let (_child, screen) = pane(&dir, &endpoint);

    let tell = move |said: &str| {
        if said.contains(PAINTED) {
            painted.notify_one();
        }
    };
    let shown = shows_telling(screen, RESUMED, tell).await;
    assert!(shown.contains(RESUMED), "{shown:?}");
    assert!(!shown.contains("rextile:"), "{shown:?}");
}

/// Blocks that draw pictures go by it.
#[tokio::test]
async fn a_pane_tells_rex_how_big_its_cells_are() {
    let dir = scratch("cell-size");
    let sizes = Arc::new(Mutex::new(Vec::new()));
    let told = sizes.clone();
    let note = move |method: &str, payload: &Value| {
        if payload["method"] == "resize" {
            told.lock().unwrap().push(payload["args"].clone());
        }
        answer(method, payload)
    };
    let endpoint = fake_rex_streaming(&dir, note, |_| Play::Hold(SHELL.to_vec()));
    let (_child, _screen) = pane(&dir, &endpoint);

    let wanted = json!({"columns": 80, "rows": 24, "cell_width_px": 10, "cell_height_px": 21});
    timeout(PATIENCE, async {
        while !sizes.lock().unwrap().contains(&wanted) {
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("not {wanted} but {:?}", sizes.lock().unwrap()));
}

/// Rex takes no such size. Some terminals have none, such as `script`'s without one of its own.
#[tokio::test]
async fn a_terminal_without_a_size_shows_its_pane() {
    const SHOWN: &str = "the program's output";

    let dir = scratch("no-size");
    let sized = |method: &str, payload: &Value| match payload.to_string().contains(r#""columns":0"#)
    {
        true => Answer::Refuse("invalid_request"),
        false => answer(method, payload),
    };
    let endpoint = fake_rex_streaming(&dir, sized, |_| {
        Play::Hold([SHELL, SHOWN.as_bytes()].concat())
    });
    let (_child, screen) = sized_pane(&dir, &endpoint, (0, 0));

    let shown = shows(screen, SHOWN).await;
    assert!(shown.contains(SHOWN), "{shown:?}");
}

/// Rex refuses what is typed before the session is attached, and typing would then be stuck.
#[tokio::test]
async fn what_is_typed_while_a_pane_connects_waits_for_it() {
    /// Long enough to type meanwhile.
    const ATTACHING: Duration = Duration::from_millis(200);

    let dir = scratch("typed-early");
    let calls = Arc::new(Mutex::new(Vec::new()));
    let called = calls.clone();
    let slow = move |method: &str, payload: &Value| {
        if method == "session.attach" {
            std::thread::sleep(ATTACHING);
        }
        let called_on = payload["method"]
            .as_str()
            .filter(|_| method == "block.method");
        called
            .lock()
            .unwrap()
            .push(called_on.unwrap_or(method).to_string());
        answer(method, payload)
    };
    let endpoint = fake_rex_streaming(&dir, slow, |_| Play::Hold(SHELL.to_vec()));
    let (_child, screen) = pane(&dir, &endpoint);
    // Unread, what the pane writes would hold it up.
    let _written = Written::by(screen.try_clone().unwrap());
    let typing = std::thread::spawn({
        let calls = calls.clone();
        move || {
            use std::io::Write;

            let (mut screen, started) = (screen, Instant::now());
            while started.elapsed() < PATIENCE {
                screen.write_all(b"x").unwrap();
                if calls.lock().unwrap().iter().any(|call| call == "write") {
                    return;
                }
                std::thread::sleep(Duration::from_millis(1));
            }
        }
    });
    until("a key to arrive", || typing.is_finished()).await;
    typing.join().unwrap();

    let calls = calls.lock().unwrap();
    let nth = |name: &str| calls.iter().position(|call| call == name);
    let (attached, typed) = (nth("session.attach"), nth("write"));
    assert!(attached.is_some() && typed.is_some(), "{calls:?}");
    // The pane's next call, once attached.
    let claimed = nth("session.own_block");
    assert!(claimed.is_some() && claimed < typed, "{calls:?}");
}

/// A view of the destination, whose tab shows `block`.
fn view(block: Option<&str>) -> Value {
    let blocks = block.map(|id| json!({"block_id": id, "label": "shell", "creator_name": ""}));
    json!({
        "session_id": DESTINATION, "label": "destination", "revision": 1,
        "active_window_id": null,
        "windows": [{"window_id": "window:1", "label": "tab", "layers": [
            {"kind": "tiled", "blocks": blocks.as_slice()},
        ]}],
    })
}

/// Rex ends the stream of a block whose tab moves before the other session has it, and says the
/// block closed.
#[tokio::test]
async fn a_moving_tab_is_followed_before_it_has_arrived() {
    const MISSES: usize = 3;
    const ARRIVED: &str = "output after the move";

    let dir = scratch("moving");
    let looks = AtomicUsize::new(0);
    let moving = move |method: &str, payload: &Value| match method {
        "session.list" => Answer::Ok(json!({"sessions": [
            {"session_id": SESSION}, {"session_id": DESTINATION},
        ]})),
        "session.attach" if payload["session_id"] == DESTINATION => {
            let arrived = looks.fetch_add(1, Ordering::SeqCst) >= MISSES;
            Answer::Ok(json!({"view": view(arrived.then_some(BLOCK))}))
        }
        _ => answer(method, payload),
    };
    let endpoint = fake_rex_streaming(&dir, moving, |nth| match nth {
        0 => Play::Close(SHELL.to_vec()),
        _ => Play::Hold([SHELL, ARRIVED.as_bytes()].concat()),
    });
    let (_child, screen) = pane(&dir, &endpoint);

    let shown = shows(screen, ARRIVED).await;
    assert!(shown.contains(ARRIVED), "{shown:?}");
}

/// A throwaway Rex server, which ends with the test.
struct Rex {
    dir: PathBuf,
    endpoint: String,
    _server: Child,
}

impl Rex {
    async fn start(name: &str) -> Self {
        let dir = scratch(name);
        let endpoint = format!("unix://{}", dir.join("rex.sock").display());
        std::fs::write(dir.join("init.lua"), "").unwrap();
        let server = Command::new("rex")
            .args(["server", "run", "--listen", &endpoint, "--state-dir"])
            .arg(dir.join("state"))
            .arg("--config")
            .arg(dir.join("init.lua"))
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let rex = Self {
            dir,
            endpoint,
            _server: server,
        };
        until("rex to start", || rex.dir.join("rex.sock").exists()).await;
        rex
    }

    async fn cli(&self, args: &[&str]) -> String {
        let run = Command::new("rex")
            .args(["-S", &self.endpoint, "--autostart=false"])
            .args(args)
            .output()
            .await
            .unwrap();
        assert!(run.status.success(), "{args:?}: {run:?}");
        String::from_utf8(run.stdout).unwrap().trim().to_string()
    }

    /// A session whose only pane runs `script`: its ID and the block's.
    async fn running(&self, script: &str) -> (String, String) {
        let new = ["new", "--shell=none", "--", "sh", "-c", script];
        let session = self.cli(&new).await;
        let of = json!({"session_id": session}).to_string();
        let view = self.cli(&["api", "call", "session.view", &of]).await;
        let view: Value = serde_json::from_str(&view).unwrap();
        let block = view["windows"][0]["focused_block_id"].as_str();
        let block = block.unwrap_or_else(|| panic!("no block in {view}"));
        (session, block.to_string())
    }
}

async fn until(what: &str, check: impl Fn() -> bool) {
    until_within(PATIENCE, what, check).await;
}

async fn until_within(patience: Duration, what: &str, check: impl Fn() -> bool) {
    let checked = async {
        while !check() {
            sleep(Duration::from_millis(20)).await;
        }
    };
    timeout(patience, checked).await.expect(what);
}

/// What a network does with what Rex sends over it.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Network {
    Up,
    /// Rex can't tell that what it sends is lost.
    Losing,
}

/// Stands between a pane and Rex, as the network does.
struct Between {
    endpoint: String,
    network: watch::Sender<Network>,
    cuts: broadcast::Sender<()>,
}

impl Between {
    fn start(rex: &Rex) -> Self {
        let path = rex.dir.join("network.sock");
        let endpoint = format!("unix://{}", path.display());
        let (listener, server) = (UnixListener::bind(path).unwrap(), rex.dir.join("rex.sock"));
        let (network, state) = watch::channel(Network::Up);
        let (cuts, _) = broadcast::channel(1);
        let cut = cuts.clone();
        tokio::spawn(async move {
            while let Ok((pane, _)) = listener.accept().await {
                let rex = UnixStream::connect(&server).await.unwrap();
                let (state, mut cut) = (state.clone(), cut.subscribe());
                tokio::spawn(async move {
                    tokio::select! {
                        () = carry(pane, rex, state) => {}
                        _ = cut.recv() => {}
                    }
                });
            }
        });
        Self {
            endpoint,
            network,
            cuts,
        }
    }

    /// Ends every connection.
    fn cut(&self) {
        self.cuts.send(()).unwrap();
    }
}

/// Until either end closes.
async fn carry(pane: UnixStream, rex: UnixStream, network: watch::Receiver<Network>) {
    let (mut from_pane, mut to_pane) = pane.into_split();
    let (mut from_rex, mut to_rex) = rex.into_split();
    let out = async {
        let _ = tokio::io::copy(&mut from_pane, &mut to_rex).await;
    };
    let back = async {
        let mut buffer = [0; 4096];
        while let Ok(read @ 1..) = from_rex.read(&mut buffer).await {
            if *network.borrow() == Network::Losing {
                continue;
            }
            if to_pane.write_all(&buffer[..read]).await.is_err() {
                return;
            }
        }
    };
    tokio::select! {
        () = out => {}
        () = back => {}
    }
}

/// Everything that a pane has written, as it comes.
#[derive(Clone, Default)]
struct Written(Arc<Mutex<Vec<u8>>>);

impl Written {
    fn by(mut screen: std::fs::File) -> Self {
        let written = Self::default();
        let more = written.0.clone();
        std::thread::spawn(move || {
            use std::io::Read;

            let mut buffer = [0; 4096];
            while let Ok(read @ 1..) = screen.read(&mut buffer) {
                more.lock().unwrap().extend_from_slice(&buffer[..read]);
            }
        });
        written
    }

    fn text(&self) -> String {
        String::from_utf8_lossy(&self.0.lock().unwrap()).into_owned()
    }

    async fn has(&self, patience: Duration, text: &str) {
        until_within(patience, text, || self.text().contains(text)).await;
    }
}

/// The numbers after each `counted-`.
fn counted(text: &str) -> Vec<u32> {
    let digits = |rest: &str| {
        let end = rest.find(|c: char| !c.is_ascii_digit());
        rest[..end.unwrap_or(rest.len())].parse().ok()
    };
    text.split("counted-").skip(1).filter_map(digits).collect()
}

#[tokio::test]
#[ignore = "needs rex; the rextile-rex check runs it"]
async fn a_pane_outlasts_dropped_connections_with_nothing_lost() {
    const COUNT: u32 = 1000;
    /// Counting takes seconds, and many times that on a busy machine.
    const COUNTING: Duration = Duration::from_secs(120);
    /// Full reset: what a pane starts a repaint with.
    const RESET: &str = "\x1bc";
    const DISCONNECTED: &str = "[disconnected]";

    let rex = Rex::start("dropped-connections").await;
    let network = Between::start(&rex);
    let go = rex.dir.join("go");
    // Counts to 100, and on once told to.
    let script = format!(
        "for i in $(seq {COUNT}); do echo counted-$i; sleep 0.005; \
         until [ $i != 100 ] || [ -e {} ]; do sleep 0.02; done; done; \
         echo all-counted; exec sleep 1000",
        go.display()
    );
    let (session, block) = rex.running(&script).await;
    let (_child, screen) = pane_of(&rex.dir, &network.endpoint, (&session, &block), (100, 30));
    let written = Written::by(screen);
    written.has(COUNTING, "counted-100").await;
    // For the pane to have told Rex how far it is.
    sleep(Duration::from_secs(1)).await;

    // Dropped while quiet, the stream resumes: what is written while away follows, once.
    let before = written.text().len();
    network.cut();
    std::fs::write(go, "").unwrap();
    written.has(COUNTING, "counted-200").await;
    let text = written.text();
    assert!(
        text[before..].contains(DISCONNECTED),
        "the drop went unseen"
    );
    assert!(!text[before..].contains(RESET), "repainted, not resumed");
    let numbers = counted(&text);
    // The last may have come in part.
    let whole = &numbers[..numbers.len() - 1];
    assert!(
        whole.iter().copied().eq(1..=whole.len() as u32),
        "{whole:?}"
    );

    // Dropped with output on its way, which Rex doesn't send again: repainted, whole.
    network.network.send(Network::Losing).unwrap();
    sleep(Duration::from_millis(500)).await;
    network.cut();
    network.network.send(Network::Up).unwrap();
    written.has(COUNTING, "all-counted").await;
    let text = written.text();
    let repaint = text[before..]
        .rfind(RESET)
        .expect("resumed despite the loss");
    let repainted = counted(&text[before + repaint..]);
    assert!(repainted.iter().copied().eq(1..=COUNT), "{repainted:?}");
}
