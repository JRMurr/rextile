//! The windows that can be asked to do something in their copy mode: those of `rextile-term`.

use std::collections::BTreeMap;

use anyhow::{Context, Result};
use serde_json::Value;
use tokio::io::{AsyncWriteExt, BufReader, Lines};
use tokio::net::unix::{OwnedReadHalf, OwnedWriteHalf};
use tokio::sync::mpsc;

use super::Daemon;
use rextile_vt::copying::Operation;

const NOT_THERE: &str = "the pane has no copy mode: only rextile-term's windows do, not Ghostty's";

/// Where to send each window's operations, by block.
#[derive(Default)]
pub struct Operated(BTreeMap<String, mpsc::UnboundedSender<Operation>>);

impl Operated {
    /// Take on a block's window, in place of one it had.
    pub fn add(&mut self, block: String) -> mpsc::UnboundedReceiver<Operation> {
        self.0.retain(|_, window| !window.is_closed());
        let (window, asked) = mpsc::unbounded_channel();
        self.0.insert(block, window);
        asked
    }

    pub fn send(&self, block: &str, operation: Operation) -> Result<()> {
        let window = self.0.get(block).context(NOT_THERE)?;
        window.send(operation).context(NOT_THERE)
    }
}

impl Daemon {
    /// Have the focused window do something in its copy mode.
    pub(super) async fn operate(&self, operation: Operation) -> Result<Value> {
        let (_, block) = self.focused_block().await?;
        self.operated.send(&block, operation)?;
        Ok(Value::Null)
    }
}

/// Write each operation to its window, until that leaves.
pub async fn stream(
    mut asked: mpsc::UnboundedReceiver<Operation>,
    mut requests: Lines<BufReader<OwnedReadHalf>>,
    mut window: OwnedWriteHalf,
) -> Result<()> {
    loop {
        let operation = tokio::select! {
            operation = asked.recv() => operation,
            // It has nothing more to ask: this is it hanging up.
            _ = requests.next_line() => None,
        };
        let Some(operation) = operation else {
            return Ok(());
        };
        let line = serde_json::to_string(&operation)? + "\n";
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
        let told: Operation = serde_json::from_str(&line.unwrap().unwrap()).unwrap();
        assert_eq!(told, Operation::Enter);

        drop((asked, _open));
        let gone = async { while ask().await.is_ok() {} };
        timeout(PATIENCE, gone).await.expect("it is forgotten");
    }
}
