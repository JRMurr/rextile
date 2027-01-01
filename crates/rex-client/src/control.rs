//! The control connection: JSON requests and responses over one WebSocket.

use std::collections::BTreeMap;

use anyhow::{Context, Result, bail};
use futures_util::{SinkExt, StreamExt};
use serde::{Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use tokio::sync::{mpsc, oneshot};
use tokio_tungstenite::tungstenite::Message;

use super::{Heartbeat, Server, Socket};

const PROTOCOL: &str = "rex.control.v1";
const PATH: &str = "/api/control";

/// The newest API revision this client speaks: `session.open_items` needs 59. An older server
/// picks its own.
const API_REVISION: u32 = 59;
const CLIENT_NAME: &str = "rextile";
/// Calls a block's own method by its short name, whichever creator made the block.
const BLOCK_METHOD: &str = "block.method";

/// The method a mark is sent as: any that changes nothing and answers at once.
const MARK_METHOD: &str = "server.status";
/// The type of the event a mark comes back as, which is none of Rex's.
pub(crate) const MARKED: &str = "marked";

type Reply = oneshot::Sender<Result<Value>>;

/// Who waits for the response to a request.
enum Asker {
    Caller(Reply),
    /// A mark, to come back among the events.
    Mark(u64),
}

impl Asker {
    fn fail(self) {
        if let Self::Caller(reply) = self {
            let _ = reply.send(Err(Lost.into()));
        }
    }
}

/// What a client connects as.
#[derive(Clone, Copy, Debug)]
pub enum Role {
    /// Stands for the user: Rex sends it what its actions ask, and `rex open` where no other
    /// client owns the block. One per user and machine, or each shows the same question.
    App,
    Other,
}

impl Role {
    /// The `kind` of a hello.
    fn kind(self) -> &'static str {
        match self {
            Role::App => "app",
            Role::Other => "other",
        }
    }
}

/// Server events, each `{type, payload}`. Ends when the connection closes.
pub type Events = mpsc::UnboundedReceiver<Value>;

/// A block, by its session.
#[derive(Clone, Debug)]
pub struct Block {
    pub session: String,
    pub id: String,
}

/// Calls methods on a Rex server. Cheap to clone; all clones share one connection.
#[derive(Clone)]
pub struct Control {
    requests: mpsc::Sender<(String, Value, Asker)>,
}

impl Control {
    /// Connect, and also receive the events the connection's attachments start.
    pub async fn subscribe(server: &Server, role: Role) -> Result<(Self, Events)> {
        let (sender, events) = mpsc::unbounded_channel();
        let control = Self::open(server, role, Some(sender)).await?;
        Ok((control, events))
    }

    async fn open(
        server: &Server,
        role: Role,
        events: Option<mpsc::UnboundedSender<Value>>,
    ) -> Result<Self> {
        let greet = |websocket| greet(websocket, role);
        let mut websocket = server.reach(PATH, PROTOCOL, greet).await?;

        let (requests, mut pending_requests) = mpsc::channel::<(String, Value, Asker)>(16);
        tokio::spawn(async move {
            // In order, for the calls to fail in the same one each time.
            let mut pending: BTreeMap<String, Asker> = BTreeMap::new();
            let mut next_id = 0u64;
            let mut heartbeat = Heartbeat::new();
            loop {
                tokio::select! {
                    () = heartbeat.due() => {
                        if heartbeat.silent() {
                            break;
                        }
                        if websocket.send(Message::Ping(Default::default())).await.is_err() {
                            break;
                        }
                    }
                    request = pending_requests.recv() => {
                        let Some((method, payload, asker)) = request else { break };
                        next_id += 1;
                        let id = next_id.to_string();
                        let message = json!({"type": "request", "id": id, "method": method, "payload": payload});
                        if websocket.send(Message::text(message.to_string())).await.is_err() {
                            asker.fail();
                            break;
                        }
                        pending.insert(id, asker);
                    }
                    message = websocket.next() => {
                        let Some(Ok(message)) = message else { break };
                        heartbeat.heard();
                        let Message::Text(text) = message else { continue };
                        let Ok(mut response) = serde_json::from_str::<Value>(&text) else { continue };
                        if response["type"] == "event" {
                            if let Some(events) = &events {
                                let _ = events.send(response["payload"].take());
                            }
                            continue;
                        }
                        if response["type"] != "response" {
                            continue;
                        }

                        let Some(asker) = response["id"].as_str().and_then(|id| pending.remove(id)) else { continue };
                        match (asker, &events) {
                            (Asker::Caller(reply), _) => drop(reply.send(result(response))),
                            (Asker::Mark(mark), Some(events)) => {
                                let _ = events.send(json!({"type": MARKED, "payload": {"mark": mark}}));
                            }
                            (Asker::Mark(_), None) => {}
                        }
                    }
                }
            }

            for (_, asker) in pending {
                asker.fail();
            }
        });

        Ok(Self { requests })
    }

