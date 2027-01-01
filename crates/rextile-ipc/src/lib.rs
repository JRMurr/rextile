//! What the daemon, its commands and `rextile-term` tell each other, over the daemon's Unix socket:
//! one JSON request line, then one JSON reply line or a stream of states.

pub mod call;
pub mod copying;
pub mod leader;
pub mod operate;

use std::io::Write;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, anyhow, bail};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines};
use tokio::net::unix::{OwnedReadHalf, OwnedWriteHalf};
use tokio::net::{UnixListener, UnixStream};

use copying::Operation;

const SOCKET: &str = "rextile.sock";

#[derive(Debug, Deserialize, Serialize, PartialEq)]
#[serde(tag = "command", content = "target", rename_all = "snake_case")]
pub enum Request {
    Ls,
    /// What `ls` gives, now and at each change, as bare lines instead of a reply.
    Subscribe,
    /// Each event from now on, as bare lines.
    Events,
    Show(String),
    Hide(String),
    /// Without a target, the last shown tab.
    Toggle(Option<String>),
    /// A new session with one shell, shown.
    New(NewSession),
    /// A new tab with one shell in a session, shown.
    NewTab(String),
    /// Destroy a session.
    Kill(String),
    /// Close a tab and every block in it.
    CloseTab(String),
    MoveTab(MoveTab),
    Rename(Rename),
    /// Open what a program in a pane asked to, with `rex open`.
    Open(Open),
    /// Ask the user what the action behind this question wants to know: the question, then the
    /// answer as a line back. The daemon hangs up once it is no longer wanted.
    Prompt(String),
    /// Run an action of Rex's configuration file, on the focused pane if there is one.
    Run(RunAction),
    /// The ports every pane's programs listen on.
    Ports,
    /// What can be done, and to what.
    Actions,
    /// The command `rextile menu` picks with.
    Picker,
    /// The forwards the daemon keeps.
    Forwards,
    /// Stop the forward to this machine's port.
    Unforward(u16),
    /// Add a host to the configured server's list.
    AddHost(NewHost),
    /// Remove the host with this label from the configured server's list.
    RemoveHost(String),
    /// A new shell beside the focused window's block, focused.
    Split(Side),
    /// The focused window to its block's tab, shown.
    Back,
    /// The focused window of another program: a [`Native`].
    Native,
    /// Move a window of another program into a tab, or out of it.
    Send(SendWindow),
    /// Close the focused window's block.
    Close,
    /// Bring back the block closed last.
    UndoClose,
    /// Float the focused window's block, or tile it if it floats.
    Float,
    /// Have the focused window's block fill its tab, or put it back.
    Zoom,
    /// Minimize the floating layer that holds the focused window's block.
    Minimize,
    /// Bring back the layer minimized last in the focused tab, else in the last shown one.
    Restore,
    /// Have the focused window do this in its copy mode.
    CopyMode(Operation),
    /// What the window of this block is to do, from now on, as bare lines.
    Operations(String),
    /// Have the focused window take the next keys for Rex's key bindings.
    RexKey,
    /// The window of this block waits for them: the window manager's binds are off until it sends
    /// a [`Chosen`](crate::leader::Chosen) or hangs up.
    Wait(String),
    /// A pane's window has another size, which its window manager doesn't tell.
    Resized,
    /// Answer once the daemon is at rest: it took in all that Rex and the window manager told
    /// before this, and what it did about that is over.
    Settle,
    /// What the daemon waits for before it is at rest, if anything.
    Unsettled,
}

/// A window of another program than rextile.
#[derive(Debug, Deserialize, Serialize, PartialEq)]
pub struct Native {
    /// Its address, as the window manager has it.
    pub window: String,
    /// What its program calls itself.
    pub class: String,
    /// The tab it is in, if any.
    pub tab: Option<String>,
    /// The tab shown last, if it is still there.
    pub last: Option<String>,
}

/// Where to move a window of another program.
#[derive(Debug, Deserialize, Serialize, PartialEq)]
pub struct SendWindow {
    /// Its address.
    pub window: String,
    pub to: Place,
}

#[derive(Debug, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum Place {
    /// A tab by ID, or a session's active one.
    Tab(String),
    /// The user's workspace behind the tab it is in.
    Out,
}

/// A session to create.
#[derive(Debug, Default, Deserialize, Serialize, PartialEq)]
pub struct NewSession {
    pub label: Option<String>,
    /// The host to create it on, by label; `None` for the configured server.
    pub host: Option<String>,
}

/// Where to move a tab.
#[derive(Debug, Deserialize, Serialize, PartialEq)]
pub struct MoveTab {
    pub tab: String,
    /// The tab to put it before; `None` for the end.
    pub before: Option<String>,
    /// The session to move it to; `None` for its own.
    pub to: Option<String>,
}

