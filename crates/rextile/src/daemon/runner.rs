//! A host's connection for actions and keys, apart from the one for all else: Rex runs these and
//! what changes the layout one at a time on each connection, and an action can take long.

use anyhow::Result;
use serde_json::{Value, json};
use tokio::sync::{Mutex, mpsc};
use tokio::task::JoinSet;

use super::reader::{News, Told};
use rex_client::Server;
use rex_client::control::{Control, Role};
use rex_client::event::Event;

/// Connects once there is something to run, and again after the connection closed.
pub struct Runner {
    /// The host's key.
    host: String,
    server: Server,
    told: Told,
    open: Mutex<Option<Open>>,
}

struct Open {
    control: Control,
    /// Tells the daemon what Rex asks on this connection, until this is dropped.
    _asks: JoinSet<()>,
}

impl Runner {
    pub fn new(host: String, server: Server, told: Told) -> Self {
        Self {
            host,
            server,
            told,
            open: Mutex::new(None),
        }
    }

    /// Run `client.action` or `client.key`.
    pub async fn run(&self, method: &str, args: Value) -> Result<Value> {
        let control = self.control().await?;
        control.call(method, args).await
    }

    async fn control(&self) -> Result<Control> {
        let mut open = self.open.lock().await;
        if let Some(open) = open.as_ref().filter(|open| !open.control.is_closed()) {
            return Ok(open.control.clone());
        }

        // Not as the app: questions go to all of those, and the daemon's other connection is one.
        let (control, events) = Control::subscribe(&self.server, Role::Other).await?;
        // Rex runs nothing on a session that the connection isn't attached to.
        let scope = json!({"event_scope": "session"});
        control.call::<Value>("session.attach_all", scope).await?;

        let mut asks = JoinSet::new();
        asks.spawn(tell(
            self.host.clone(),
            control.clone(),
            events,
            self.told.clone(),
        ));
        *open = Some(Open {
            control: control.clone(),
            _asks: asks,
        });
        Ok(control)
    }
}

/// Tell the daemon what Rex asks. All else comes on its other connection too.
async fn tell(
    host: String,
    control: Control,
    mut events: mpsc::UnboundedReceiver<Value>,
    told: Told,
) {
    while let Some(event) = events.recv().await {
        if !matches!(
            Event::of(&event),
            Event::Call { .. } | Event::Perform { .. }
        ) {
            continue;
        }
        if told
            .send((host.clone(), News::Asks(control.clone(), event)))
            .is_err()
        {
            return;
        }
    }
}
