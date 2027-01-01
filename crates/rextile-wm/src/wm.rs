//! The window manager: Hyprland or sway, whichever runs. It is asked for outcomes, such as a tab
//! shown, and each brings them about its own way.

use std::collections::BTreeSet;
use std::io::{self, ErrorKind};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result};
use async_trait::async_trait;
use tokio::time::{sleep, timeout};

use crate::hypr::Hypr;
use crate::model::{Area, Intent, Tree};
use crate::sway::Sway;

/// How long to wait for a place in a full queue, and how often to look.
const DIAL_LIMIT: Duration = Duration::from_secs(5);
const DIAL_AGAIN: Duration = Duration::from_millis(10);

/// A window on the screen or in a tab.
#[derive(Clone, Debug)]
pub struct Placed {
    pub address: String,
    pub class: String,
    /// The hidden workspace it sits in, by name; `None` on one the user sees as usual.
    pub hidden: Option<String>,
    /// The process that opened it, which may have others.
    pub pid: i32,
    pub zoom: Zoom,
}

/// How a window sits in its tab.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Manner {
    Tiled,
    Floating,
}

/// The user's own key bindings.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Binds {
    #[default]
    On,
    /// Every key goes to the focused window, but for Escape, which turns them on.
    Off,
}

/// Whether a window fills its tab, over the tab's layout.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Zoom {
    In,
    Out,
}

/// A tab whose windows the user laid out anew.
#[derive(Debug)]
pub struct Rearranged {
    pub tab: String,
    /// As it was when last arranged, or last told.
    pub was: Tree,
    pub now: Tree,
}

/// The events the daemon acts on; others are `Other`.
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    WindowOpened {
        address: String,
        class: String,
    },
    WindowClosed {
        address: String,
    },
    WindowMoved {
        address: String,
    },
    /// A window gained focus.
    WindowFocused {
        class: String,
    },
    /// A hidden workspace was shown, by name; `None` when one was hidden.
    TabShown(Option<String>),
    /// The user moved, swapped or resized windows of a tab.
    Arranged(Intent),
    /// The user drags the window of `block`, and is not to be fought over it: it may be over
    /// another tab.
    PaneHeld {
        block: String,
    },
    /// The user let go of a tiled window outside every tab, or where it was. Dropped on another,
    /// it is [`Self::Arranged`].
    PaneDropped {
        block: String,
    },
    /// The user moved or resized the floating window of `block`, or only clicked it.
    FloatDropped {
        block: String,
    },
    /// A window was zoomed or restored, by the user or by [`Wm::zoom`].
    Zoomed,
    /// A key or button binding ran: it may have changed what no other event tells.
    BindingRan,
    /// The config was read again, which drops what [`Wm::install`] loaded.
    ConfigReloaded,
    /// A [`Wm::mark`] came back.
    Marked(u64),
    Other,
}

/// What rextile asks of a window manager. The defaults suit one whose events tell all that the
/// user does.
#[async_trait]
pub trait Wm: Send + Sync {
    /// Get it ready for [`Self::arrange`], which starts from nothing.
    async fn install(&self) -> Result<()> {
        Ok(())
    }

    /// The part of a tab's tree to [`Self::arrange`] while windows of `open` blocks are in the
    /// tab.
    fn arrangeable(&self, tree: &Tree, _open: &BTreeSet<String>) -> Option<Tree> {
        Some(tree.clone())
    }

    /// Lay a tab's windows out as its tree has them.
    async fn arrange(&self, tab: &str, tree: &Tree) -> Result<()>;

    /// What the user changed since that no event tells, unlike [`Event::Arranged`].
    async fn rearranged(&self) -> Result<Vec<Rearranged>> {
        Ok(Vec::new())
    }

    /// Whether panes are to tell the daemon that their size changed.
    fn misses_resizes(&self) -> bool {
        false
    }

    /// Leave a tab that is no more.
    async fn forget(&self, tab: &str) -> Result<()>;

    /// Run `command` through the shell, as a key binding would.
    async fn exec(&self, command: &str) -> Result<()>;

    /// Run `command` through the shell; its window, of `class`, opens in `tab`, and takes focus
    /// only if the tab has it. One that floats is yet to get its place by [`Self::float`].
    async fn spawn(&self, command: &str, class: &str, tab: &str, manner: Manner) -> Result<()>;

    /// Float a window of a tab over its layout, in `area`.
    async fn float(&self, address: &str, tab: &str, area: Area) -> Result<()>;

    /// Where in its tab a floating window is by now, if not at `area`. For one that tells
    /// [`Event::FloatDropped`].
    async fn moved(&self, _address: &str, _area: Area) -> Result<Option<Area>> {
        Ok(None)
    }

    /// Put a floating window back in its tab's layout.
    async fn tile(&self, address: &str) -> Result<()>;

    /// Put floating windows of a tab over one another, from back to front.
    async fn stack(&self, tab: &str, addresses: &[String]) -> Result<()>;

