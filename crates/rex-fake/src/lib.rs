//! A stand-in for a Rex server, for tests.

pub mod model;

use std::collections::VecDeque;
use std::ops::ControlFlow;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::Sender;
use std::time::Duration;

use futures_util::stream::SplitSink;
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::{Mutex, mpsc};
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::{
    Message,
    handshake::server::{Request, Response},
    http::header::SEC_WEBSOCKET_PROTOCOL,
    protocol::CloseFrame,
};

const DATA_PATH: &str = "/api/data";
/// A stream's welcome: this tag, then token, keep time and nonce, all zero here.
const STREAM_WELCOME: u8 = 0x81;
const STREAM_WELCOME_REST: usize = 31;
/// Close code of a stream whose block closed.
const BLOCK_CLOSED: u16 = 4000;
/// The methods that Rex runs one at a time on each connection, as its guide lists them.
const ORDERED: [&str; 28] = [
    "block.close",
    "block.event",
    "client.action",
    "client.key",
    "client.undo_close",
    "focus_history.reverse",
    "session.close_layer",
    "session.close_window",
    "session.detach_block",
    "session.disown_block",
    "session.float_block",
    "session.focus_block",
    "session.focus_direction",
    "session.focus_next_pane",
    "session.focus_next_window",
    "session.focus_previous_pane",
    "session.focus_previous_window",
    "session.focus_window",
    "session.move_block",
    "session.move_window",
    "session.new_layer",
    "session.new_split",
    "session.new_window",
    "session.own_block",
    "session.set_layer_state",
    "session.swap_blocks",
    "session.transfer_window",
    "session.zoom_block",
];
/// How long a test waits for something it expects.
pub const PATIENCE: Duration = Duration::from_secs(10);

/// A fresh, empty directory for one test.
pub fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("rextile-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// What the fake Rex answers a request with.
pub enum Answer {
    Ok(Value),
    /// An error response with this code.
    Refuse(&'static str),
    /// This response payload, and then these events.
    Then(Value, Vec<Value>),
    /// No response, unless [`Self::Late`] gives it.
    Silence,
    /// The response to the oldest request left in silence, then one to this, and these events.
    Late(Value, Value, Vec<Value>),
    /// The connection drops instead.
    HangUp,
    /// This, once so much time has passed. Meanwhile, what Rex runs in order waits behind another
    /// such request, and all that comes behind any other.
    After(Duration, Box<Answer>),
}

type Handler = dyn Fn(&str, &Value) -> Answer + Send + Sync;

/// What the fake Rex does with one connection for a block's stream.
pub enum Play {
    /// Accept the stream, send these bytes, and hold it open.
    Hold(Vec<u8>),
    /// Accept the stream, send these bytes, and drop the connection.
    Cut(Vec<u8>),
    /// Accept the stream, send these bytes, and close it as the block's own end does.
    Close(Vec<u8>),
    /// Take an uploaded file, and close as Rex does with this code.
    Take(Sender<Vec<u8>>, u16),
    /// Drop the connection instead of answering.
    HangUp,
}

/// By how many stream connections came before.
type Script = dyn Fn(usize) -> Play + Send + Sync;

/// Start a Rex server on a Unix socket in `dir` that answers requests with `handler`. Gives its
/// endpoint.
pub fn fake_rex(
    dir: &Path,
    handler: impl Fn(&str, &Value) -> Answer + Send + Sync + 'static,
) -> String {
    fake_rex_streaming(dir, handler, |_| Play::HangUp)
}

/// As [`fake_rex`], with `script` for the blocks' streams.
pub fn fake_rex_streaming(
    dir: &Path,
    handler: impl Fn(&str, &Value) -> Answer + Send + Sync + 'static,
    script: impl Fn(usize) -> Play + Send + Sync + 'static,
) -> String {
    let path = dir.join("rex.sock");
    let listener = UnixListener::bind(&path).unwrap();
    let handler: Arc<Handler> = Arc::new(handler);
    let script: Arc<Script> = Arc::new(script);
    let streams = Arc::new(AtomicUsize::new(0));
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            tokio::spawn(connection(
                stream,
                handler.clone(),
                script.clone(),
                streams.clone(),
            ));
        }
    });
    format!("unix://{}", path.display())
}

