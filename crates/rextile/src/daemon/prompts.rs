//! The questions Rex's actions ask the user, from when Rex sends one until it is answered, in a
//! window of its own, or no longer wanted.

use std::collections::BTreeMap;
use std::time::Duration;

use serde_json::{Value, json};
use tokio::io::{BufReader, Lines};
use tokio::net::unix::{OwnedReadHalf, OwnedWriteHalf};
use tokio::sync::oneshot;
use tokio::time::Instant;

use super::serve::answer;
use crate::prompt::Question;
use rex_client::control::{Control, lost};
use rex_client::prompt::Answer;

const NOT_SUPPORTED: &str = "not_supported";

/// A question for one window to ask.
pub struct Asked {
    question: Question,
    reply: Reply,
    /// Resolves once the answer is no longer wanted.
    over: oneshot::Receiver<()>,
}

/// Where the answer goes.
pub struct Reply {
    pub control: Control,
    pub call_id: String,
}

struct Held {
    host: String,
    at: Instant,
    /// Until a window takes it.
    asked: Option<Asked>,
    /// Dropped when the question is.
    wanted: oneshot::Sender<()>,
}

/// By the key a window asks for one with.
#[derive(Default)]
pub struct Prompts(BTreeMap<String, Held>);

fn key(host: &str, call_id: &str) -> String {
    format!("{host}/{call_id}")
}

impl Prompts {
    /// Hold a question for a window to take. Gives its key.
    pub fn hold(&mut self, host: &str, question: Question, reply: Reply) -> String {
        // Those answered.
        self.0.retain(|_, held| !held.wanted.is_closed());

        let key = key(host, &reply.call_id);
        let (wanted, over) = oneshot::channel();
        let held = Held {
            host: host.into(),
            at: Instant::now(),
            asked: Some(Asked {
                question,
                reply,
                over,
            }),
            wanted,
        };
        self.0.insert(key.clone(), held);
        key
    }

    pub fn take(&mut self, key: &str) -> Option<Asked> {
        self.0.get_mut(key)?.asked.take()
    }

    /// Drop a question that ended, and let its window go.
    pub fn end(&mut self, host: &str, call_id: &str) {
        self.0.remove(&key(host, call_id));
    }

    /// Drop a host's questions: they ended with the connection.
    pub fn forget(&mut self, host: &str) {
        self.0.retain(|_, held| held.host != host);
    }

    /// Drop the questions no window took within `timeout`. Gives where to say so.
    pub fn untaken(&mut self, timeout: Duration) -> Vec<Reply> {
        let late = |held: &Held| held.asked.is_some() && held.at.elapsed() >= timeout;
        let late = self.0.extract_if(.., |_, held| late(held));
        late.filter_map(|(_, held)| Some(held.asked?.reply))
            .collect()
    }
}

impl Asked {
    /// Hand it to its window, and the answer to Rex. A window that leaves without one cancels.
    pub async fn ask(self, mut lines: Lines<BufReader<OwnedReadHalf>>, mut window: OwnedWriteHalf) {
        let Self {
            question,
            reply,
            over,
        } = self;
        let answered = async {
            answer(&mut window, Ok(json!(question))).await.ok()?;
            let line = lines.next_line().await.ok()??;
            serde_json::from_str::<Answer>(&line).ok()
        };
        let answered = tokio::select! {
            answered = answered => answered,
            _ = over => return,
        };

        let result = match answered {
            Some(answer) => json!(answer),
            None => json!({"cancelled": true}),
        };
        reply.send("result", result).await;
    }
}

impl Reply {
    /// Say that this client can't ask it: Rex goes by the others, if any.
    pub async fn decline(self, why: String) {
        eprintln!("rextile: can't ask an action's question: {why}");
        let error = json!({"code": NOT_SUPPORTED, "message": why});
        self.send("error", error).await;
    }

    async fn send(self, field: &str, value: Value) {
        let reply = json!({"call_id": self.call_id, field: value});
        match self.control.call::<Value>("client.reply", reply).await {
            Err(err) if !lost(&err) => eprintln!("rextile: answering an action: {err:#}"),
            _ => {}
        }
    }
}
