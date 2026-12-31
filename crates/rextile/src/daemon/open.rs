//! What to do for a `rex open` in a pane, so that the link or file works on this machine.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, bail, ensure};
use futures_util::future::join_all;
use percent_encoding::percent_decode_str;
use serde_json::json;
use tokio::process::Command;
use tokio::time::timeout;
use tokio_tungstenite::tungstenite::http::Uri;

use super::Daemon;
use super::forwards::{Forwards, Route, Until};
use super::kind;
use super::launch::quote;
use crate::listing::ForwardEntry;
use crate::model::LOCAL;
use crate::wm::Wm;
use rex_client::{
    control::{Block, Control},
    cp,
};
use rextile_ipc::{self as ipc, ListedPort, Listener};

const FILE: &str = "file://";
const HTTP_PORT: u16 = 80;
const HTTPS_PORT: u16 = 443;
/// What a pane on another machine may open here: anything else could start any program.
const FOREIGN_SCHEMES: [&str; 3] = ["http", "https", "mailto"];

/// Where a pane's programs run.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Place {
    Here,
    Elsewhere,
}

/// The port a forward takes on this machine.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Bind {
    /// This one or none: a sign-in comes back to it.
    Exactly(u16),
    /// This one if it's free, or else any.
    Preferably(u16),
}

#[derive(Debug, PartialEq)]
pub enum Step {
    /// Open the URL.
    Show(String),
    /// Forward a port of the pane's machine, then open the URL.
    Forward {
        listener: Listener,
        bind: Bind,
        url: String,
    },
    /// Copy the file from the pane's machine, then open the copy.
    Fetch(String),
}

/// Everything needed to open a link or file, apart from the daemon.
pub struct Opening {
    step: Step,
    wm: Arc<dyn Wm>,
    rex: String,
    forwards: Forwards,
    control: Control,
    block: Block,
    host: String,
    endpoints: Vec<String>,
    /// A session on `host`, if it has one.
    session: Option<String>,
}

/// How long a host may take to say which ports its panes listen on.
const PORTS_TIMEOUT: Duration = Duration::from_secs(2);

impl Daemon {
    /// Asks for the ports every pane's programs listen on, apart from the daemon: it can take a
    /// while. A pane that doesn't answer in time is left out.
    pub(super) fn ports(&self) -> impl Future<Output = Vec<ListedPort>> + 'static {
        let mut asked = Vec::new();
        for session in self.sessions.values() {
            let Ok(control) = self.rex_for(&session.id) else {
                continue;
            };
            for window in &session.windows {
                for id in &window.blocks {
                    let host = session.relayed.get(id).unwrap_or(&session.host);
                    let block = Block {
                        session: session.id.clone(),
                        id: id.clone(),
                    };
                    let listed = ListedPort {
                        block: id.clone(),
                        session: session.label.clone(),
                        session_id: session.id.clone(),
                        tab: window.label.clone(),
                        tab_id: window.id.clone(),
                        url: String::new(),
                        host: (host != LOCAL).then(|| self.name(host)),
                        listener: Listener {
                            port: 0,
                            address: String::new(),
                        },
                        program: None,
                    };
                    let ports = ports_of(control.clone(), block, listed);
                    asked.push(timeout(PORTS_TIMEOUT, ports));
                }
            }
        }

        async {
            let answers = join_all(asked).await.into_iter();
            answers.flatten().flatten().collect()
        }
    }

    pub(super) fn listed_forwards(&self) -> Vec<ForwardEntry> {
        let forwards = self.forwards.list().into_iter();
        let listed = forwards.map(|(local, route)| ForwardEntry {
            local,
            host: self.name(&route.host),
            port: route.listener.port,
        });
        listed.collect()
    }

    pub(super) fn opening(&self, open: ipc::Open) -> Result<Opening> {
        let (session, _) = self
            .sessions
            .holding(&open.block)
            .with_context(|| format!("no tab holds {}", open.block))?;

        // Where its programs run: a server forwards from its own machine only.
        let relayed = session.relayed.get(&open.block);
        let host = relayed.unwrap_or(&session.host);
        let on_host = match relayed {
            None => Some(session),
            Some(host) => self.sessions.values().find(|s| s.host == *host),
        };
        let endpoints = self.hosts.hosts.get(host).map(|h| h.endpoints.clone());

        Ok(Opening {
            step: step(&open.url, open.back, self.place(host))?,
            wm: self.wm.clone(),
            rex: self.launcher.rex.clone(),
            forwards: self.forwards.clone(),
            control: self.rex_for(&session.id)?.clone(),
            block: Block {
                session: session.id.clone(),
                id: open.block,
            },
            host: host.clone(),
            endpoints: endpoints.unwrap_or_default(),
            session: on_host.map(|s| s.id.clone()),
        })
    }

    /// Whether a host is this machine: the configured server behind a socket, or one that says
    /// it runs on the same machine as that.
    fn place(&self, host: &str) -> Place {
        let Some(local) = self.hosts.hosts.get(LOCAL) else {
            return Place::Elsewhere;
        };
        if !local.endpoints.iter().all(|e| is_socket(e)) {
            return Place::Elsewhere;
        }

        let machine = self.hosts.hosts.get(host).and_then(|h| h.machine.as_ref());
        if host == LOCAL || machine.is_some() && machine == local.machine.as_ref() {
            return Place::Here;
        }
        Place::Elsewhere
    }
}

