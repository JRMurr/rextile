//! A block's session: its labels, and where its tab went.

use std::time::Duration;

use anyhow::Result;
use rex_client::{
    control::{Block, Control},
    event::Event,
};
use rextile_wm::model::{Labels, View};
use serde_json::{Value, json};
use tokio::time::Instant;

/// How long to look for a block that left its session: Rex tells a tab's move as a close, and
/// may do so before the other session has it.
const MOVING_TIME: Duration = Duration::from_secs(1);
const FIRST_LOOK: Duration = Duration::from_millis(50);

/// The session the block's tab is moving to; `None` if none has it in time.
pub async fn arrival(control: &Control, block: &Block) -> Result<Option<String>> {
    let deadline = Instant::now() + MOVING_TIME;
    let mut delay = FIRST_LOOK;
    loop {
        let found = holder(control, block).await?;
        if found.is_some() || Instant::now() + delay > deadline {
            return Ok(found);
        }
        tokio::time::sleep(delay).await;
        delay *= 2;
    }
}

/// Another session holding the block, as once its tab moved there.
async fn holder(control: &Control, block: &Block) -> Result<Option<String>> {
    #[derive(serde::Deserialize)]
    struct Sessions {
        sessions: Vec<Listed>,
    }
    #[derive(serde::Deserialize)]
    struct Listed {
        session_id: String,
    }
    #[derive(serde::Deserialize)]
    struct Attached {
        view: View,
    }

    let listed: Sessions = control.call("session.list", json!({})).await?;
    let others = listed
        .sessions
        .into_iter()
        .filter(|s| s.session_id != block.session);
    // Rex shows a session's view only once attached; the one holding the block stays so.
    for session in others {
        let id = json!({"session_id": session.session_id});
        let attached: Attached = control.call("session.attach", id.clone()).await?;
        if Labels::of(&attached.view, &block.id).is_some() {
            return Ok(Some(session.session_id));
        }
        control.call::<Value>("session.detach", id).await?;
    }
    Ok(None)
}

/// Whether the block's labels may have changed: its session's view moved on.
pub fn relabels(event: &Value, block: &Block) -> bool {
    matches!(Event::of(event), Event::ViewChanged { session, .. } if session == block.session)
}

pub async fn labels(control: &Control, block: &Block) -> Result<Option<Labels>> {
    let view: View = control
        .call("session.view", json!({"session_id": block.session}))
        .await?;
    Ok(Labels::of(&view, &block.id))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn block() -> Block {
        Block {
            session: "session:a".into(),
            id: "block:1".into(),
        }
    }

    fn session_event(session: &str, inner: Value) -> Value {
        json!({"type": "session_event", "payload": {"session_id": session, "event": inner}})
    }

    #[test]
    fn view_changes_reread_labels() {
        let event = session_event(
            "session:a",
            json!({"type": "session_view_changed", "payload": {"revision": 9}}),
        );
        assert!(relabels(&event, &block()));
        assert!(!relabels(&json!({"type": "server_shutdown"}), &block()));
    }
}
