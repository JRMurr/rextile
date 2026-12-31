//! Ports of other machines, forwarded to this one by `rex forward open` processes.

use std::collections::BTreeMap;
use std::process::Stdio;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, BufReader};
use tokio::process::{Child, Command};
use tokio::sync::{Notify, oneshot};
use tokio::time::{sleep, timeout};

use super::open::Bind;
use rex_client::control::{Block, Control, lost};
use rextile_ipc::Listener;

const START_TIMEOUT: Duration = Duration::from_secs(8);
/// How often to look whether a sign-in is over.
const CHECK_INTERVAL: Duration = Duration::from_secs(3);
/// How long Rex may take to close a forward's tunnel.
const STOP_TIMEOUT: Duration = Duration::from_secs(5);

/// How to reach a program's port through Rex.
#[derive(Clone, Debug)]
pub struct Route {
    /// The host the program runs on, by key.
    pub host: String,
    /// That host's addresses, in the order to try.
    pub endpoints: Vec<String>,
    /// The session on it that holds the tunnel.
    pub session: String,
    pub listener: Listener,
}

/// Until when to keep a forward.
pub enum Until {
    /// Asked to stop.
    Stopped,
    /// Or the block's programs stop listening, as once signed in.
    Unused(Control, Block),
}

struct Held {
    route: Route,
    local: u16,
    /// Dropped to stop it.
    _stop: oneshot::Sender<()>,
}

/// The running forwards.
#[derive(Clone)]
pub struct Forwards {
    rex: String,
    held: Arc<Mutex<BTreeMap<u16, Held>>>,
    altered: Arc<Notify>,
}

impl Forwards {
    /// Run by the `rex` command.
    pub fn new(rex: String) -> Self {
        Self {
            rex,
            held: Arc::default(),
            altered: Arc::default(),
        }
    }

    /// Forward a port here, unless that's done already. Returns this machine's port.
    pub async fn open(&self, route: Route, bind: Bind, until: Until) -> Result<u16> {
        if let Some(local) = self.reusable(&route, bind) {
            return Ok(local);
        }

        let (local, child) = self.start(&route, bind).await?;
        let (stop, stopped) = oneshot::channel();
        let port = route.listener.port;
        self.held().insert(
            local,
            Held {
                route,
                local,
                _stop: stop,
            },
        );
        self.altered.notify_one();

        let forwards = self.clone();
        tokio::spawn(async move {
            run(child, stopped, until, port).await;
            if forwards.held().remove(&local).is_some() {
                forwards.altered.notify_one();
            }
        });
        Ok(local)
    }

    /// Returns once a forward starts or ends.
    pub async fn changed(&self) {
        self.altered.notified().await;
    }

    /// Each forward's port here, and its route.
    pub fn list(&self) -> Vec<(u16, Route)> {
        let held = self.held();
        held.values().map(|h| (h.local, h.route.clone())).collect()
    }

    /// Stop the forward to this machine's `local` port.
    pub fn stop(&self, local: u16) -> Result<()> {
        // Its task stops it once the sender is gone.
        self.held()
            .remove(&local)
            .with_context(|| format!("no forward to port {local}"))?;
        self.altered.notify_one();
        Ok(())
    }

