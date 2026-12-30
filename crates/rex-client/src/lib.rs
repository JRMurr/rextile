//! Talking to a Rex server.

pub mod apc;
pub mod control;
pub mod cp;
pub mod data;
pub mod event;
pub mod link;
pub mod prompt;
mod ssh;
pub mod steady;
pub mod transport;
pub mod wire;

use anyhow::{Context, Result, bail, ensure};
use tokio_tungstenite::{
    WebSocketStream,
    tungstenite::{
        client::IntoClientRequest,
        http::{HeaderValue, header::SEC_WEBSOCKET_PROTOCOL},
    },
};

use transport::{Endpoint, Transport};

type Socket = WebSocketStream<Transport>;

/// How long one endpoint may take, from connecting to Rex's greeting, before the next is tried.
const ATTEMPT: std::time::Duration = std::time::Duration::from_secs(if cfg!(test) { 1 } else { 5 });
/// The same through `ssh`, which first logs in.
const SSH_ATTEMPT: std::time::Duration = std::time::Duration::from_secs(15);
/// How often a connection pings Rex.
const PING_INTERVAL: std::time::Duration = std::time::Duration::from_secs(2);
/// A connection that hears nothing, not even a pong, for this many pings is lost: over a network, a
/// connection can die without closing. Not counted in time: that also passes while this machine
/// sleeps.
const UNANSWERED: u32 = 3;

/// Pings at [`PING_INTERVAL`] and tells when Rex has gone silent.
struct Heartbeat {
    ping: tokio::time::Interval,
    /// How many pings came due since Rex was last heard.
    due: u32,
}

impl Heartbeat {
    fn new() -> Self {
        let mut ping = tokio::time::interval(PING_INTERVAL);
        ping.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        Self { ping, due: 0 }
    }

    fn heard(&mut self) {
        self.due = 0;
    }

    /// When the next ping is due.
    async fn due(&mut self) {
        self.ping.tick().await;
        self.due += 1;
    }

    fn silent(&self) -> bool {
        // The last to come due is yet to be sent.
        self.due > UNANSWERED
    }
}

/// Where a Rex server listens: the endpoints that reach it, tried in order. One that doesn't
/// parse is kept, to fail when tried.
#[derive(Clone, Debug)]
pub struct Server(Vec<Result<Endpoint, String>>);

impl Server {
    /// From `rex server status`'s endpoint or `$REX_SERVER`.
    pub fn parse(endpoint: &str) -> Self {
        Self::any([endpoint])
    }

    /// Reached at any of `endpoints`, as `hosts.list` gives them, in the order to try them.
    pub fn any<'a>(endpoints: impl IntoIterator<Item = &'a str>) -> Self {
        let mut parsed = Vec::new();
        for endpoint in endpoints {
            match Endpoint::parse(endpoint) {
                Ok(tried) => parsed.extend(tried.into_iter().map(Ok)),
                Err(err) => parsed.push(Err(format!("{err:#}"))),
            }
        }
        Self(parsed)
    }

    /// Whether it is this machine's own.
    pub fn is_here(&self) -> bool {
        self.0.iter().all(|e| matches!(e, Ok(Endpoint::Unix(_))))
    }

    /// Its endpoints as `rex -S` takes them.
    pub fn addresses(&self) -> impl Iterator<Item = String> {
        self.0.iter().flatten().map(Endpoint::to_string)
    }

    /// Open a WebSocket at `path` speaking `protocol` and `greet` over it, at the first endpoint
    /// where both work in time.
    async fn reach<T, F>(
        &self,
        path: &str,
        protocol: &'static str,
        greet: impl Fn(Socket) -> F,
    ) -> Result<T>
    where
        F: Future<Output = Result<T>>,
    {
        let mut failures = Vec::new();
        for endpoint in &self.0 {
            let endpoint = match endpoint {
                Ok(endpoint) => endpoint,
                Err(err) => {
                    failures.push(err.clone());
                    continue;
                }
            };
            let attempt = async { greet(open(endpoint, path, protocol).await?).await };
            let patience = match endpoint {
                Endpoint::Ssh(_) => SSH_ATTEMPT,
                Endpoint::Unix(_) | Endpoint::Tcp { .. } => ATTEMPT,
            };
            match tokio::time::timeout(patience, attempt).await {
                Ok(Ok(reached)) => return Ok(reached),
                Ok(Err(err)) => failures.push(format!("{err:#}")),
                Err(_) => failures.push(format!(
                    "{endpoint} didn't answer in {}s",
                    patience.as_secs()
                )),
            }
        }
        ensure!(!failures.is_empty(), "no endpoints");
        bail!("{}", failures.join("; "))
    }
}

async fn open(endpoint: &Endpoint, path: &str, protocol: &'static str) -> Result<Socket> {
    let stream = endpoint
        .connect()
        .await
        .with_context(|| format!("connecting to {endpoint}"))?;
    let mut request = format!("ws://{}{path}", endpoint.authority()).into_client_request()?;
    request
        .headers_mut()
        .insert(SEC_WEBSOCKET_PROTOCOL, HeaderValue::from_static(protocol));
    let (websocket, _) = tokio_tungstenite::client_async(request, stream)
        .await
        .with_context(|| format!("opening {path} at {endpoint}"))?;
    Ok(websocket)
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use tokio::time::Instant;

    use super::*;

    /// Such as once a laptop leaves its network. The user types into nothing until then.
    #[tokio::test(start_paused = true)]
    async fn a_connection_that_goes_silent_is_soon_lost() {
        const SOON: Duration = Duration::from_secs(8);
        let mut heartbeat = Heartbeat::new();
        heartbeat.due().await;
        // The answer to the ping.
        tokio::time::advance(Duration::from_millis(50)).await;
        heartbeat.heard();
        let last = Instant::now();

        while !heartbeat.silent() {
            heartbeat.due().await;
        }

        assert!(last.elapsed() <= SOON, "{:?}", last.elapsed());
    }

    /// Its answer may be waiting to be read.
    #[tokio::test(start_paused = true)]
    async fn a_connection_outlasts_this_machine_s_sleep() {
        const NIGHT: Duration = Duration::from_secs(8 * 60 * 60);
        let mut heartbeat = Heartbeat::new();
        heartbeat.due().await;

        tokio::time::advance(NIGHT).await;
        heartbeat.due().await;

        assert!(!heartbeat.silent());
    }
}
