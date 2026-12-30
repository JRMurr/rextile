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

const TITLE_CHANGED: &str = "title_changed";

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

/// What an event changes about the title.
#[derive(Debug, PartialEq)]
pub enum Change {
    /// The session's view moved on; labels may have changed.
    Labels,
    /// The program set a title.
    Program(String),
}

pub fn change(event: &Value, block: &Block) -> Option<Change> {
    match Event::of(event) {
        Event::ViewChanged { session, .. } if session == block.session => Some(Change::Labels),
        Event::Block {
            session,
            block: event,
        } if session == block.session => {
            if event.block != block.id || event.name != TITLE_CHANGED {
                return None;
            }
            Some(Change::Program(
                event.payload["title"].as_str()?.to_string(),
            ))
        }
        _ => None,
    }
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

    fn title_changed(block: &str, title: &str) -> Value {
        json!({"type": "block_event", "payload": {
            "block_id": block, "creator_name": "com.superlogical.terminal",
            "name": "title_changed", "payload": {"title": title},
        }})
    }

    #[test]
    fn title_events_for_this_block_change_the_title() {
        let event = session_event("session:a", title_changed("block:1", "vim"));
        assert_eq!(
            change(&event, &block()),
            Some(Change::Program("vim".into()))
        );

        let other_block = session_event("session:a", title_changed("block:2", "vim"));
        assert_eq!(change(&other_block, &block()), None);

        let other_session = session_event("session:b", title_changed("block:1", "vim"));
        assert_eq!(change(&other_session, &block()), None);
    }

    #[test]
    fn view_changes_reread_labels() {
        let event = session_event(
            "session:a",
            json!({"type": "session_view_changed", "payload": {"revision": 9}}),
        );
        assert_eq!(change(&event, &block()), Some(Change::Labels));
        assert_eq!(change(&json!({"type": "server_shutdown"}), &block()), None);
    }
}
