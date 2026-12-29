//! The windows that can be asked to do something: those of `rextile-term`.

use std::collections::BTreeMap;

use anyhow::{Context, Result};
use serde_json::Value;
use tokio::io::{AsyncWriteExt, BufReader, Lines};
use tokio::net::unix::{OwnedReadHalf, OwnedWriteHalf};
use tokio::sync::mpsc;

use super::Daemon;
use rextile_pane::operate::Task;
use rextile_vt::copying::Operation;

const NOT_THERE: &str = "only rextile-term's windows can do this, not Ghostty's";

/// Where to send each window's tasks, by block.
#[derive(Default)]
pub struct Operated(BTreeMap<String, mpsc::UnboundedSender<Task>>);

impl Operated {
    /// Take on a block's window, in place of one it had.
    pub fn add(&mut self, block: String) -> mpsc::UnboundedReceiver<Task> {
        self.0.retain(|_, window| !window.is_closed());
        let (window, asked) = mpsc::unbounded_channel();
        self.0.insert(block, window);
        asked
    }

    pub fn send(&self, block: &str, task: Task) -> Result<()> {
        self.window(block)?.send(task).ok().context(NOT_THERE)
    }

    pub fn window(&self, block: &str) -> Result<mpsc::UnboundedSender<Task>> {
        let window = self.0.get(block).filter(|window| !window.is_closed());
        window.cloned().context(NOT_THERE)
    }
}

impl Daemon {
    /// Have the focused window do something in its copy mode.
    pub(super) async fn operate(&self, operation: Operation) -> Result<Value> {
        let (_, block) = self.focused_block().await?;
        self.operated.send(&block, Task::Copying(operation))?;
        Ok(Value::Null)
    }
}

/// Write each task to its window, until that leaves.
pub async fn stream(
    mut asked: mpsc::UnboundedReceiver<Task>,
    mut requests: Lines<BufReader<OwnedReadHalf>>,
    mut window: OwnedWriteHalf,
) -> Result<()> {
    loop {
        let task = tokio::select! {
            task = asked.recv() => task,
            // It has nothing more to ask: this is it hanging up.
            _ = requests.next_line() => None,
        };
        let Some(task) = task else {
            return Ok(());
        };
        let line = serde_json::to_string(&task)? + "\n";
        window.write_all(line.as_bytes()).await?;
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use tokio::time::timeout;

    use crate::daemon::rig::{BLOCK, Rig, SESSION, one_session};
    use crate::model::block_class;
    use crate::testing::PATIENCE;
    use rextile_pane::ipc::{Request, open, send};

    use super::*;

    #[tokio::test]
    async fn the_focused_window_is_told_unless_it_is_ghostty_s() {
        let rig = Rig::start("operate", one_session).await;
        rig.until(|listing| listing.contains(SESSION)).await;
        rig.wm.focus(Some(&block_class(BLOCK)));
        let ask = || async { send(&Request::CopyMode(Operation::Enter)).await };
        let refused = ask().await.unwrap_err().to_string();
        assert!(refused.contains("rextile-term"), "{refused}");

        let (mut asked, _open) = open(&Request::Operations(BLOCK.into())).await.unwrap();
        while ask().await.is_err() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let line = timeout(PATIENCE, asked.next_line()).await.unwrap();
        let told: Task = serde_json::from_str(&line.unwrap().unwrap()).unwrap();
        assert_eq!(told, Task::Copying(Operation::Enter));

        drop((asked, _open));
        let gone = async { while ask().await.is_ok() {} };
        timeout(PATIENCE, gone).await.expect("it is forgotten");
    }
}