async fn connection(
    stream: UnixStream,
    handler: Arc<Handler>,
    script: Arc<Script>,
    streams: Arc<AtomicUsize>,
) {
    let mut path = String::new();
    let echo_protocol = |request: &Request, mut response: Response| {
        path = request.uri().path().to_string();
        if let Some(protocol) = request.headers().get(SEC_WEBSOCKET_PROTOCOL) {
            response
                .headers_mut()
                .insert(SEC_WEBSOCKET_PROTOCOL, protocol.clone());
        }
        Ok(response)
    };
    let Ok(mut websocket) = tokio_tungstenite::accept_hdr_async(stream, echo_protocol).await else {
        return;
    };
    if websocket.next().await.is_none() {
        return;
    }
    if path == DATA_PATH {
        let nth = streams.fetch_add(1, Ordering::SeqCst);
        return play(websocket, script(nth)).await;
    }

    let welcome = json!({"type": "welcome"}).to_string();
    if websocket.send(Message::text(welcome)).await.is_err() {
        return;
    }

    let (sink, mut requests) = websocket.split();
    let line = Line {
        handler,
        sink: Mutex::new(sink),
        silent: Mutex::new(VecDeque::new()),
    };
    let (order, mut ordered) = mpsc::unbounded_channel::<Value>();
    let read = async {
        while let Some(Ok(message)) = requests.next().await {
            let Message::Text(text) = message else {
                continue;
            };
            let Ok(request) = serde_json::from_str::<Value>(&text) else {
                continue;
            };
            if ORDERED.contains(&request["method"].as_str().unwrap_or("")) {
                let _ = order.send(request);
                continue;
            }
            if line.answer(&request).await.is_break() {
                return;
            }
        }
    };
    let run = async {
        while let Some(request) = ordered.recv().await {
            if line.answer(&request).await.is_break() {
                return;
            }
        }
    };
    // Once either is over, so is the connection.
    tokio::select! {
        () = read => {}
        () = run => {}
    }
}

/// A connection for requests.
struct Line {
    handler: Arc<Handler>,
    sink: Mutex<SplitSink<WebSocketStream<UnixStream>, Message>>,
    /// The requests left without a response, the oldest first.
    silent: Mutex<VecDeque<Value>>,
}

impl Line {
    /// Answer a request. Breaks once the connection is to end.
    async fn answer(&self, request: &Value) -> ControlFlow<()> {
        let id = &request["id"];
        let envelope = |event| json!({"type": "event", "payload": event});
        let mut late = None;
        let mut events = Vec::new();
        let mut answer = (self.handler)(
            request["method"].as_str().unwrap_or(""),
            &request["payload"],
        );
        while let Answer::After(time, then) = answer {
            tokio::time::sleep(time).await;
            answer = *then;
        }
        let response = match answer {
            Answer::Ok(payload) => json!({"type": "response", "id": id, "payload": payload}),
            Answer::Then(payload, then) => {
                events = then.into_iter().map(envelope).collect();
                json!({"type": "response", "id": id, "payload": payload})
            }
            Answer::Silence => {
                self.silent.lock().await.push_back(id.clone());
                return ControlFlow::Continue(());
            }
            Answer::Late(first, payload, then) => {
                let oldest = self.silent.lock().await.pop_front();
                let oldest = oldest.expect("a request left in silence");
                late = Some(json!({"type": "response", "id": oldest, "payload": first}));
                events = then.into_iter().map(envelope).collect();
                json!({"type": "response", "id": id, "payload": payload})
            }
            Answer::HangUp => return ControlFlow::Break(()),
            Answer::After(..) => unreachable!("waited for above"),
            Answer::Refuse(code) => {
                let error = json!({"code": code, "message": "refused by the test"});
                json!({"type": "response", "id": id, "error": error})
            }
        };

        let mut sink = self.sink.lock().await;
        for message in late.into_iter().chain([response]).chain(events) {
            let message = Message::text(message.to_string());
            if sink.send(message).await.is_err() {
                return ControlFlow::Break(());
            }
        }
        ControlFlow::Continue(())
    }
}

async fn play(mut websocket: WebSocketStream<UnixStream>, play: Play) {
    let mut closing = None;
    let (bytes, held) = match play {
        Play::Hold(bytes) => (bytes, true),
        Play::Cut(bytes) => (bytes, false),
        Play::Close(bytes) => {
            closing = Some(CloseFrame {
                code: BLOCK_CLOSED.into(),
                reason: "block closed".into(),
            });
            (bytes, true)
        }
        Play::Take(file, code) => return take(websocket, file, code).await,
        Play::HangUp => return,
    };
    for message in [welcome(), bytes] {
        if !message.is_empty() && websocket.send(Message::binary(message)).await.is_err() {
            return;
        }
    }
    if closing.is_some() && websocket.send(Message::Close(closing)).await.is_err() {
        return;
    }
    // Reading also answers pings.
    while held && matches!(websocket.next().await, Some(Ok(_))) {}
}

async fn take(mut websocket: WebSocketStream<UnixStream>, file: Sender<Vec<u8>>, code: u16) {
    if websocket.send(Message::binary(welcome())).await.is_err() {
        return;
    }
    let mut bytes = Vec::new();
    while let Some(Ok(Message::Binary(part))) = websocket.next().await {
        if part.is_empty() {
            let _ = file.send(bytes);
            let frame = CloseFrame {
                code: code.into(),
                reason: "".into(),
            };
            let _ = websocket.send(Message::Close(Some(frame))).await;
            break;
        }
        bytes.extend(part);
    }
    while matches!(websocket.next().await, Some(Ok(_))) {}
}

fn welcome() -> Vec<u8> {
    [&[STREAM_WELCOME][..], &[0; STREAM_WELCOME_REST]].concat()
}
