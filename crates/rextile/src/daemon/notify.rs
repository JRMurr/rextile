//! Desktop notifications of programs, in any tab, opened or not. The daemon shows them, so
//! `rextile pane` keeps them from the terminal it runs in.
//!
//! As in Ghostty, a focused pane's go away after a moment, and focusing a pane takes back its own.

use std::collections::{BTreeMap, HashMap};
use std::time::Duration;

use anyhow::Result;
use futures_util::StreamExt;
use rex_client::event::BlockEvent;
use tokio::sync::mpsc;
use tokio::time::Instant;
use zbus::Variant;

use super::Daemon;
use crate::model::{Session, Window, block_class, workspace};
use crate::title;

const EVENT: &str = "desktop_notification";

/// How often one pane may notify, and with the same text.
const GAP: Duration = Duration::from_secs(1);
const SAME_GAP: Duration = Duration::from_secs(5);

/// How long a focused pane's stay.
const GLANCE: Duration = Duration::from_secs(3);

/// Orders that may wait for a slow notification server; more are dropped.
const BACKLOG: usize = 64;
const TIMEOUT: Duration = Duration::from_secs(10);

const APP: &str = "rextile";
const ICON: &str = "utilities-terminal";
/// The action of a click on the notification itself, in the specification.
const CLICK: &str = "default";
/// The server decides how long it stays.
const SERVERS_CHOICE: i32 = -1;
const NEW: u32 = 0;
/// The capability of a server that reads markup in bodies.
const MARKUP: &str = "body-markup";

/// What the notification server is to do.
#[derive(Debug, PartialEq)]
pub enum Order {
    Show(Notification),
    /// Take back what this block's programs sent.
    Clear(String),
}

#[derive(Debug, PartialEq)]
pub struct Notification {
    pub block: String,
    pub text: Text,
    pub stay: Stay,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Text {
    pub title: String,
    pub body: String,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Stay {
    Glance,
    Usual,
}

/// The daemon's end of what shows the notifications.
pub struct Notifier {
    orders: mpsc::Sender<Order>,
    clicks: mpsc::UnboundedReceiver<String>,
    limits: Limits,
}

/// The other end.
pub struct Desk {
    pub orders: mpsc::Receiver<Order>,
    /// Takes the block of each notification clicked.
    pub clicks: mpsc::UnboundedSender<String>,
}

/// What each block showed last.
#[derive(Default)]
struct Limits(BTreeMap<String, (Instant, Text)>);

impl Notifier {
    /// One that shows them on the session's bus.
    pub fn start() -> Self {
        let (notifier, desk) = Self::new();
        tokio::spawn(desk.run());
        notifier
    }

    pub fn new() -> (Self, Desk) {
        let (orders, ordered) = mpsc::channel(BACKLOG);
        let (clicked, clicks) = mpsc::unbounded_channel();
        let notifier = Self {
            orders,
            clicks,
            limits: Limits::default(),
        };
        let desk = Desk {
            orders: ordered,
            clicks: clicked,
        };
        (notifier, desk)
    }

    /// The block of the next notification clicked.
    pub async fn clicked(&mut self) -> Option<String> {
        self.clicks.recv().await
    }

    fn order(&self, order: Order) {
        // Dropped if the server is that far behind.
        let _ = self.orders.try_send(order);
    }

    pub fn clear(&self, block: String) {
        self.order(Order::Clear(block));
    }
}

impl Limits {
    /// Whether `block` may show `text` now.
    fn allow(&mut self, block: &str, text: &Text, now: Instant) -> bool {
        self.0.retain(|_, (at, _)| now - *at < SAME_GAP);
        if let Some((at, last)) = self.0.get(block)
            && (last == text || now - *at < GAP)
        {
            return false;
        }
        self.0.insert(block.into(), (now, text.clone()));
        true
    }
}

impl Text {
    /// What a block's event asks to show, if anything.
    fn of(event: &BlockEvent) -> Option<Self> {
        if event.name != EVENT {
            return None;
        }
        let field = |name: &str| {
            let text = event.payload[name].as_str().unwrap_or_default();
            text.chars().filter(|c| !c.is_control()).collect::<String>()
        };
        let text = Self {
            title: field("title"),
            body: field("body"),
        };
        (!text.title.is_empty() || !text.body.is_empty()).then_some(text)
    }
}

impl Daemon {
    /// Show a program's notification, if its block is in a tab that `host` was read for: a server
    /// listed twice tells it twice, and so does one that runs a block for another.
    pub(super) async fn notify(&mut self, host: &str, event: &BlockEvent<'_>) -> Result<()> {
        let Some(mut text) = Text::of(event) else {
            return Ok(());
        };
        let Some((session, tab)) = self.sessions.holding(event.block) else {
            return Ok(());
        };
        if session.host != host {
            return Ok(());
        }
        let limits = &mut self.notifier.limits;
        if !limits.allow(event.block, &text, Instant::now()) {
            return Ok(());
        }
        if text.title.is_empty() {
            text.title = self.source(session, tab);
        }

        let focused = self.wm.focused().await?;
        let stay = match focused {
            Some(window) if window.class == block_class(event.block) => Stay::Glance,
            _ => Stay::Usual,
        };
        self.notifier.order(Order::Show(Notification {
            block: event.block.into(),
            text,
            stay,
        }));
        Ok(())
    }

    /// Names a tab, for a notification without a title.
    fn source(&self, session: &Session, tab: &Window) -> String {
        title::compose(&session.label, &self.list_tab(session, tab).name, "", "")
    }

    /// Show a block's tab, and focus its pane.
    pub(super) async fn go_to(&mut self, block: &str) -> Result<()> {
        let Some((session, tab)) = self.sessions.holding(block) else {
            return Ok(());
        };
        if let Some(float) = tab.minimized.iter().find(|float| float.block == block) {
            let layer = float.layer.clone();
            return self.bring_back(&layer).await.map(drop);
        }

        self.show(workspace(&session.id, &tab.id)).await?;
        self.pick(block);
        match self.window_of(block) {
            Some(window) => self.wm.give_focus(&window.address).await,
            None => Ok(()),
        }
    }
}

#[zbus::proxy(
    interface = "org.freedesktop.Notifications",
    default_service = "org.freedesktop.Notifications",
    default_path = "/org/freedesktop/Notifications"
)]
trait Notifications {
    fn get_capabilities(&self) -> zbus::Result<Vec<String>>;

