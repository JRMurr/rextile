//! `rextile pane` as its window runs it: on a terminal, against a fake Rex.

use std::path::Path;
use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use rustix::process::{Pid, Signal, kill_process};
use serde_json::{Value, json};
use tokio::process::{Child, Command};
use tokio::sync::Notify;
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

/// A pane on a new terminal, whose other end is given too.
fn pane(dir: &Path, endpoint: &str) -> (Child, std::fs::File) {
    sized_pane(dir, endpoint, (80, 24))
}

/// The same, on a terminal of this many columns and rows. It can't reach the session these
/// tests run in: not its window manager, nor its daemon.
fn sized_pane(dir: &Path, endpoint: &str, (columns, rows): (u16, u16)) -> (Child, std::fs::File) {
    use rustix::pty::{OpenptFlags, grantpt, openpt, ptsname, unlockpt};
    use rustix::termios::{Winsize, tcsetwinsize};

    let screen = openpt(OpenptFlags::RDWR | OpenptFlags::NOCTTY).unwrap();
    grantpt(&screen).unwrap();
    unlockpt(&screen).unwrap();
    let size = Winsize {
        ws_row: rows,
        ws_col: columns,
        ws_xpixel: 0,
        ws_ypixel: 0,
    };
    tcsetwinsize(&screen, size).unwrap();
    let name = ptsname(&screen, Vec::new()).unwrap();
    let terminal = std::fs::File::options()
        .read(true)
        .write(true)
        .open(name.to_str().unwrap())
        .unwrap();

    let child = Command::new(env!("CARGO_BIN_EXE_rextile"))
        .args(["pane", "--endpoint", endpoint, SESSION, BLOCK])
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