/// One block's ports, each as `like` with its listener and program.
async fn ports_of(control: Control, block: Block, like: ListedPort) -> Vec<ListedPort> {
    #[derive(serde::Deserialize)]
    struct Ports {
        ports: Option<Vec<Port>>,
        processes: Option<Vec<Process>>,
    }
    #[derive(serde::Deserialize)]
    struct Port {
        port: u16,
        address: String,
        pid: Option<u32>,
    }
    #[derive(serde::Deserialize)]
    struct Process {
        pid: u32,
        name: Option<String>,
    }

    let Ok(found) = control.terminal::<Ports>(&block, "ports", json!({})).await else {
        return Vec::new();
    };
    let processes = found.processes.unwrap_or_default();
    let program = |pid| processes.iter().find(|p| Some(p.pid) == pid)?.name.clone();
    let ports = found.ports.unwrap_or_default().into_iter();
    let listed = ports.map(|port| {
        let listener = Listener {
            port: port.port,
            address: port.address,
        };
        ListedPort {
            url: url(&listener),
            listener,
            program: program(port.pid),
            block: like.block.clone(),
            session: like.session.clone(),
            session_id: like.session_id.clone(),
            tab: like.tab.clone(),
            tab_id: like.tab_id.clone(),
            host: like.host.clone(),
        }
    });
    listed.collect()
}

/// Where a browser reaches a listener on the pane's machine.
pub fn url(listener: &Listener) -> String {
    let address = listener.address.as_str();
    let ip = address.parse::<std::net::IpAddr>().ok();
    let host = match ip {
        Some(ip) if ip.is_loopback() || ip.is_unspecified() => "localhost".to_string(),
        Some(std::net::IpAddr::V6(ip)) => format!("[{ip}]"),
        _ if address.is_empty() || address == "*" => "localhost".to_string(),
        _ => address.to_string(),
    };
    format!("http://{host}:{}/", listener.port)
}

fn is_socket(endpoint: &str) -> bool {
    endpoint.starts_with("unix:") || endpoint.starts_with('/')
}

impl Opening {
    pub async fn run(mut self) -> Result<()> {
        match std::mem::replace(&mut self.step, Step::Show(String::new())) {
            Step::Show(url) => self.show(&url).await,
            Step::Forward {
                listener,
                bind,
                url,
            } => {
                let local = self.forward(listener, bind).await?;
                let url = match bind {
                    Bind::Exactly(_) => url,
                    Bind::Preferably(_) => at_port(&url, local),
                };
                self.show(&url).await
            }
            Step::Fetch(path) => {
                // Answered first: Rex doesn't wait as long as a big file takes.
                tokio::spawn(async move {
                    if let Err(err) = self.fetch(&path).await {
                        eprintln!("rextile: opening {path} from another machine: {err:#}");
                    }
                });
                Ok(())
            }
        }
    }

    async fn forward(&self, listener: Listener, bind: Bind) -> Result<u16> {
        let session = self.session.clone();
        let until = match bind {
            Bind::Exactly(_) => Until::Unused(self.control.clone(), self.block.clone()),
            Bind::Preferably(_) => Until::Stopped,
        };
        let route = Route {
            host: self.host.clone(),
            endpoints: self.endpoints.clone(),
            session: session.context("no session on the pane's host to forward through")?,
            listener,
        };
        self.forwards.open(route, bind, until).await
    }

