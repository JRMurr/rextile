use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};

use rex_fake::{Answer, PATIENCE, Play, fake_rex_streaming, scratch};
use rextile_vt::theme::settings;
use tokio::time::timeout;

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

#[tokio::test]
async fn a_dropped_stream_goes_on() {
    let (mut ends, _) = linked("term-resumes", |nth| match nth {
        0 => Play::Cut(b"before".to_vec()),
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
    let blocks = json!({"blocks": [{"block_id": "block:1", "host": host}]});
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
    let (mut ends, _) = answering("term-drop-away", script, shell(Some("host:studio")));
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

/// As a program like Claude Code gets it: the path of a file on its own machine.
#[tokio::test]
#[ignore = "needs rex; the term-rex check runs it"]
async fn rex_pastes_the_path_of_an_image() {
    let dir = scratch("term-real-rex");
    let endpoint = format!("unix://{}", dir.join("rex.sock").display());
    std::fs::write(dir.join("init.lua"), "").unwrap();
    let _rex = tokio::process::Command::new("rex")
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

    // Asks for pastes to be marked, then writes what it reads to a file.
    let typed = dir.join("typed");
    let path = typed.display();
    let script = format!("stty raw -echo; printf '\\033[?2004h'; exec cat > {path}");
    let new = tokio::process::Command::new("rex")
        .args(["-S", &endpoint, "new", "--shell=none", "--", "sh", "-c"])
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
    let block = Block {
        id: view["windows"][0]["focused_block_id"]
            .as_str()
            .unwrap_or_else(|| panic!("no block in {view}"))
            .into(),
        session,
    };
    let started = async {
        while !typed.exists() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    timeout(PATIENCE, started)
        .await
        .expect("the program to start");

    let mut ends = follow(server, block, SIZE, theme(""));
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