    #[expect(clippy::too_many_arguments, reason = "the specification's")]
    fn notify(
        &self,
        app_name: &str,
        replaces_id: u32,
        app_icon: &str,
        summary: &str,
        body: &str,
        actions: &[&str],
        hints: HashMap<&str, Variant<'_>>,
        expire_timeout: i32,
    ) -> zbus::Result<u32>;

    fn close_notification(&self, id: u32) -> zbus::Result<()>;

    #[zbus(signal)]
    fn action_invoked(&self, id: u32, action_key: &str) -> zbus::Result<()>;

    #[zbus(signal)]
    fn notification_closed(&self, id: u32, reason: u32) -> zbus::Result<()>;
}

/// The notification server, as long as the bus is there.
struct Server {
    bus: NotificationsProxy<'static>,
    actions: ActionInvokedStream,
    closed: NotificationClosedStream,
    /// The block of each notification shown.
    shown: BTreeMap<u32, String>,
}

impl Desk {
    /// Show what is ordered until the daemon ends. Without a server, nothing is shown.
    async fn run(mut self) {
        let mut server = None;
        // The last failure logged; a program may notify often.
        let mut trouble = String::new();
        loop {
            let done = tokio::select! {
                order = self.orders.recv() => match order {
                    Some(order) => carry_out(&mut server, order).await,
                    None => return,
                },
                clicked = clicked(&mut server) => {
                    // Fails only once the daemon ends.
                    let _ = self.clicks.send(clicked);
                    continue;
                }
            };
            let failed = done.err().map(|err| err.to_string()).unwrap_or_default();
            if !failed.is_empty() {
                // Connected anew next time.
                server = None;
                if failed != trouble {
                    eprintln!("rextile: showing a notification: {failed}");
                }
            }
            trouble = failed;
        }
    }
}

async fn carry_out(server: &mut Option<Server>, order: Order) -> zbus::Result<()> {
    match (order, server) {
        (Order::Show(notification), Some(server)) => server.show(notification).await,
        (Order::Show(notification), none) => {
            none.insert(Server::connect().await?)
                .show(notification)
                .await
        }
        (Order::Clear(block), Some(server)) => {
            server.clear(&block).await;
            Ok(())
        }
        (Order::Clear(_), None) => Ok(()),
    }
}

/// The block of the next notification clicked; never, without a server.
async fn clicked(server: &mut Option<Server>) -> String {
    match server {
        Some(server) => server.clicked().await,
        None => std::future::pending().await,
    }
}

impl Server {
    async fn connect() -> zbus::Result<Self> {
        let bus = zbus::connection::Builder::session()
            .method_timeout(TIMEOUT)
            .build()
            .await?;
        let bus = NotificationsProxy::new(&bus).await?;
        Ok(Self {
            actions: bus.receive_action_invoked().await?,
            closed: bus.receive_notification_closed().await?,
            bus,
            shown: BTreeMap::new(),
        })
    }

    async fn show(&mut self, notification: Notification) -> zbus::Result<()> {
        let Notification { block, text, stay } = notification;
        // Asked each time: another server may have taken over.
        let capabilities = self.bus.get_capabilities().await?;
        let body = match capabilities.iter().any(|c| c == MARKUP) {
            true => escape(&text.body),
            false => text.body,
        };
        let (hints, timeout) = match stay {
            // Kept in no history either.
            Stay::Glance => (
                HashMap::from([("transient", Variant::from(true))]),
                GLANCE.as_millis() as i32,
            ),
            Stay::Usual => (HashMap::new(), SERVERS_CHOICE),
        };
        let actions = [CLICK, "Show"];
        let bus = &self.bus;
        let id = bus
            .notify(APP, NEW, ICON, &text.title, &body, &actions, hints, timeout)
            .await?;
        self.shown.insert(id, block);
        Ok(())
    }

    async fn clear(&mut self, block: &str) {
        let cleared = self.shown.extract_if(.., |_, of| of == block);
        for (id, _) in cleared.collect::<Vec<_>>() {
            // Refused if it closed already.
            let _ = self.bus.close_notification(id).await;
        }
    }

    /// The block of the next notification clicked.
    async fn clicked(&mut self) -> String {
        loop {
            tokio::select! {
                // A click closes it too.
                biased;
                Some(action) = self.actions.next() => {
                    let Ok(action) = action.args() else {
                        continue;
                    };
                    if let Some(block) = self.shown.get(action.id()) {
                        return block.clone();
                    }
                }
                Some(closed) = self.closed.next() => {
                    if let Ok(closed) = closed.args() {
                        self.shown.remove(closed.id());
                    }
                }
                // The bus is gone.
                else => std::future::pending().await,
            }
        }
    }
}

/// `text` as itself where markup is read.
fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

#[cfg(test)]
mod tests;