    /// Copy a file here and open the copy.
    async fn fetch(&self, path: &str) -> Result<()> {
        let name = Path::new(path).file_name().context("no file name")?;
        let folder = cp::folder()?;
        let mut failure = String::new();
        for endpoint in &self.endpoints {
            let copied = Command::new(&self.rex)
                .args(["-S", endpoint, "--autostart=false", "cp"])
                .arg(format!(":{}", cp::literal(path)))
                .arg(&folder)
                .stdin(Stdio::null())
                .output()
                .await?;
            if copied.status.success() {
                let shown = shown(&folder.join(name))?;
                return self.show(&shown.to_string_lossy()).await;
            }
            failure = String::from_utf8_lossy(&copied.stderr).trim().to_string();
        }
        bail!("{failure}")
    }

    /// Open with this machine's app for it, from the window manager so that the app outlives the daemon.
    async fn show(&self, target: &str) -> Result<()> {
        ensure!(!target.starts_with('-'), "not a link: {target}");
        let command = format!("xdg-open {}", quote(target));
        self.wm.exec(&command).await
    }
}

/// What to open for a file copied from another machine: the file if it is a type whose app only
/// shows it, else its folder, since this machine's app for it could run it.
fn shown(file: &Path) -> Result<PathBuf> {
    use std::io::Read;

    let mut head = Vec::with_capacity(kind::HEAD);
    std::fs::File::open(file)
        .with_context(|| format!("reading {}", file.display()))?
        .take(kind::HEAD as u64)
        .read_to_end(&mut head)?;
    let name = file.file_name().unwrap_or_default().to_string_lossy();
    if kind::safe(&name, &head) {
        return Ok(file.to_path_buf());
    }
    eprintln!(
        "rextile: opening the folder of {name}: not a type safe to open from another machine"
    );
    Ok(file.parent().context("no folder")?.to_path_buf())
}

/// `back` is where a sign-in page returns to, on the pane's machine.
pub fn step(url: &str, back: Option<Listener>, place: Place) -> Result<Step> {
    if place == Place::Here {
        return Ok(Step::Show(url.into()));
    }
    if let Some(path) = url.strip_prefix(FILE) {
        let path = percent_decode_str(path).decode_utf8()?;
        return Ok(Step::Fetch(path.into_owned()));
    }

    let scheme = url.split(':').next().unwrap_or_default();
    if !FOREIGN_SCHEMES
        .iter()
        .any(|s| s.eq_ignore_ascii_case(scheme))
    {
        bail!("rextile opens no {scheme}: links from another machine");
    }
    if let Some(listener) = back {
        return Ok(Step::Forward {
            bind: Bind::Exactly(listener.port),
            listener,
            url: url.into(),
        });
    }
    if let Some(listener) = loopback(url) {
        return Ok(Step::Forward {
            bind: Bind::Preferably(listener.port),
            listener,
            url: url.into(),
        });
    }
    Ok(Step::Show(url.into()))
}

/// Where a URL to the pane's own machine leads.
fn loopback(url: &str) -> Option<Listener> {
    let uri: Uri = url.parse().ok()?;
    let host = uri.host()?;
    let bare = host.trim_start_matches('[').trim_end_matches(']');
    let named = bare.eq_ignore_ascii_case("localhost") || bare.ends_with(".localhost");
    let address = bare.parse::<std::net::IpAddr>().ok();
    if !named && !address.is_some_and(|a| a.is_loopback() || a.is_unspecified()) {
        return None;
    }

    let usual = match uri.scheme_str()? {
        "https" => HTTPS_PORT,
        _ => HTTP_PORT,
    };
    Some(Listener {
        port: uri.port_u16().unwrap_or(usual),
        address: if named { "localhost" } else { bare }.into(),
    })
}

/// `url` with its port changed to `port`.
pub fn at_port(url: &str, port: u16) -> String {
    let Some((scheme, rest)) = url.split_once("://") else {
        return url.into();
    };
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let (authority, tail) = rest.split_at(end);
    let user = authority.rfind('@').map_or(0, |at| at + 1);
    let host = authority[user..].rfind(':').map(|colon| user + colon);
    // A colon inside brackets is an IPv6 address's.
    let host = host.filter(|&colon| !authority[colon..].contains(']'));
    let host = &authority[..host.unwrap_or(authority.len())];
    format!("{scheme}://{host}:{port}{tail}")
}

#[cfg(test)]
mod tests {
    use hegel::generators::{from_regex, integers};

    use super::*;

    fn listener(address: &str, port: u16) -> Listener {
        Listener {
            port,
            address: address.into(),
        }
    }

