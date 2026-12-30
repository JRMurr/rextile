use std::path::Path;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};

use rex_fake::{Answer, PATIENCE, Play, fake_rex_streaming, scratch};
use rextile_vt::{
    arrival::Arrival,
    copying::{Copying, Done, Kind, Move, Operation, To},
    grid::Grid,
    theme::settings,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{UnixListener, UnixStream},
    sync::broadcast,
    time::timeout,
};

use super::*;

/// 16 zero bytes, as `data.connect` gives a ticket.
const TICKET: &str = "AAAAAAAAAAAAAAAAAAAAAA";
const SIZE: Cells = (80, 24);
/// How Rex closes an upload it took, and one it couldn't.
const OK: u16 = 1000;
const FAILED: u16 = 1011;
const PASTE_START: &str = "\x1b[200~";
const PASTE_END: &str = "\x1b[201~";

type Calls = Arc<Mutex<Vec<(String, Value)>>>;

/// A link to a fake Rex, and the block methods called on it.
fn linked(name: &str, script: impl Fn(usize) -> Play + Send + Sync + 'static) -> (Ends, Calls) {
    answering(name, script, |_, _| None)
}

/// Like [`linked`], where `answers` goes first.
fn answering(
    name: &str,
    script: impl Fn(usize) -> Play + Send + Sync + 'static,
    answers: impl Fn(&str, &Value) -> Option<Answer> + Send + Sync + 'static,
) -> (Ends, Calls) {
    let calls = Calls::default();
    let called = calls.clone();
    let answer = move |method: &str, payload: &Value| {
        if let Some(answer) = answers(method, payload) {
            return answer;
        }
        if method == "data.connect" {
            return Answer::Ok(json!({"ticket": TICKET}));
        }
        if method == "block.method" {
            let name = payload["method"].as_str().unwrap().to_string();
            let upload = name == "upload_begin";
            called.lock().unwrap().push((name, payload["args"].clone()));
            if upload {
                return Answer::Ok(json!({"ticket": TICKET}));
            }
        }
        Answer::Ok(json!({}))
    };
    let endpoint = fake_rex_streaming(&scratch(name), answer, script);
    let block = Block {
        session: "session:a".into(),
        id: "block:1".into(),
    };
    (
        follow(Server::parse(&endpoint), block, SIZE, theme("")),
        calls,
    )
}

fn theme(file: &str) -> Theme {
    Theme::new(&settings(file)).0
}

async fn next(ends: &mut Ends) -> Update {
    timeout(PATIENCE, ends.updates.recv())
        .await
        .expect("an update in time")
        .expect("the link to keep running")
}

