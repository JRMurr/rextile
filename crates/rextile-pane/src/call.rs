//! What Rex asks this client to do for a program, such as with `rex open`.

use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};

use crate::ipc::Open;
use rex_client::control::Control;
use rex_client::event::Event;

/// What `rex open` asks of a client.
const OPEN_URL: &str = "client.url.open";
/// `rex -S` disregards the pane it runs in.
const NO_BLOCK: &str = "Rex didn't say which pane asked; in a pane, run rex without -S";
const REFUSED: &str = "refused";

#[derive(Debug, PartialEq)]
pub struct Call {
    id: String,
    pub action: String,
    pub args: Value,
    /// The program's block, if it named one.
    block: Option<String>,
}

impl Call {
    pub fn of(event: &Event) -> Option<Self> {
        let Event::Perform {
            call_id,
            action,
            args,
            block,
        } = *event
        else {
            return None;
        };
        Some(Self {
            id: call_id.into(),
            action: action.into(),
            args: args.clone(),
            block: block.map(String::from),
        })
    }

    /// Whether it asks to open a link or file.
    pub fn opens(&self) -> bool {
        self.action == OPEN_URL
    }

    /// The link or file to open, for the program in `block`, by default the one it names.
    pub fn open(&self, block: Option<&str>) -> Result<Open> {
        ensure!(self.opens(), "rextile has no {}", self.action);
        let block = block.or(self.block.as_deref());
        Ok(Open {
            block: block.context(NO_BLOCK)?.into(),
            url: self.args["url"].as_str().context("no url")?.into(),
            back: serde_json::from_value(self.args["forward"].clone())?,
        })
    }

    /// Tell Rex how it went: the program waits for that.
    pub async fn reply(self, control: &Control, done: Result<()>) {
        let reply = match done {
            Ok(()) => json!({"call_id": self.id, "result": null}),
            Err(err) => json!({
                "call_id": self.id,
                "error": {"code": REFUSED, "message": format!("{err:#}")},
            }),
        };
        // Without a connection, nobody waits for it anymore.
        let _ = control.call::<Value>("client.reply", reply).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_program_can_ask_to_open_a_link() {
        let event = json!({"type": "client_perform_requested", "payload": {
            "call_id": "7", "action": "client.url.open", "origin": "cli",
            "args": {"url": "https://example.com"}, "block_id": "block:1",
        }});
        let call = Call::of(&Event::of(&event)).unwrap();
        let open = |block: &str| Open {
            block: block.into(),
            url: "https://example.com".into(),
            back: None,
        };
        assert_eq!(call.open(None).unwrap(), open("block:1"));
        assert_eq!(call.open(Some("block:2")).unwrap(), open("block:2"));
        assert_eq!(
            Call::of(&Event::of(&json!({"type": "server_shutdown"}))),
            None
        );
    }
}
