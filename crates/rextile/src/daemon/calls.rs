//! Calls that an action of the configured server's file makes on the user's other servers: Rex
//! has its client make them.

use anyhow::{Context, Result, ensure};
use rex_client::control::{Control, Refusal};
use serde_json::{Value, json};

use super::Daemon;
use crate::model::LOCAL;

const REFUSED: &str = "refused";
const INTERNAL: &str = "internal";

/// A call to make on the server keyed `server`.
pub(super) struct CallOn<'a> {
    pub call_id: &'a str,
    pub server: &'a str,
    pub method: &'a str,
    pub args: &'a Value,
}

impl Daemon {
    /// The servers that an action of the configured one can call, as `client.action` takes them.
    pub(super) fn servers(&self) -> Vec<Value> {
        let hosts = self.hosts.hosts.iter();
        let others = hosts.filter(|(key, host)| {
            *key != LOCAL && host.control.is_some() && !self.hosts.is_local(key)
        });
        others
            .map(|(key, _)| json!({"name": self.name(key), "id": key}))
            .collect()
    }

    /// Makes a call that `host` asks for, and gives it the outcome, apart from the daemon.
    pub(super) fn call_on(&self, host: &str, asker: Control, request: CallOn) {
        let CallOn {
            call_id,
            server,
            method,
            args,
        } = request;
        let call_id = call_id.to_string();
        let method = method.to_string();
        let args = match args {
            Value::Null => json!({}),
            args => args.clone(),
        };
        let other = self.callee(host, server);
        tokio::spawn(async move {
            let done = match other {
                Ok(other) => other
                    .call::<Value>(&method, args)
                    .await
                    .map_err(|err| failure(&err, INTERNAL)),
                Err(err) => Err(failure(&err, REFUSED)),
            };
            let reply = match done {
                Ok(result) => json!({"call_id": call_id, "result": result}),
                Err(error) => json!({"call_id": call_id, "error": error}),
            };
            // Without a connection, nobody waits for it anymore.
            let _ = asker.call::<Value>("client.reply", reply).await;
        });
    }

    /// Only the configured server's actions are given others to call: any host could otherwise run
    /// programs on all of them.
    fn callee(&self, host: &str, server: &str) -> Result<Control> {
        ensure!(
            host == LOCAL,
            "rextile makes calls for the configured server only"
        );
        let away = || format!("{} is away", self.name(server));
        Ok(self.rex(server).with_context(away)?.clone())
    }
}

/// Why a call failed, as `client.reply` takes it: in the server's words, if it answered.
fn failure(err: &anyhow::Error, code: &str) -> Value {
    match err.downcast_ref::<Refusal>() {
        Some(Refusal { code, message }) => json!({"code": code, "message": message}),
        None => json!({"code": code, "message": format!("{err:#}")}),
    }
}
