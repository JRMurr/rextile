//! Rex's key bindings after a leader key: the daemon gives them to a window, whose next keys go by
//! them. The window manager's binds are off as long as the window holds [`wait`].

use anyhow::{Context, Result};
use rextile_wm::wm::{self, Binds};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::io::AsyncWriteExt;
use tokio::sync::oneshot;

use crate::{self as ipc, Reply, Request};

/// What `client.keymap` has for a key, or for several in a row.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct Binding {
    pub keys: Vec<String>,
    pub action: String,
    #[serde(default)]
    pub args: Value,
    /// Where it applies only in a mode, that one's name.
    pub mode: Option<String>,
}

/// The binding whose keys were pressed.
#[derive(Debug, Deserialize, PartialEq, Serialize)]
pub struct Chosen {
    pub action: String,
    pub args: Value,
    /// The last key, as `client.key` takes it.
    pub key: Value,
    /// The keys before it.
    pub prefix: Vec<String>,
}

/// Have the window manager's binds off until the user chose, or `chosen` is dropped, or the daemon
/// ends it. Fails if what was chosen does.
pub async fn wait(block: String, chosen: oneshot::Receiver<Chosen>) -> Result<()> {
    let (mut answers, mut daemon) = ipc::open(&Request::Wait(block)).await?;
    let answer = tokio::select! {
        answer = answers.next_line() => answer,
        chosen = chosen => {
            let Ok(chosen) = chosen else {
                return Ok(());
            };
            let line = serde_json::to_string(&chosen)? + "\n";
            // If the daemon is gone, so is its answer.
            let _ = daemon.write_all(line.as_bytes()).await;
            answers.next_line().await
        }
    };

    let Ok(Some(answer)) = answer else {
        // It can't turn them on anymore.
        let wm = wm::find()?;
        if wm.binds().await? == Binds::Off {
            wm.set_binds(Binds::On).await?;
        }
        return Err(anyhow::anyhow!("the daemon is gone"));
    };
    match serde_json::from_str(&answer).context("the daemon's answer")? {
        Reply::Ok(_) => Ok(()),
        Reply::Error(why) => Err(anyhow::Error::msg(why)),
    }
}