    /// Whether it can [`Self::zoom`]. One that can tells [`Event::Zoomed`].
    fn zooms(&self) -> bool {
        false
    }

    /// Have a window fill its tab, in place of any other, or put it back.
    async fn zoom(&self, _address: &str, _zoom: Zoom) -> Result<()> {
        Ok(())
    }

    /// Focus a window wherever it is, which shows its tab.
    async fn give_focus(&self, address: &str) -> Result<()>;

    /// Focus a window of `tab`, unless the user is elsewhere. In one step where that can be: they
    /// may leave at any time.
    async fn focus_on_screen(&self, tab: &str, address: &str) -> Result<()>;

    /// Focus another window of `tab`, unless the focus has left the tab. In one step: the user may
    /// leave it at any time.
    async fn focus_within(&self, tab: &str, address: &str) -> Result<()>;

    /// Run `command` through the shell; its window, of `class`, floats over what is on screen, and
    /// takes focus.
    async fn popup(&self, command: &str, class: &str) -> Result<()>;

    /// Show a tab on the focused monitor, or focus the one that shows it.
    async fn show(&self, tab: &str) -> Result<()>;

    /// Hide a tab, on whichever monitor shows it, leaving focus on another be.
    async fn hide(&self, tab: &str) -> Result<()>;

    /// Move a window to a tab, without moving focus.
    async fn move_to(&self, address: &str, tab: &str) -> Result<()>;

    /// Move a window out of its tab, to the user's workspace behind it, without moving focus.
    async fn release(&self, address: &str) -> Result<()>;

    async fn close(&self, address: &str) -> Result<()>;

    async fn windows(&self) -> Result<Vec<Placed>>;

    /// The focused window, if any.
    async fn focused(&self) -> Result<Option<Placed>>;

    /// The tabs shown on any monitor.
    async fn shown_tabs(&self) -> Result<BTreeSet<String>>;

    async fn binds(&self) -> Result<Binds>;

    /// Turn the user's key bindings on or off. An event follows, whoever does it.
    async fn set_binds(&self, binds: Binds) -> Result<()>;

    async fn events(&self) -> Result<Box<dyn Events>>;

    /// Have an [`Event::Marked`] come among the events, after each of what happened before.
    async fn mark(&self, mark: u64) -> Result<()>;
}

#[async_trait]
pub trait Events: Send {
    /// The next event; `None` once the window manager is gone. A dropped wait loses no event.
    async fn next(&mut self) -> Result<Option<Event>>;
}

/// The one the environment names, or else one that runs: a systemd service can start before
/// their environment is imported, or keep that of an earlier session.
pub fn find() -> Result<Arc<dyn Wm>> {
    fn shared(wm: impl Wm + 'static) -> Arc<dyn Wm> {
        Arc::new(wm)
    }

    let runtime = std::env::var_os("XDG_RUNTIME_DIR").context("XDG_RUNTIME_DIR is not set")?;
    let runtime = Path::new(&runtime);
    Hypr::named(runtime)
        .map(shared)
        .or_else(|| Sway::named().map(shared))
        .or_else(|| Hypr::running(runtime).map(shared))
        .or_else(|| Sway::running(runtime).map(shared))
        .with_context(|| format!("no running Hyprland or sway in {}", runtime.display()))
}

/// Whether something listens on `socket`: a crash leaves the file behind.
pub fn answers(socket: &Path) -> bool {
    UnixStream::connect(socket).is_ok()
}

/// Connect to a window manager's socket. Sway lets only a few wait for it to accept.
pub(crate) async fn dial(socket: &Path) -> Result<tokio::net::UnixStream> {
    let connected = async {
        loop {
            match tokio::net::UnixStream::connect(socket).await {
                Err(err) if err.kind() == ErrorKind::WouldBlock => sleep(DIAL_AGAIN).await,
                done => return done,
            }
        }
    };
    timeout(DIAL_LIMIT, connected)
        .await
        .map_err(io::Error::from)
        .flatten()
        .with_context(|| format!("connecting to {}", socket.display()))
}

/// The path modified last.
pub fn newest(paths: impl Iterator<Item = PathBuf>) -> Option<PathBuf> {
    paths.max_by_key(|path| path.metadata().and_then(|meta| meta.modified()).ok())
}

#[cfg(test)]
mod tests {
    use tokio::net::{UnixSocket, UnixStream};

    use super::*;

    #[tokio::test]
    async fn waits_for_a_place_in_a_full_queue() {
        let path = std::env::temp_dir().join(format!("rextile-queue-{}", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let socket = UnixSocket::new_stream().unwrap();
        socket.bind(&path).unwrap();
        let listener = socket.listen(1).unwrap();
        let mut waiting = Vec::new();
        while let Ok(stream) = UnixStream::connect(&path).await {
            waiting.push(stream);
        }

        let accept = async {
            sleep(DIAL_AGAIN * 3).await;
            listener.accept().await.unwrap()
        };
        let (dialed, _) = tokio::join!(dial(&path), accept);

        std::fs::remove_file(&path).unwrap();
        dialed.unwrap();
    }
}