    pub async fn call<T: DeserializeOwned>(
        &self,
        method: &str,
        payload: impl Serialize,
    ) -> Result<T> {
        let payload = serde_json::to_value(payload)?;
        self.send(method, payload).await?.await
    }

    /// The same, but give the response to wait for once the request is sent: before any that
    /// follows.
    pub async fn send<T: DeserializeOwned>(
        &self,
        method: &str,
        payload: Value,
    ) -> Result<impl Future<Output = Result<T>> + use<T>> {
        let (reply, response) = oneshot::channel();
        let method = method.to_string();
        self.requests
            .send((method.clone(), payload, Asker::Caller(reply)))
            .await
            .map_err(|_| Lost)?;

        Ok(async move {
            let value = response.await.map_err(|_| Lost)??;
            serde_json::from_value(value).with_context(|| format!("reading {method} result"))
        })
    }

    /// Have an [`Event::Marked`] come among the events, after every one that Rex sent before it
    /// took this. None comes if the connection drops first.
    ///
    /// [`Event::Marked`]: crate::event::Event::Marked
    pub async fn mark(&self, mark: u64) -> Result<()> {
        let request = (MARK_METHOD.to_string(), json!({}), Asker::Mark(mark));
        Ok(self.requests.send(request).await.map_err(|_| Lost)?)
    }

    /// Call one of a terminal block's own methods, such as `write`.
    pub async fn terminal<T: DeserializeOwned>(
        &self,
        block: &Block,
        method: &str,
        args: impl Serialize,
    ) -> Result<T> {
        let payload = json!({
            "session_id": block.session,
            "block_id": block.id,
            "method": method,
            "args": args,
        });
        self.call(BLOCK_METHOD, payload).await
    }

    /// Size a block to these columns and rows. `cell` is the width and height of one in pixels, if
    /// known: blocks that draw pictures go by it.
    pub async fn resize(
        &self,
        block: &Block,
        (columns, rows): (u16, u16),
        cell: Option<(u32, u32)>,
    ) -> Result<()> {
        let mut size = json!({"columns": columns, "rows": rows});
        if let Some((width, height)) = cell {
            size["cell_width_px"] = json!(width);
            size["cell_height_px"] = json!(height);
        }
        self.terminal::<Value>(block, "resize", size).await?;
        Ok(())
    }
}

/// Say hello and wait for the welcome.
async fn greet(mut websocket: Socket, role: Role) -> Result<Socket> {
    let hello = json!({
        "type": "hello",
        "api_revision": API_REVISION,
        "client": {"kind": role.kind(), "name": CLIENT_NAME},
    });
    websocket.send(Message::text(hello.to_string())).await?;
    let welcome: Value = match websocket
        .next()
        .await
        .context("control closed before welcome")??
    {
        Message::Text(text) => serde_json::from_str(&text)?,
        other => bail!("expected a welcome, got {other:?}"),
    };
    if welcome["type"] != "welcome" {
        bail!("expected a welcome, got {}", welcome["type"]);
    }
    Ok(websocket)
}

/// The connection closed: the call may or may not have run.
#[derive(Debug)]
pub struct Lost;

impl std::fmt::Display for Lost {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "control connection closed")
    }
}

impl std::error::Error for Lost {}

/// Whether `err` came from the connection closing, rather than from the server or the caller.
pub fn lost(err: &anyhow::Error) -> bool {
    err.downcast_ref::<Lost>().is_some()
}

/// `result`, unless it failed only because the connection closed: a reconnect follows, and the
/// caller redoes what it needs then.
pub fn unless_lost(result: Result<()>) -> Result<()> {
    match result {
        Err(err) if lost(&err) => Ok(()),
        other => other,
    }
}

/// An error the server answered a request with.
#[derive(Debug)]
pub struct Refusal {
    pub code: String,
    pub message: String,
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}

impl std::error::Error for Refusal {}

/// Whether `err` is the server refusing with `code`, such as `session_not_found`.
pub fn refused(err: &anyhow::Error, code: &str) -> bool {
    err.downcast_ref::<Refusal>()
        .is_some_and(|r| r.code == code)
}

fn result(response: Value) -> Result<Value> {
    if let Some(error) = response.get("error") {
        return Err(Refusal {
            code: error["code"].as_str().unwrap_or("error").to_string(),
            message: error["message"].as_str().unwrap_or("").to_string(),
        }
        .into());
    }
    Ok(response.get("payload").cloned().unwrap_or(Value::Null))
}