/// A new label for a session or a tab.
#[derive(Debug, Deserialize, Serialize, PartialEq)]
pub struct Rename {
    pub target: String,
    /// Empty for Rex's own.
    pub label: String,
}

/// An action of a server's configuration file, by name.
#[derive(Debug, Deserialize, Serialize, PartialEq)]
pub struct RunAction {
    pub name: String,
    /// The host that has it, by label; `None` for the configured server.
    pub host: Option<String>,
}

/// A link or file to open on this machine.
#[derive(Debug, Deserialize, Serialize, PartialEq)]
pub struct Open {
    /// The block of the program that asked.
    pub block: String,
    pub url: String,
    /// Where the page the link leads to will come back to, as a sign-in does.
    pub back: Option<Listener>,
}

#[derive(Debug, Deserialize, PartialEq, Serialize)]
pub struct NewHost {
    pub label: String,
    /// Its addresses, in the order to try.
    pub endpoints: Vec<String>,
}

/// A port a pane's program listens on, as `Ports` lists it.
#[derive(Debug, Deserialize, Serialize)]
pub struct ListedPort {
    pub block: String,
    pub session: String,
    pub session_id: String,
    pub tab: String,
    pub tab_id: String,
    /// The host it runs on; `None` on the configured server.
    pub host: Option<String>,
    pub listener: Listener,
    /// Where a browser reaches it, on the pane's machine.
    pub url: String,
    /// The name of the program holding it.
    pub program: Option<String>,
}

/// A port that a program listens on.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Listener {
    pub port: u16,
    pub address: String,
}

/// Where a split puts the new block, beside its anchor.
#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, clap::ValueEnum)]
#[serde(rename_all = "snake_case")]
pub enum Side {
    Left,
    #[default]
    Right,
    Up,
    Down,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Reply {
    Ok(Value),
    Error(String),
}

pub fn socket() -> Result<PathBuf> {
    let runtime = std::env::var_os("XDG_RUNTIME_DIR").context("XDG_RUNTIME_DIR is not set")?;
    Ok(PathBuf::from(runtime).join(SOCKET))
}

/// Take the daemon's socket at `path`, replacing one left by a daemon that ended. Fails while
/// another daemon answers there: both would open windows for the same blocks.
pub fn listen(path: &Path) -> Result<UnixListener> {
    if std::os::unix::net::UnixStream::connect(path).is_ok() {
        bail!("a daemon already runs at {}", path.display());
    }
    let _ = std::fs::remove_file(path);
    UnixListener::bind(path).with_context(|| format!("binding {}", path.display()))
}

/// Connect to the running daemon and send one request. Dropping the write half hangs up.
pub async fn open(request: &Request) -> Result<(Lines<BufReader<OwnedReadHalf>>, OwnedWriteHalf)> {
    let path = socket()?;
    let stream = UnixStream::connect(&path).await.with_context(|| {
        format!(
            "connecting to the daemon at {}; is `rextile daemon` running?",
            path.display()
        )
    })?;
    let (read, mut write) = stream.into_split();

    let mut line = serde_json::to_string(request)?;
    line.push('\n');
    write.write_all(line.as_bytes()).await?;
    Ok((BufReader::new(read).lines(), write))
}

/// Print each line the daemon sends for `request`, until it stops.
pub async fn follow(request: &Request) -> Result<()> {
    let (mut states, _write) = open(request).await?;
    while let Some(state) = states.next_line().await? {
        writeln!(std::io::stdout(), "{state}")?;
    }
    bail!("the daemon stopped")
}

/// Send one request to the running daemon.
pub async fn send(request: &Request) -> Result<Value> {
    let (mut answers, _write) = open(request).await?;
    answer(&mut answers).await
}

/// The daemon's reply to a request sent.
pub async fn answer(answers: &mut Lines<BufReader<OwnedReadHalf>>) -> Result<Value> {
    let answer = answers
        .next_line()
        .await?
        .context("the daemon closed the connection")?;
    match serde_json::from_str(&answer)? {
        Reply::Ok(value) => Ok(value),
        Reply::Error(message) => Err(anyhow!(message)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rex_fake::scratch;

    #[tokio::test]
    async fn a_second_daemon_wont_start() {
        let path = scratch("second-daemon").join(SOCKET);
        let _first = listen(&path).unwrap();
        let second = listen(&path).unwrap_err().to_string();
        assert!(second.contains("already"), "{second}");
    }

    #[tokio::test]
    async fn a_socket_left_by_an_ended_daemon_is_replaced() {
        let path = scratch("stale-socket").join(SOCKET);
        drop(listen(&path).unwrap());
        assert!(path.exists());
        let _daemon = listen(&path).unwrap();
        UnixStream::connect(&path).await.unwrap();
    }
}
