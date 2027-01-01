//! What a Rex server tells its clients unasked, read from its JSON once, here.

use serde_json::Value;

use crate::control::MARKED;

/// One of a server's events, as far as rextile reads them.
#[derive(Debug, PartialEq)]
pub enum Event<'a> {
    /// The server's list of hosts changed.
    HostsChanged,
    SessionCreated(&'a str),
    SessionDestroyed(&'a str),
    /// A session's tabs, splits or labels changed, as of `revision`.
    ViewChanged {
        session: &'a str,
        revision: u64,
    },
    /// A program in a block did something.
    Block {
        session: &'a str,
        block: BlockEvent<'a>,
    },
    /// A program asks this client to act, such as with `rex open`.
    Perform {
        call_id: &'a str,
        action: &'a str,
        args: &'a Value,
        /// The program's block, if it named one.
        block: Option<&'a str>,
    },
    /// An action this client runs needs a call made on another server.
    Call {
        call_id: &'a str,
        /// As this client named it to `client.action`.
        server: &'a str,
        method: &'a str,
        args: &'a Value,
    },
    /// An action asks the user something: a [`crate::prompt::Prompt`], or one of a later Rex.
    Asked {
        call_id: &'a str,
        action: &'a str,
        prompt: &'a Value,
    },
    /// A question asked needs no answer anymore, by its call.
    AskedNoMore(&'a str),
    /// Not Rex's: a [`crate::control::Control::mark`] came back. Every event that Rex sent before
    /// it took the mark came before this.
    Marked(u64),
    Other,
}

/// What a program in a block did.
#[derive(Debug, PartialEq)]
pub struct BlockEvent<'a> {
    pub block: &'a str,
    /// Such as `title_changed`.
    pub name: &'a str,
    pub payload: &'a Value,
    /// The whole event, as Rex sent it.
    pub raw: &'a Value,
}

impl<'a> Event<'a> {
    pub fn of(event: &'a Value) -> Self {
        Self::read(event).unwrap_or(Event::Other)
    }

    fn read(event: &'a Value) -> Option<Self> {
        let payload = &event["payload"];
        let read = match event["type"].as_str()? {
            "hosts_changed" => Event::HostsChanged,
            "session_created" => Event::SessionCreated(payload["session"]["session_id"].as_str()?),
            "session_destroyed" => Event::SessionDestroyed(payload["session_id"].as_str()?),
            "session_event" => {
                Self::in_session(payload["session_id"].as_str()?, &payload["event"])?
            }
            "client_perform_requested" => Event::Perform {
                call_id: payload["call_id"].as_str()?,
                action: payload["action"].as_str()?,
                args: &payload["args"],
                block: payload["block_id"].as_str(),
            },
            "client_call_requested" => Event::Call {
                call_id: payload["call_id"].as_str()?,
                server: payload["server"].as_str()?,
                method: payload["method"].as_str()?,
                args: &payload["args"],
            },
            "client_prompt_requested" => Event::Asked {
                call_id: payload["call_id"].as_str()?,
                action: payload["action"].as_str().unwrap_or_default(),
                prompt: &payload["prompt"],
            },
            "client_prompt_ended" => Event::AskedNoMore(payload["call_id"].as_str()?),
            MARKED => Event::Marked(payload["mark"].as_u64()?),
            _ => return None,
        };
        Some(read)
    }

    fn in_session(session: &'a str, event: &'a Value) -> Option<Self> {
        let payload = &event["payload"];
        let read = match event["type"].as_str()? {
            "session_view_changed" => Event::ViewChanged {
                session,
                // Without one, it's taken as newer than any held.
                revision: payload["revision"].as_u64().unwrap_or(u64::MAX),
            },
            "block_event" => Event::Block {
                session,
                block: BlockEvent {
                    block: payload["block_id"].as_str()?,
                    name: payload["name"].as_str()?,
                    payload: &payload["payload"],
                    raw: payload,
                },
            },
            _ => return None,
        };
        Some(read)
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    const SESSION: &str = "session:1";

    #[test]
    fn a_view_change_names_its_session_and_revision() {
        let event = json!({"type": "session_event", "payload": {
            "session_id": SESSION,
            "event": {"type": "session_view_changed", "payload": {"revision": 7}},
        }});
        let read = Event::of(&event);
        assert_eq!(
            read,
            Event::ViewChanged {
                session: SESSION,
                revision: 7
            }
        );
    }

    #[test]
    fn a_view_change_without_a_revision_is_newer_than_any() {
        let event = json!({"type": "session_event", "payload": {
            "session_id": SESSION,
            "event": {"type": "session_view_changed", "payload": {}},
        }});
        let read = Event::of(&event);
        assert_eq!(
            read,
            Event::ViewChanged {
                session: SESSION,
                revision: u64::MAX
            }
        );
    }

    #[test]
    fn a_block_event_carries_its_program_s_payload() {
        let inner =
            json!({"block_id": "block:1", "name": "title_changed", "payload": {"title": "vim"}});
        let event = json!({"type": "session_event", "payload": {
            "session_id": SESSION,
            "event": {"type": "block_event", "payload": inner},
        }});
        let Event::Block { session, block } = Event::of(&event) else {
            panic!("not a block event");
        };
        assert_eq!(session, SESSION);
        assert_eq!((block.block, block.name), ("block:1", "title_changed"));
        assert_eq!(block.payload["title"], "vim");
        assert_eq!(block.raw, &inner);
    }

    #[test]
    fn sessions_come_and_go_by_id() {
        let created =
            json!({"type": "session_created", "payload": {"session": {"session_id": SESSION}}});
        let destroyed = json!({"type": "session_destroyed", "payload": {"session_id": SESSION}});
        assert_eq!(Event::of(&created), Event::SessionCreated(SESSION));
        assert_eq!(Event::of(&destroyed), Event::SessionDestroyed(SESSION));
    }

    #[test]
    fn a_perform_request_names_its_call() {
        let event = json!({"type": "client_perform_requested", "payload": {
            "call_id": "call:1", "action": "client.url.open", "args": {"url": "https://example.com"},
            "block_id": "block:1",
        }});
        let Event::Perform {
            call_id,
            action,
            args,
            block,
        } = Event::of(&event)
        else {
            panic!("not a perform request");
        };
        assert_eq!((call_id, action), ("call:1", "client.url.open"));
        assert_eq!(args["url"], "https://example.com");
        assert_eq!(block, Some("block:1"));
    }

    #[test]
    fn what_is_missing_or_unknown_is_other() {
        let events = [
            json!({"type": "session_created", "payload": {}}),
            json!({"type": "session_event", "payload": {"session_id": SESSION, "event": {"type": "layer_moved"}}}),
            json!({"type": "something_new"}),
            json!(null),
        ];
        for event in &events {
            assert_eq!(Event::of(event), Event::Other, "{event}");
        }
    }

    #[test]
    fn hosts_changed_reads_without_a_payload() {
        assert_eq!(
            Event::of(&json!({"type": "hosts_changed"})),
            Event::HostsChanged
        );
    }
}