    fn away(url: &str) -> Step {
        step(url, None, Place::Elsewhere).unwrap()
    }

    #[test]
    fn everything_opens_as_it_is_on_the_panes_own_machine() {
        for url in [
            "https://example.com",
            "http://localhost:3000",
            "file:///tmp/a.pdf",
            "slack://channel",
        ] {
            let back = Some(listener("127.0.0.1", 8123));
            assert_eq!(
                step(url, back, Place::Here).unwrap(),
                Step::Show(url.into())
            );
        }
    }

    #[test]
    fn links_to_another_machines_localhost_go_through_a_forward() {
        for (url, address, port) in [
            ("http://localhost:3000/app?x=1#top", "localhost", 3000),
            ("http://127.0.0.1:8080", "127.0.0.1", 8080),
            ("http://[::1]:8080/", "::1", 8080),
            ("http://0.0.0.0:5173/", "0.0.0.0", 5173),
            ("https://localhost/", "localhost", 443),
            ("http://app.localhost/", "localhost", 80),
        ] {
            let expected = Step::Forward {
                listener: listener(address, port),
                bind: Bind::Preferably(port),
                url: url.into(),
            };
            assert_eq!(away(url), expected, "{url}");
        }
        for url in [
            "https://example.com/localhost:3000",
            "http://localhost.example.com",
            "mailto:ada@example.com",
        ] {
            assert_eq!(away(url), Step::Show(url.into()));
        }
    }

    #[test]
    fn a_sign_in_comes_back_through_the_port_it_names() {
        let url = "https://id.example.com/auth?redirect_uri=http%3A%2F%2Flocalhost%3A8123%2F";
        let back = listener("127.0.0.1", 8123);
        assert_eq!(
            step(url, Some(back.clone()), Place::Elsewhere).unwrap(),
            Step::Forward {
                listener: back,
                bind: Bind::Exactly(8123),
                url: url.into()
            }
        );
    }

    #[test]
    fn a_browser_reaches_a_listener_on_every_address_at_localhost() {
        for (address, expected) in [
            ("0.0.0.0", "http://localhost:5173/"),
            ("::", "http://localhost:5173/"),
            ("::1", "http://localhost:5173/"),
            ("127.0.0.1", "http://localhost:5173/"),
            ("*", "http://localhost:5173/"),
            ("192.168.1.20", "http://192.168.1.20:5173/"),
            ("fd00::2", "http://[fd00::2]:5173/"),
        ] {
            assert_eq!(url(&listener(address, 5173)), expected, "{address}");
        }
    }

    #[test]
    fn another_machines_files_are_fetched() {
        assert_eq!(
            away("file:///home/ada/my%20report%20%C3%A9.pdf"),
            Step::Fetch("/home/ada/my report é.pdf".into())
        );
    }

    #[test]
    fn a_fetched_program_opens_its_folder() {
        let folder = crate::testing::scratch("fetched");
        let plot = folder.join("plot.png");
        std::fs::write(&plot, b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR").unwrap();
        let setup = folder.join("setup.exe");
        std::fs::write(&setup, b"MZ\x90\0").unwrap();
        let disguised = folder.join("photo.jpg");
        std::fs::write(&disguised, b"\x7fELF\x02\x01").unwrap();

        assert_eq!(shown(&plot).unwrap(), plot);
        assert_eq!(shown(&setup).unwrap(), folder);
        assert_eq!(shown(&disguised).unwrap(), folder);
    }

    #[test]
    fn another_machine_cant_start_programs_here() {
        for url in [
            "slack://channel",
            "vscode://file/etc",
            "javascript:alert(1)",
            "--help",
        ] {
            assert!(step(url, None, Place::Elsewhere).is_err(), "{url}");
        }
    }

    #[hegel::test]
    fn only_the_port_of_a_url_changes(tc: hegel::TestCase) {
        let pattern = |p: &str| from_regex(p).fullmatch(true);
        let host = tc.draw(pattern(r"(ada(:pw)?@)?(localhost|127\.0\.0\.1|\[::1\])"));
        let old = tc.draw(pattern(r"(:[1-9][0-9]{0,3})?"));
        let tail = tc.draw(pattern(r"([/?#][a-z0-9:/@?#=]{0,12})?"));
        let port = tc.draw(integers::<u16>().min_value(1));
        assert_eq!(
            at_port(&format!("http://{host}{old}{tail}"), port),
            format!("http://{host}:{port}{tail}")
        );
    }
}