async fn called(calls: &Calls, wanted: (&str, Value)) {
    let made = async {
        loop {
            let found =
                |(name, args): &(String, Value)| (name.as_str(), args) == (wanted.0, &wanted.1);
            if calls.lock().unwrap().iter().any(found) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    };
    timeout(PATIENCE, made)
        .await
        .unwrap_or_else(|_| panic!("no {wanted:?} in {:?}", calls.lock().unwrap()));
}

#[tokio::test]
async fn sizes_the_block_shows_it_and_types_into_it() {
    let (mut ends, calls) = linked("term-types", |_| Play::Hold(b"shown".to_vec()));
    while next(&mut ends).await != (Update::Started { nonce: 0 }) {}
    assert_eq!(next(&mut ends).await, Update::Live(true));
    assert_eq!(next(&mut ends).await, Update::Bytes(b"shown".to_vec()));
    called(&calls, ("resize", json!({"columns": 80, "rows": 24}))).await;

    ends.input.send(Input::Typed("ls\r".into())).unwrap();
    called(&calls, ("write", json!({"data": "ls\r"}))).await;

    ends.size.send_replace(Extent {
        cells: (100, 30),
        cell: Some((10, 21)),
    });
    ends.input.send(Input::Claim).unwrap();
    let resized = json!({
        "columns": 100, "rows": 30, "cell_width_px": 10, "cell_height_px": 21,
    });
    called(&calls, ("resize", resized)).await;
}

/// Rex refuses what is typed before the session is attached, and typing would then be stuck.
#[tokio::test]
async fn what_is_typed_while_a_window_connects_waits_for_it() {
    let attached = AtomicBool::new(false);
    let hold = |_| Play::Hold(Vec::new());
    let (ends, calls) = answering("term-types-early", hold, move |method, payload| {
        // The first call once attached.
        if method == "session.own_block" {
            attached.store(true, Ordering::Relaxed);
        }
        let types = method == "block.method" && payload["method"] == "write";
        (types && !attached.load(Ordering::Relaxed)).then(|| Answer::Refuse("not_attached"))
    });
    let typing = async {
        while !calls
            .lock()
            .unwrap()
            .iter()
            .any(|(name, _)| name == "write")
        {
            ends.input.send(Input::Typed("x".into())).unwrap();
            tokio::task::yield_now().await;
        }
    };
    timeout(PATIENCE, typing).await.expect("a key to arrive");
}

/// A swipe on a touchpad tells of more turns than there is time to ask Rex one by one.
#[tokio::test]
async fn what_piled_up_is_typed_at_once() {
    const TURN: &str = "\x1b[<65;1;1M";
    let (mut ends, calls) = linked("term-piles", |_| Play::Hold(Vec::new()));
    while next(&mut ends).await != Update::Live(true) {}

    for _ in 0..50 {
        ends.input.send(Input::Typed(TURN.into())).unwrap();
    }
    ends.input.send(Input::Paste("text".into())).unwrap();
    ends.input.send(Input::Typed("\r".into())).unwrap();
    called(&calls, ("write", json!({"data": "\r"}))).await;

    let mut calls = calls.lock().unwrap().clone();
    calls.retain(|(name, _)| ["write", "input"].contains(&name.as_str()));
    let expected = [
        ("write", json!({"data": TURN.repeat(50)})),
        ("input", json!({"parts": [{"paste": "text"}]})),
        ("write", json!({"data": "\r"})),
    ];
    assert_eq!(calls, expected.map(|(name, args)| (name.into(), args)));
}

/// For Rex to tell programs that ask.
#[tokio::test]
async fn the_block_takes_the_window_s_colors() {
    let (mut ends, calls) = linked("term-colors", |_| Play::Hold(Vec::new()));
    while next(&mut ends).await != Update::Live(true) {}
    let plain = json!({
        "foreground": "#ffffff",
        "background": "#282c34",
        "cursor": "#ffffff",
        "palette": [],
    });
    called(&calls, ("set_theme", plain)).await;

    let file =
        "foreground = 010203\nbackground = fafafa\ncursor-color = 0a0b0c\npalette = 9=#0d0e0f";
    ends.theme.send_replace(theme(file));
    ends.input.send(Input::Claim).unwrap();
    let light = json!({
        "foreground": "#010203",
        "background": "#fafafa",
        "cursor": "#0a0b0c",
        "palette": ["9=#0d0e0f"],
    });
    called(&calls, ("set_theme", light)).await;
}

/// Also when it can't be resumed at first.
#[tokio::test]
async fn a_dropped_stream_goes_on() {
    let (mut ends, _) = linked("term-resumes", |nth| match nth {
        0 => Play::Cut(b"before".to_vec()),
        1 => Play::HangUp,
        _ => Play::Hold(b" after".to_vec()),
    });
    let mut shown = Vec::new();
    let mut lapses = 0;
    while shown != b"before after" {
        match next(&mut ends).await {
            Update::Bytes(bytes) => shown.extend(bytes),
            Update::Live(false) => lapses += 1,
            // Resumed: not from a snapshot again.
            Update::Started { .. } => assert!(shown.is_empty()),
            Update::Live(true) | Update::Labels(_) => {}
            other => panic!("{other:?}"),
        }
    }
    assert_eq!(lapses, 1);
}

#[tokio::test]
async fn text_is_pasted_by_rex() {
    let (mut ends, calls) = linked("term-pastes", |_| Play::Hold(Vec::new()));
    while next(&mut ends).await != Update::Live(true) {}
    ends.input.send(Input::Paste("a\nb".into())).unwrap();
    called(&calls, ("input", json!({"parts": [{"paste": "a\nb"}]}))).await;
}

/// Ask for an image, once the link is up. Gives what the window is told of it.
async fn paste(ends: &mut Ends, bytes: &[u8]) -> [Update; 2] {
    while next(ends).await != Update::Live(true) {}
    let image = Input::Image {
        name: "pasted.png".into(),
        bytes: bytes.to_vec(),
    };
    ends.input.send(image).unwrap();
    let mut told = async || {
        loop {
            match next(ends).await {
                Update::Bytes(_) | Update::Labels(_) | Update::Part(_) => {}
                other => return other,
            }
        }
    };
    [told().await, told().await]
}

#[tokio::test]
async fn an_image_is_sent_whole() {
    // Of several messages, the last not full.
    let image: Vec<u8> = (0..200_000u32).map(|at| at as u8).collect();
    let (file, taken) = std::sync::mpsc::channel();
    let (mut ends, calls) = linked("term-uploads", move |nth| match nth {
        0 => Play::Hold(Vec::new()),
        _ => Play::Take(file.clone(), OK),
    });
    let told = paste(&mut ends, &image).await;
    assert_eq!(told, [Upload::Begun, Upload::Done].map(Update::Sent));
    assert!(taken.recv().unwrap() == image);

    let calls = calls.lock().unwrap();
    let begun = calls.iter().find(|(name, _)| name == "upload_begin");
    let (_, args) = begun.unwrap();
    assert_eq!(args["name"], "pasted.png");
    assert_eq!(args["size"], 200_000);
}

#[tokio::test]
async fn an_image_that_fails_is_told() {
    let (file, _taken) = std::sync::mpsc::channel();
    let (mut ends, _) = linked("term-upload-fails", move |nth| match nth {
        0 => Play::Hold(Vec::new()),
        _ => Play::Take(file.clone(), FAILED),
    });
    let [_, told] = paste(&mut ends, b"image").await;
    let Update::Failed(why) = told else {
        panic!("{told:?}");
    };
    assert!(why.contains("the upload failed: "), "{why}");
}

fn view(session: &str) -> Value {
    json!({
        "session_id": session, "label": session, "revision": 1,
        "windows": [{"window_id": "window:1", "label": "tab", "layers": [{
            "layer_id": "layer:1", "kind": "tiled",
            "blocks": [{"block_id": "block:1", "label": "shell", "creator_name": "c"}],
        }]}],
    })
}

/// Its stream ends as if it were closed, and what is typed meanwhile is refused.
#[tokio::test]
async fn a_block_is_followed_to_the_session_its_tab_moves_to() {
    const OLD: &str = "session:a";
    const NEW: &str = "session:b";
    let script = |nth| match nth {
        0 => Play::Close(Vec::new()),
        _ => Play::Hold(Vec::new()),
    };
    let refused = Arc::new(AtomicBool::new(false));
    let refuse = refused.clone();
    let (mut ends, calls) = answering("term-moves", script, move |method, payload| {
        let session = payload["session_id"].as_str().unwrap_or_default();
        match method {
            // The other has it only once something was typed.
            "session.list" if !refuse.load(Ordering::Relaxed) => {
                Some(Answer::Ok(json!({"sessions": [{"session_id": OLD}]})))
            }
            "session.list" => Some(Answer::Ok(json!({"sessions": [
                {"session_id": OLD}, {"session_id": NEW},
            ]}))),
            "session.attach" => Some(Answer::Ok(json!({"view": view(session)}))),
            "session.view" => Some(Answer::Ok(view(session))),
            "block.method" if payload["method"] == "write" && session == OLD => {
                refuse.store(true, Ordering::Relaxed);
                Some(Answer::Refuse("not_found"))
            }
            _ => None,
        }
    });
    let labels = |session: &str| {
        Update::Labels(Some(Labels {
            session: session.into(),
            tab: "tab".into(),
            block: "shell".into(),
        }))
    };
    while next(&mut ends).await != labels(OLD) {}

    // Dropped until the link is up.
    while !refused.load(Ordering::Relaxed) {
        ends.input.send(Input::Typed("pwd".into())).unwrap();
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    while next(&mut ends).await != labels(NEW) {}
    called(&calls, ("write", json!({"data": "pwd"}))).await;
    while next(&mut ends).await != Update::Live(true) {}
}

/// A shell whose machine is reached at `host`: `None` for the server's own.
fn shell(host: Option<&str>) -> impl Fn(&str, &Value) -> Option<Answer> + use<> {
    // It takes drops as well, but types the paths itself then.
    let blocks = json!({"blocks": [{
        "block_id": "block:1", "creator_name": "com.superlogical.terminal",
        "drop": ["file", "directory"], "host": host,
    }]});
    move |method, _| (method == "session.list_blocks").then(|| Answer::Ok(blocks.clone()))
}

async fn drop_on(ends: &mut Ends, files: Vec<PathBuf>) {
    while next(ends).await != Update::Live(true) {}
    let at = Cell { x: 0, y: 0 };
    ends.input
        .send(Input::Drop {
            at: Some(at),
            files,
        })
        .unwrap();
}

#[tokio::test]
async fn a_shell_here_gets_the_paths_of_dropped_files() {
    let hold = |_| Play::Hold(Vec::new());
    let (mut ends, calls) = answering("term-drop-here", hold, shell(None));
    let files = ["/tmp/it's here.png", "/tmp/plan.txt"];
    drop_on(&mut ends, files.map(PathBuf::from).to_vec()).await;
    let words = r"'/tmp/it'\''s here.png' '/tmp/plan.txt' ";
    called(&calls, ("input", json!({"parts": [{"paste": words}]}))).await;
}

#[tokio::test]
async fn a_shell_elsewhere_is_sent_dropped_files() {
    let dir = scratch("term-dropped");
    std::fs::write(dir.join("plan.txt"), "a plan").unwrap();
    let (file, taken) = std::sync::mpsc::channel();
    let script = move |nth| match nth {
        0 => Play::Hold(Vec::new()),
        _ => Play::Take(file.clone(), OK),
    };
    let (mut ends, _) = answering("term-drop-shell", script, shell(Some("host:studio")));
    // The folder can't be sent; what comes before it is.
    drop_on(&mut ends, vec![dir.join("plan.txt"), dir.clone()]).await;
    let told = async {
        loop {
            if let Update::Failed(why) = next(&mut ends).await {
                return why;
            }
        }
    };
    let why = timeout(PATIENCE, told).await.unwrap();
    assert!(why.ends_with("it isn't a file"), "{why}");
    assert_eq!(taken.recv().unwrap(), b"a plan");
}

/// A Rex server of its own in `dir`, until the first is dropped.
async fn real_rex(dir: &Path) -> (tokio::process::Child, String, Control) {
    let endpoint = format!("unix://{}", dir.join("rex.sock").display());
    std::fs::write(dir.join("init.lua"), "").unwrap();
    let rex = tokio::process::Command::new("rex")
        .args(["server", "run", "--listen", &endpoint, "--state-dir"])
        .arg(dir.join("state"))
        .arg("--config")
        .arg(dir.join("init.lua"))
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let server = Server::parse(&endpoint);
    let subscribe = async {
        loop {
            match Control::subscribe(&server, Role::Other).await {
                Ok(open) => return open,
                Err(_) => tokio::time::sleep(Duration::from_millis(20)).await,
            }
        }
    };
    let (control, _events) = timeout(PATIENCE, subscribe).await.expect("rex to start");
    (rex, endpoint, control)
}

/// The block of a new session that runs `script`.
async fn running(endpoint: &str, control: &Control, script: &str) -> Block {
    let new = tokio::process::Command::new("rex")
        .args(["-S", endpoint, "new", "--shell=none", "--", "sh", "-c"])
        .arg(script)
        .output()
        .await
        .unwrap();
    let session = String::from_utf8(new.stdout).unwrap().trim().to_string();
    let attach = json!({"session_id": session});
    control
        .call::<Value>("session.attach", attach)
        .await
        .unwrap();
    let view: Value = control
        .call("session.view", json!({"session_id": session}))
        .await
        .unwrap();
    Block {
        id: view["windows"][0]["focused_block_id"]
            .as_str()
            .unwrap_or_else(|| panic!("no block in {view}"))
            .into(),
        session,
    }
}

/// Drops go to Rex's own viewer here. It is told that it is on another machine, so it must ask for
/// the file.
#[tokio::test]
#[ignore = "needs rex; the term-rex check runs it"]
async fn rex_s_viewer_shows_a_file_sent_to_it() {
    // Of several messages.
    let content = "a plan\n".repeat(20_000);
    let dir = scratch("term-rex-viewer");
    let (_rex, endpoint, control) = real_rex(&dir).await;
    let new = tokio::process::Command::new("rex")
        .args(["-S", &endpoint, "new", "--shell=none", "--"])
        .args(["sleep", "infinity"])
        .output()
        .await
        .unwrap();
    let session = String::from_utf8(new.stdout).unwrap().trim().to_string();
    let attach = json!({"session_id": session});
    control
        .call::<Value>("session.attach", attach)
        .await
        .unwrap();
    std::fs::write(dir.join("old.txt"), "old").unwrap();
    std::fs::write(dir.join("plan.txt"), &content).unwrap();
    let open = json!({
        "session_id": session,
        "items": [{"kind": "file", "path": dir.join("old.txt")}],
    });
    let opened: Value = control.call("session.open_items", open).await.unwrap();
    let block = Block {
        session,
        id: opened["block_id"].as_str().unwrap().into(),
    };

    let server = Server::parse(&endpoint);
    // It draws for a terminal only.
    let _ends = follow(server.clone(), block.clone(), SIZE, theme(""));
    let part = part(&server, &control, &block).await.unwrap().unwrap();
    assert_eq!(part.takes, Takes::Files);
    let viewer = Files {
        control: control.clone(),
        block: block.clone(),
        server,
        place: Place::Elsewhere,
        takes: part.takes,
    };
    let said = viewer.put(None, &[dir.join("plan.txt")]).await.unwrap();
    assert_eq!(said.as_deref(), Some("plan.txt sent"));

    let shown = async {
        loop {
            let args = json!({"format": "text"});
            let screen: Value = control.terminal(&block, "format", args).await.unwrap();
            if screen.to_string().contains("a plan") {
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    timeout(PATIENCE, shown).await.expect("the file on screen");
}

/// As a program like Claude Code gets it: the path of a file on its own machine.
#[tokio::test]
#[ignore = "needs rex; the term-rex check runs it"]
async fn rex_pastes_the_path_of_an_image() {
    let dir = scratch("term-real-rex");
    let (_rex, endpoint, control) = real_rex(&dir).await;

    // Asks for pastes to be marked, then writes what it reads to a file.
    let typed = dir.join("typed");
    let path = typed.display();
    let script = format!("stty raw -echo; printf '\\033[?2004h'; exec cat > {path}");
    let block = running(&endpoint, &control, &script).await;
    let started = async {
        while !typed.exists() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    timeout(PATIENCE, started)
        .await
        .expect("the program to start");

    let mut ends = follow(Server::parse(&endpoint), block, SIZE, theme(""));
    let image: Vec<u8> = (0..200_000u32).map(|at| at as u8).collect();
    let told = paste(&mut ends, &image).await;
    assert_eq!(told, [Upload::Begun, Upload::Done].map(Update::Sent));

    let mut read = String::new();
    let arrived = async {
        while !read.ends_with(PASTE_END) {
            tokio::time::sleep(Duration::from_millis(20)).await;
            read = std::fs::read_to_string(&typed).unwrap();
        }
    };
    timeout(PATIENCE, arrived).await.expect("a marked paste");
    let marked = read.strip_prefix(PASTE_START).unwrap();
    let path = marked.strip_suffix(PASTE_END).unwrap().trim();
    assert!(path.ends_with(".png"), "{path}");
    assert!(std::fs::read(path).unwrap() == image);
}

#[tokio::test]
async fn ends_with_the_block() {
    let (mut ends, _) = linked("term-closes", |_| Play::Close(b"bye".to_vec()));
    while next(&mut ends).await != Update::Closed {}
    assert!(
        timeout(PATIENCE, ends.updates.recv())
            .await
            .unwrap()
            .is_none()
    );
}

/// What a tar's parts are padded to.
const TAR_BLOCK: usize = 512;
const DROPPED: Cell = Cell { x: 5, y: 2 };

/// A link to a block that Rex lists as `listed`, once the window knows its part in drags. What it
/// asks for of a drop is in `wants`.
async fn dropped_on(
    name: &str,
    listed: Value,
    wants: Value,
    script: impl Fn(usize) -> Play + Send + Sync + 'static,
) -> (Ends, Calls) {
    let calls = Calls::default();
    let noted = calls.clone();
    let (mut ends, _) = answering(name, script, move |method, payload| {
        if method == "session.list_blocks" {
            return Some(Answer::Ok(json!({"blocks": [listed]})));
        }
        let (name, args) = match method {
            "block.method" => (payload["method"].as_str().unwrap(), &payload["args"]),
            _ => (method, payload),
        };
        noted.lock().unwrap().push((name.into(), args.clone()));
        (name == "drop").then(|| Answer::Ok(wants.clone()))
    });
    while !matches!(next(&mut ends).await, Update::Part(_)) {}
    // The script counts on the block's stream coming before a file's.
    while next(&mut ends).await != Update::Live(true) {}
    (ends, calls)
}

fn drop_file(ends: &Ends, name: &str, content: &[u8]) -> PathBuf {
    let file = scratch(name).join("plan.txt");
    std::fs::write(&file, content).unwrap();
    let input = Input::Drop {
        at: Some(DROPPED),
        files: vec![file.clone()],
    };
    ends.input.send(input).unwrap();
    file
}

#[tokio::test]
async fn a_block_that_takes_files_is_given_them() {
    let listed = json!({
        "block_id": "block:1", "creator_name": "com.example.table", "drop": ["file"],
    });
    let hold = |_| Play::Hold(Vec::new());
    let (ends, calls) = dropped_on("term-drop", listed, json!({}), hold).await;
    let file = drop_file(&ends, "term-drop-file", b"plan");
    let items = json!([{"kind": "file", "name": "plan.txt", "path": file}]);
    called(
        &calls,
        ("drop", json!({"at": {"x": 5, "y": 2}, "items": items})),
    )
    .await;
}

/// Its machine can't read them.
#[tokio::test]
async fn a_block_of_another_machine_is_sent_what_it_wants_of_a_drop() {
    let listed = json!({
        "block_id": "block:1", "creator_name": "com.example.table", "drop": ["file"],
        "host": "host:studio",
    });
    let wants = json!({"send": [{"item": 0, "ref": "drop:7"}]});
    let (file, taken) = std::sync::mpsc::channel();
    let script = move |nth| match nth {
        0 => Play::Hold(Vec::new()),
        _ => Play::Take(file.clone(), OK),
    };
    let (mut ends, calls) = dropped_on("term-drop-away", listed, wants, script).await;
    drop_file(&ends, "term-drop-away-file", b"plan");
    while next(&mut ends).await != Update::Said("plan.txt sent".into()) {}

    // A tar of only that: a header, then the content.
    let tar = taken.recv().unwrap();
    assert!(tar.starts_with(b"plan.txt\0"));
    assert_eq!(&tar[TAR_BLOCK..][..5], b"plan\0");
    let calls = calls.lock().unwrap().clone();
    let args = |name: &str| &calls.iter().rfind(|(called, _)| called == name).unwrap().1;
    let items = json!([{"kind": "file", "name": "plan.txt", "size": 4}]);
    assert_eq!(args("drop")["items"], items);
    assert_eq!(args("data.connect")["data_ref_id"], "drop:7");
}

/// Such as one in a sandbox, which can't read the file at its path.
#[tokio::test]
async fn a_block_here_is_sent_what_it_wants_of_a_drop() {
    let listed = json!({
        "block_id": "block:1", "creator_name": "com.example.table", "drop": ["file"],
    });
    let wants = json!({"send": [{"item": 0, "ref": "drop:7"}]});
    let (file, taken) = std::sync::mpsc::channel();
    let script = move |nth| match nth {
        0 => Play::Hold(Vec::new()),
        _ => Play::Take(file.clone(), OK),
    };
    let (mut ends, _) = dropped_on("term-drop-boxed", listed, wants, script).await;
    drop_file(&ends, "term-drop-boxed-file", b"plan");
    let sent = async { while next(&mut ends).await != Update::Said("plan.txt sent".into()) {} };
    timeout(PATIENCE, sent).await.expect("the file to be sent");
    assert_eq!(&taken.recv().unwrap()[TAR_BLOCK..][..5], b"plan\0");
}

/// What a network does with what Rex sends over it.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Network {
    Up,
    /// Rex can't tell that what it sends is lost.
    Losing,
}

/// Stands between a link and Rex, as the network does.
struct Between {
    endpoint: String,
    network: watch::Sender<Network>,
    cuts: broadcast::Sender<()>,
}

impl Between {
    /// To the [`real_rex`] in `dir`.
    fn start(dir: &Path) -> Self {
        let path = dir.join("network.sock");
        let endpoint = format!("unix://{}", path.display());
        let (listener, server) = (UnixListener::bind(path).unwrap(), dir.join("rex.sock"));
        let (network, state) = watch::channel(Network::Up);
        let (cuts, _) = broadcast::channel(1);
        let cut = cuts.clone();
        tokio::spawn(async move {
            while let Ok((link, _)) = listener.accept().await {
                let rex = UnixStream::connect(&server).await.unwrap();
                let (state, mut cut) = (state.clone(), cut.subscribe());
                tokio::spawn(async move {
                    tokio::select! {
                        () = carry(link, rex, state) => {}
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
async fn carry(link: UnixStream, rex: UnixStream, network: watch::Receiver<Network>) {
    let (mut from_link, mut to_link) = link.into_split();
    let (mut from_rex, mut to_rex) = rex.into_split();
    let out = async {
        let _ = tokio::io::copy(&mut from_link, &mut to_rex).await;
    };
    let back = async {
        let mut buffer = [0; 4096];
        while let Ok(read @ 1..) = from_rex.read(&mut buffer).await {
            if *network.borrow() == Network::Losing {
                continue;
            }
            if to_link.write_all(&buffer[..read]).await.is_err() {
                return;
            }
        }
    };
    tokio::select! {
        () = out => {}
        () = back => {}
    }
}

/// What a window makes of its link.
#[derive(Default)]
struct Shown {
    /// How many streams were started, not resumed.
    started: usize,
    drops: usize,
    arrival: Arrival,
    grid: Option<Grid>,
}

impl Shown {
    fn take(&mut self, update: Update) {
        match update {
            Update::Started { .. } => {
                self.started += 1;
                self.arrival = Arrival::default();
                self.grid = None;
            }
            Update::Live(false) => self.drops += 1,
            Update::Bytes(bytes) => self.show(&bytes),
            _ => {}
        }
    }

    /// Rex's messages do nothing on screen.
    fn show(&mut self, bytes: &[u8]) {
        if let Some(grid) = &mut self.grid {
            grid.write(bytes);
            return;
        }
        let open = |stream: &[u8]| Grid::open(stream, theme(""));
        if let Some((mut grid, live)) = self.arrival.take(bytes, open).unwrap() {
            grid.write(&live);
            self.grid = Some(grid);
        }
    }

    /// All of it, scrollback included.
    fn text(&self) -> String {
        let Some(grid) = &self.grid else {
            return String::new();
        };
        let go = |to| {
            Operation::Move(Move {
                to,
                count: None,
                select: false,
            })
        };
        let mut copying = Copying::new(grid).unwrap();
        copying.perform(go(To::HistoryTop)).unwrap();
        copying
            .perform(Operation::Select { mode: Kind::Line })
            .unwrap();
        copying.perform(go(To::HistoryBottom)).unwrap();
        match copying.perform(Operation::Yank).unwrap() {
            Done::Copies(text) => text,
            _ => String::new(),
        }
    }

    /// Follow the link until this line is shown.
    async fn has(&mut self, ends: &mut Ends, line: &str) {
        /// Counting takes seconds, and many times that on a busy machine.
        const COUNTING: Duration = Duration::from_secs(120);

        let shown = async {
            while !self.text().lines().any(|shown| shown == line) {
                self.take(ends.updates.recv().await.expect("the link to keep running"));
                while let Ok(update) = ends.updates.try_recv() {
                    self.take(update);
                }
            }
        };
        timeout(COUNTING, shown).await.expect(line);
    }

    /// The numbers after each `counted-`.
    fn counted(&self) -> Vec<u32> {
        let text = self.text();
        let numbers = text
            .lines()
            .filter_map(|line| line.strip_prefix("counted-"));
        numbers.filter_map(|number| number.parse().ok()).collect()
    }
}

#[tokio::test]
#[ignore = "needs rex; the term-rex check runs it"]
async fn dropped_connections_lose_nothing() {
    const COUNT: u32 = 1000;

    let dir = scratch("term-rex-drops");
    let (_rex, endpoint, control) = real_rex(&dir).await;
    let network = Between::start(&dir);
    let go = dir.join("go");
    // Counts to 100, and on once told to.
    let script = format!(
        "for i in $(seq {COUNT}); do echo counted-$i; sleep 0.005; \
         until [ $i != 100 ] || [ -e {} ]; do sleep 0.02; done; done; \
         echo all-counted; exec sleep 1000",
        go.display()
    );
    let block = running(&endpoint, &control, &script).await;
    let mut ends = follow(Server::parse(&network.endpoint), block, SIZE, theme(""));
    let mut shown = Shown::default();
    shown.has(&mut ends, "counted-100").await;
    // For the link to have told Rex how far it is.
    tokio::time::sleep(Duration::from_secs(1)).await;

    // Dropped while quiet, the stream resumes: what is written while away follows, once.
    let (started, drops) = (shown.started, shown.drops);
    network.cut();
    while shown.drops == drops {
        shown.take(next(&mut ends).await);
    }
    std::fs::write(go, "").unwrap();
    shown.has(&mut ends, "counted-200").await;
    assert_eq!(shown.started, started, "started anew, not resumed");
    let mut counted = shown.counted();
    // It may have come in part.
    counted.pop();
    assert!(
        counted.iter().copied().eq(1..=counted.len() as u32),
        "{counted:?}"
    );

    // Dropped with output on its way, which Rex doesn't send again: a new stream has it all.
    network.network.send(Network::Losing).unwrap();
    tokio::time::sleep(Duration::from_millis(500)).await;
    network.cut();
    network.network.send(Network::Up).unwrap();
    shown.has(&mut ends, "all-counted").await;
    assert!(shown.started > started, "resumed despite the loss");
    let counted = shown.counted();
    assert!(counted.iter().copied().eq(1..=COUNT), "{counted:?}");
}

#[tokio::test]
#[ignore = "needs rex; the term-rex check runs it"]
async fn what_is_typed_while_a_tab_moves_arrives() {
    /// Before the move, and again after it.
    const KEYS: usize = 50;

    let dir = scratch("term-rex-moves");
    let (_rex, endpoint, control) = real_rex(&dir).await;
    let typed = dir.join("typed");
    let script = format!("stty raw -echo; exec cat > {}", typed.display());
    let block = running(&endpoint, &control, &script).await;
    let destination = running(&endpoint, &control, "exec sleep 1000")
        .await
        .session;
    let view: Value = control
        .call("session.view", json!({"session_id": block.session}))
        .await
        .unwrap();
    let transfer = json!({
        "session_id": block.session,
        "window_id": view["windows"][0]["window_id"],
        "to_session_id": destination,
    });

    let mut ends = follow(Server::parse(&endpoint), block, SIZE, theme(""));
    while next(&mut ends).await != Update::Live(true) {}
    let mut moving = None;
    let mut keys = String::new();
    let mut after = 0;
    while after < KEYS {
        if keys.len() == KEYS {
            let (control, transfer) = (control.clone(), transfer.clone());
            moving = Some(tokio::spawn(async move {
                control
                    .call::<Value>("session.transfer_window", transfer)
                    .await
                    .unwrap();
            }));
        }
        let key = char::from(b'a' + (keys.len() % 26) as u8);
        keys.push(key);
        ends.input.send(Input::Typed(key.into())).unwrap();
        tokio::time::sleep(Duration::from_millis(5)).await;
        after += usize::from(moving.as_ref().is_some_and(|moving| moving.is_finished()));
    }
    moving.unwrap().await.unwrap();

    let arrived = async {
        while std::fs::read_to_string(&typed).unwrap_or_default().len() < keys.len() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    let _ = timeout(PATIENCE, arrived).await;
    assert_eq!(std::fs::read_to_string(&typed).unwrap(), keys);
}

/// A stall of this process, such as while the machine sleeps, isn't Rex's silence.
#[tokio::test]
#[ignore = "needs rex; the term-rex check runs it"]
async fn what_is_typed_after_a_stall_arrives() {
    const STALL: Duration = Duration::from_secs(7);

    let dir = scratch("term-rex-stalls");
    let (_rex, endpoint, control) = real_rex(&dir).await;
    let typed = dir.join("typed");
    let script = format!("stty raw -echo; exec cat > {}", typed.display());
    let block = running(&endpoint, &control, &script).await;
    let mut ends = follow(Server::parse(&endpoint), block, SIZE, theme(""));
    while next(&mut ends).await != Update::Live(true) {}
    // For its first pings to be answered.
    tokio::time::sleep(Duration::from_secs(1)).await;

    // The link runs on this thread too.
    std::thread::sleep(STALL);
    ends.input.send(Input::Typed("pwd".into())).unwrap();

    let arrived = async {
        while std::fs::read_to_string(&typed).unwrap_or_default() != "pwd" {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    timeout(PATIENCE, arrived)
        .await
        .expect("the keys to arrive");
    while let Ok(update) = ends.updates.try_recv() {
        assert_ne!(update, Update::Live(false), "the connection was dropped");
    }
}