    fn held(&self) -> MutexGuard<'_, BTreeMap<u16, Held>> {
        self.held.lock().expect("no panic while held")
    }

    fn reusable(&self, route: &Route, bind: Bind) -> Option<u16> {
        self.held()
            .values()
            .find(|h| h.route.host == route.host && h.route.listener.port == route.listener.port)
            .map(|h| h.local)
            .filter(|local| match bind {
                Bind::Exactly(port) => *local == port,
                Bind::Preferably(_) => true,
            })
    }

    async fn start(&self, route: &Route, bind: Bind) -> Result<(u16, Child)> {
        const ANY: u16 = 0;
        let ports = match bind {
            Bind::Exactly(port) => vec![port],
            Bind::Preferably(port) => vec![port, ANY],
        };

        let mut failure = anyhow::anyhow!("no address for the pane's host");
        for port in ports {
            for endpoint in &route.endpoints {
                match self.spawn(route, endpoint, port).await {
                    Ok(started) => return Ok(started),
                    Err(err) => failure = err,
                }
            }
        }
        Err(failure)
    }

    async fn spawn(&self, route: &Route, endpoint: &str, port: u16) -> Result<(u16, Child)> {
        let mut child = Command::new(&self.rex)
            .args(["-S", endpoint, "--autostart=false", "forward", "open"])
            .args(["--url-only", "--session", &route.session])
            .args(["--port", &port.to_string(), &target(&route.listener)])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .with_context(|| format!("running {}", self.rex))?;

        // It prints the URL here once it listens.
        let mut url = String::new();
        let mut out = BufReader::new(child.stdout.take().context("piped")?);
        timeout(START_TIMEOUT, out.read_line(&mut url))
            .await
            .context("the forward didn't start in time")??;
        let mut errors = child.stderr.take().context("piped")?;
        if url.is_empty() {
            let mut said = String::new();
            errors.read_to_string(&mut said).await?;
            bail!("{}", said.trim().trim_start_matches("Error: "));
        }

        // Read on, or a full pipe would stall it.
        tokio::spawn(async move { tokio::io::copy(&mut errors, &mut tokio::io::stderr()).await });
        let port = url.trim().rsplit(':').next().unwrap_or_default();
        Ok((
            port.parse().with_context(|| format!("reading {url}"))?,
            child,
        ))
    }
}

/// Keep a forward going until it is to end, or ends.
async fn run(mut child: Child, stopped: oneshot::Receiver<()>, until: Until, port: u16) {
    tokio::select! {
        _ = child.wait() => return,
        _ = stopped => {}
        () = unused(until, port) => {}
    }

    // Asked, rather than killed: it closes its tunnel on the way out.
    if let Some(pid) = child
        .id()
        .and_then(|id| rustix::process::Pid::from_raw(id as i32))
    {
        let _ = rustix::process::kill_process(pid, rustix::process::Signal::TERM);
    }
    let _ = timeout(STOP_TIMEOUT, child.wait()).await;
}

async fn unused(until: Until, port: u16) {
    let Until::Unused(control, block) = until else {
        return std::future::pending().await;
    };
    loop {
        sleep(CHECK_INTERVAL).await;
        match listeners(&control, &block).await {
            Ok(open) if !open.iter().any(|l| l.port == port) => return,
            // Its terminal is gone.
            Err(err) if !lost(&err) => return,
            _ => {}
        }
    }
}

/// The ports a block's programs listen on.
pub async fn listeners(control: &Control, block: &Block) -> Result<Vec<Listener>> {
    #[derive(serde::Deserialize)]
    struct Ports {
        ports: Option<Vec<Listener>>,
    }
    let ports: Ports = control
        .terminal(block, "ports", serde_json::json!({}))
        .await?;
    Ok(ports.ports.unwrap_or_default())
}

/// The listener as `rex forward open` takes it. One on every address is reached on loopback.
fn target(listener: &Listener) -> String {
    let address = match listener.address.as_str() {
        "0.0.0.0" | "*" | "" => "127.0.0.1",
        "::" => "::1",
        address => address,
    };
    let port = listener.port;
    if address.contains(':') {
        return format!("http://[{address}]:{port}");
    }
    format!("http://{address}:{port}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_listener_on_every_address_is_reached_on_loopback() {
        for (address, expected) in [
            ("127.0.0.1", "http://127.0.0.1:3000"),
            ("localhost", "http://localhost:3000"),
            ("0.0.0.0", "http://127.0.0.1:3000"),
            ("::", "http://[::1]:3000"),
            ("::1", "http://[::1]:3000"),
        ] {
            let listener = Listener {
                port: 3000,
                address: address.into(),
            };
            assert_eq!(target(&listener), expected);
        }
    }
}
