//! Hyprland: its command and event sockets, its dispatchers and its Lua layout. What the rest of
//! rextile calls a tab's workspace is a special one here, and the names say so only here.
//!
//! Targets Hyprland 0.57, where `dispatch` takes Lua dispatcher expressions only.

mod layout;

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use async_trait::async_trait;
use serde::Deserialize;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::unix::OwnedReadHalf;

use self::layout::Told;
use crate::model::{Area, Tree};
use crate::wm::{self, Binds, Event, Manner, Placed, Wm, Zoom, answers, dial, newest};

/// Holds a directory for each instance.
const INSTANCES: &str = "hypr";
const COMMAND_SOCKET: &str = ".socket.sock";
const EVENT_SOCKET: &str = ".socket2.sock";
const OK: &str = "ok";
const SPECIAL_PREFIX: &str = "special:";
const EVENT_SEPARATOR: &str = ">>";
/// The submap that is on while the user's binds are off.
const NO_BINDS: &str = "rex-key";
const USUAL_BINDS: &str = "reset";
/// Tries per command-socket request.
const ATTEMPTS: u32 = 3;
const RETRY_DELAY: Duration = Duration::from_millis(100);

/// The running Hyprland instance's sockets.
#[derive(Clone, Debug)]
pub struct Hypr {
    dir: PathBuf,
}

/// A window, as `clients` lists it.
#[derive(Deserialize)]
struct Client {
    address: String,
    class: String,
    pid: i32,
    /// The monitor it is on, or was last if hidden.
    monitor: i64,
    workspace: WorkspaceRef,
    at: [i64; 2],
    size: [i64; 2],
    /// One of Hyprland's modes, such as [`MAXIMIZED`].
    fullscreen: u8,
}

#[derive(Debug, Deserialize)]
struct WorkspaceRef {
    name: String,
}

/// A workspace that isn't special.
#[derive(Debug, Deserialize)]
struct Regular {
    /// What dispatchers take for it: its number, or its name without one.
    address: String,
}

#[derive(Debug, Deserialize)]
struct Monitor {
    id: i64,
    name: String,
    x: f64,
    y: f64,
    /// In its own pixels, before `scale` and `transform`.
    width: f64,
    height: f64,
    scale: f64,
    /// Odd where it is turned on its side.
    transform: u8,
    /// What bars take: left, top, right and bottom.
    reserved: [f64; 4],
    focused: bool,
    /// The one behind `special`.
    #[serde(rename = "activeWorkspace")]
    regular: Regular,
    #[serde(rename = "specialWorkspace")]
    special: WorkspaceRef,
}

/// A window's place on the screen.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Rect {
    x: i64,
    y: i64,
    width: i64,
    height: i64,
}

impl From<Client> for Placed {
    fn from(client: Client) -> Self {
        Self {
            address: client.address,
            class: client.class,
            hidden: special_name(&client.workspace.name),
            pid: client.pid,
            zoom: match client.fullscreen {
                MAXIMIZED => Zoom::In,
                _ => Zoom::Out,
            },
        }
    }
}

impl Monitor {
    /// What a tab on it covers: x, y, width and height.
    fn tab(&self) -> [f64; 4] {
        let (width, height) = match self.transform % 2 {
            0 => (self.width, self.height),
            _ => (self.height, self.width),
        };
        let [left, top, right, bottom] = self.reserved;
        [
            self.x + left,
            self.y + top,
            width / self.scale - left - right,
            height / self.scale - top - bottom,
        ]
    }

    /// Where `area` of a tab on it is.
    fn place(&self, area: Area) -> Rect {
        let [x, y, width, height] = self.tab();
        let whole = |n: f64| n.round() as i64;
        Rect {
            x: whole(x + area.x * width),
            y: whole(y + area.y * height),
            width: whole(area.width * width),
            height: whole(area.height * height),
        }
    }

    /// The part of a tab on it that is at `rect`.
    fn area(&self, rect: Rect) -> Area {
        let [x, y, width, height] = self.tab();
        Area {
            x: (rect.x as f64 - x) / width,
            y: (rect.y as f64 - y) / height,
            width: rect.width as f64 / width,
            height: rect.height as f64 / height,
        }
    }
}

impl Hypr {
    /// The instance the environment names, if it answers.
    pub fn named(runtime: &Path) -> Option<Self> {
        let instance = std::env::var_os("HYPRLAND_INSTANCE_SIGNATURE")?;
        let dir = runtime.join(INSTANCES).join(instance);
        answers(&dir.join(COMMAND_SOCKET)).then_some(Self { dir })
    }

    /// The newest instance that answers.
    pub fn running(runtime: &Path) -> Option<Self> {
        let instances = std::fs::read_dir(runtime.join(INSTANCES)).ok()?;
        let dirs = instances.flatten().map(|entry| entry.path());
        let dir = newest(dirs.filter(|dir| answers(&dir.join(COMMAND_SOCKET))))?;
        Some(Self { dir })
    }

    /// One request on its own connection: Hyprland serves the command socket synchronously.
    /// Under load it may drop a connection with the request unread; that one is sent again.
    async fn request(&self, command: &str) -> Result<String> {
        let mut attempt = 1;
        loop {
            match self.send(command).await {
                Err(err) if attempt < ATTEMPTS && is_reset(&err) => {
                    attempt += 1;
                    tokio::time::sleep(RETRY_DELAY).await;
                }
                answer => return answer,
            }
        }
    }

    async fn send(&self, command: &str) -> Result<String> {
        let path = self.dir.join(COMMAND_SOCKET);
        let mut socket = dial(&path).await?;
        socket.write_all(command.as_bytes()).await?;

        let mut answer = String::new();
        socket.read_to_string(&mut answer).await?;
        Ok(answer)
    }

    async fn dispatch(&self, dispatcher: &str) -> Result<()> {
        let answer = self.request(&format!("/dispatch {dispatcher}")).await?;
        if answer.trim() != OK {
            bail!("dispatch {dispatcher}: {}", answer.trim());
        }
        Ok(())
    }

    /// Run Lua in Hyprland's config state.
    async fn eval(&self, code: &str) -> Result<()> {
        let answer = self.request(&format!("/eval {code}")).await?;
        if answer.trim() != OK {
            bail!("eval {code}: {}", answer.trim());
        }
        Ok(())
    }

    /// The monitor that shows a tab.
    async fn showing(&self, tab: &str) -> Result<Option<Monitor>> {
        let mut monitors = self.monitors().await?.into_iter();
        Ok(monitors.find(|m| special_name(&m.special.name).as_deref() == Some(tab)))
    }

    /// A window's place, and the monitor it is on.
    async fn locate(&self, address: &str) -> Result<(Rect, Monitor)> {
        let mut clients = self.clients().await?.into_iter();
        let client = clients
            .find(|c| c.address == address)
            .with_context(|| format!("no window {address}"))?;
        let mut monitors = self.monitors().await?.into_iter();
        let monitor = monitors
            .find(|m| m.id == client.monitor)
            .with_context(|| format!("no monitor has {address}"))?;
        let ([x, y], [width, height]) = (client.at, client.size);
        let rect = Rect {
            x,
            y,
            width,
            height,
        };
        Ok((rect, monitor))
    }

    async fn clients(&self) -> Result<Vec<Client>> {
        let answer = self.request("j/clients").await?;
        serde_json::from_str(&answer).context("reading clients")
    }

    async fn monitors(&self) -> Result<Vec<Monitor>> {
        let answer = self.request("j/monitors").await?;
        serde_json::from_str(&answer).context("reading monitors")
    }
}

#[async_trait]
impl Wm for Hypr {
    async fn install(&self) -> Result<()> {
        // At once: a config reload in between would forget the layout, which the rest needs.
        self.eval(&format!("{} {}", layout::install()?, define_no_binds()))
            .await
            .context("loading the Lua layout; Hyprland 0.57 with a Lua config is needed")?;
        eprintln!("rextile: loaded the Lua layout");
        Ok(())
    }

    async fn arrange(&self, tab: &str, tree: &Tree) -> Result<()> {
        self.eval(&layout::set(&special(tab), Some(tree))).await
    }

    async fn forget(&self, tab: &str) -> Result<()> {
        self.eval(&layout::set(&special(tab), None)).await
    }

    async fn exec(&self, command: &str) -> Result<()> {
        self.dispatch(&exec(command)).await
    }

    async fn spawn(&self, command: &str, class: &str, tab: &str, manner: Manner) -> Result<()> {
        self.eval(&place(class, tab, manner)).await?;
        self.dispatch(&exec(command)).await
    }

    async fn float(&self, address: &str, _tab: &str, area: Area) -> Result<()> {
        let (_, of) = self.locate(address).await?;
        for dispatcher in float(address, of.place(area)) {
            self.dispatch(&dispatcher).await?;
        }
        Ok(())
    }

    async fn moved(&self, address: &str, area: Area) -> Result<Option<Area>> {
        let (rect, of) = self.locate(address).await?;
        Ok((rect != of.place(area)).then(|| of.area(rect)))
    }

    async fn tile(&self, address: &str) -> Result<()> {
        self.dispatch(&set_floating(address, "disable")).await
    }

    async fn stack(&self, _tab: &str, addresses: &[String]) -> Result<()> {
        for address in addresses {
            self.dispatch(&raise(address)).await?;
        }
        Ok(())
    }

    fn zooms(&self) -> bool {
        true
    }

    async fn zoom(&self, address: &str, zoom: Zoom) -> Result<()> {
        self.dispatch(&maximize(address, zoom)).await
    }

    async fn give_focus(&self, address: &str) -> Result<()> {
        self.dispatch(&focus(address)).await
    }

    async fn focus_on_screen(&self, tab: &str, address: &str) -> Result<()> {
        self.eval(&focus_on_screen(&special(tab), address)).await
    }

    /// In one step: with another monitor focused by then, Hyprland would move the tab there.
    async fn focus_within(&self, tab: &str, address: &str) -> Result<()> {
        self.eval(&focus_within(&special(tab), address)).await
    }

    async fn popup(&self, command: &str, class: &str) -> Result<()> {
        self.eval(&rule(class, FLOATS)).await?;
        self.dispatch(&exec(command)).await
    }

    async fn show(&self, tab: &str) -> Result<()> {
        match self.showing(tab).await? {
            None => self.dispatch(&toggle_special(tab)).await,
            Some(monitor) if monitor.focused => Ok(()),
            Some(monitor) => self.dispatch(&focus_monitor(&monitor.name)).await,
        }
    }

    async fn hide(&self, tab: &str) -> Result<()> {
        match self.showing(tab).await? {
            None => Ok(()),
            Some(monitor) if monitor.focused => self.dispatch(&toggle_special(tab)).await,
            Some(monitor) => self.eval(&clear_special(&monitor.name)).await,
        }
    }

    async fn move_to(&self, address: &str, tab: &str) -> Result<()> {
        self.dispatch(&move_silent(address, &special(tab))).await
    }

    async fn release(&self, address: &str) -> Result<()> {
        let (_, of) = self.locate(address).await?;
        self.dispatch(&move_silent(address, &of.regular.address))
            .await
    }

    async fn close(&self, address: &str) -> Result<()> {
        self.dispatch(&close(address)).await
    }

    async fn windows(&self) -> Result<Vec<Placed>> {
        let clients = self.clients().await?.into_iter();
        Ok(clients.map(Placed::from).collect())
    }

    async fn focused(&self) -> Result<Option<Placed>> {
        let answer = self.request("j/activewindow").await?;
        active(&answer).context("reading the active window")
    }

    async fn shown_tabs(&self) -> Result<BTreeSet<String>> {
        let monitors = self.monitors().await?;
        Ok(monitors
            .iter()
            .filter_map(|m| special_name(&m.special.name))
            .collect())
    }

    async fn binds(&self) -> Result<Binds> {
        let submap = self.request("submap").await?;
        Ok(match submap.trim() {
            NO_BINDS => Binds::Off,
            _ => Binds::On,
        })
    }

    async fn set_binds(&self, binds: Binds) -> Result<()> {
        let submap = match binds {
            Binds::On => USUAL_BINDS,
            Binds::Off => NO_BINDS,
        };
        self.dispatch(&enter_submap(submap)).await
    }

    async fn events(&self) -> Result<Box<dyn wm::Events>> {
        let path = self.dir.join(EVENT_SOCKET);
        let socket = dial(&path).await?;
        let (read, _) = socket.into_split();
        Ok(Box::new(Events::new(read)))
    }

    async fn mark(&self, mark: u64) -> Result<()> {
        self.dispatch(&emit(&layout::mark(mark))).await
    }
}

pub struct Events<R = OwnedReadHalf> {
    from: BufReader<R>,
    /// The line being read. It may have come in part when a wait for the next event is dropped.
    line: Vec<u8>,
}

impl<R: AsyncRead + Unpin> Events<R> {
    pub fn new(read: R) -> Self {
        Self {
            from: BufReader::new(read),
            line: Vec::new(),
        }
    }
}

#[async_trait]
impl<R: AsyncRead + Send + Unpin> wm::Events for Events<R> {
    /// Hyprland cuts long event data at a byte count, which can split a character: what is cut
    /// reads as U+FFFD.
    async fn next(&mut self) -> Result<Option<Event>> {
        self.from.read_until(b'\n', &mut self.line).await?;
        if self.line.is_empty() {
            return Ok(None);
        }
        let line = std::mem::take(&mut self.line);
        let line = String::from_utf8_lossy(&line);
        Ok(Some(parse(line.trim_end_matches('\n'))))
    }
}

fn parse(line: &str) -> Event {
    let Some((name, args)) = line.split_once(EVENT_SEPARATOR) else {
        return Event::Other;
    };
    let mut fields = args.split(',');
    let mut field = || fields.next().unwrap_or("").to_string();

    match name {
        "openwindow" => {
            let address = address(&field());
            let _workspace = field();
            Event::WindowOpened {
                address,
                class: field(),
            }
        }
        "closewindow" => Event::WindowClosed {
            address: address(&field()),
        },
        "activewindow" => Event::WindowFocused { class: field() },
        "activespecial" => Event::TabShown(special_name(&field())),
        "custom" => match layout::told(args) {
            Some(Told::Held(block)) => Event::PaneHeld { block },
            Some(Told::Dropped(block)) => Event::PaneDropped { block },
            Some(Told::FloatDropped(block)) => Event::FloatDropped { block },
            Some(Told::Moved(address)) => Event::WindowMoved { address },
            Some(Told::Marked(mark)) => Event::Marked(mark),
            None => layout::parse(args).map_or(Event::Other, Event::Arranged),
        },
        "fullscreen" => Event::Zoomed,
        "configreloaded" => Event::ConfigReloaded,
        _ => Event::Other,
    }
}

/// The peer closed with our request unread, so it never ran.
fn is_reset(err: &anyhow::Error) -> bool {
    err.downcast_ref::<std::io::Error>()
        .is_some_and(|io| io.kind() == std::io::ErrorKind::ConnectionReset)
}

/// Events give addresses without the `0x` that `clients` and selectors use.
fn address(raw: &str) -> String {
    format!("0x{raw}")
}

fn special_name(workspace: &str) -> Option<String> {
    workspace
        .strip_prefix(SPECIAL_PREFIX)
        .filter(|name| !name.is_empty())
        .map(str::to_string)
}

/// The workspace name `clients` reports for a special workspace.
fn special(name: &str) -> String {
    format!("{SPECIAL_PREFIX}{name}")
}

fn exec(command: &str) -> String {
    format!("hl.dsp.exec_cmd({})", lua_string(command))
}

/// Lua that sends a `custom` event with this data.
fn emit(data: &str) -> String {
    format!("hl.dsp.event({})", lua_string(data))
}

fn enter_submap(name: &str) -> String {
    format!("hl.dsp.submap({})", lua_string(name))
}

/// Lua that makes the submap of [`Binds::Off`], once per Lua state: again would bind its key twice.
fn define_no_binds() -> String {
    let (name, leave) = (lua_string(NO_BINDS), enter_submap(USUAL_BINDS));
    format!(
        "if not rextile.no_binds then rextile.no_binds = true \
         hl.define_submap({name}, function() hl.bind(\"escape\", {leave}) end) end"
    )
}

const FLOATS: &str = "float = true";
/// Fills what bars leave of the screen.
const MAXIMIZED: u8 = 1;

/// Lua that has the window of `class` open in `workspace`.
fn place(class: &str, workspace: &str, manner: Manner) -> String {
    let workspace = lua_string(&format!("{} silent", special(workspace)));
    let float = manner == Manner::Floating;
    rule(class, &format!("workspace = {workspace}, float = {float}"))
}

/// Lua that has windows of `class` do as `effects` say. Not a rule of `exec_cmd`'s: that is for
/// windows of the process it starts, and one that already runs may open this one.
fn rule(class: &str, effects: &str) -> String {
    // By name, so that it replaces the class's last one.
    let name = lua_string(class);
    let class = lua_string(&class.replace('.', r"\."));
    format!("hl.window_rule({{ name = {name}, match = {{ class = {class} }}, {effects} }})")
}

fn toggle_special(name: &str) -> String {
    format!("hl.dsp.workspace.toggle_special({})", lua_string(name))
}

fn focus_monitor(name: &str) -> String {
    format!("hl.dsp.focus({{ monitor = {} }})", lua_string(name))
}

/// Lua that hides a monitor's special workspace. A toggle acts on the focused monitor only, and
/// would move the workspace there.
fn clear_special(monitor: &str) -> String {
    let monitor = lua_string(monitor);
    format!("hl.get_monitor({monitor}):set_special_workspace(nil)")
}

fn close(address: &str) -> String {
    format!("hl.dsp.window.close({{ window = {} }})", window(address))
}

/// The window in `activewindow`'s answer, which is an empty object without one.
fn active(answer: &str) -> serde_json::Result<Option<Placed>> {
    let active: serde_json::Map<String, serde_json::Value> = serde_json::from_str(answer)?;
    if active.is_empty() {
        return Ok(None);
    }
    let client: Client = serde_json::from_value(active.into())?;
    Ok(Some(client.into()))
}

fn move_silent(address: &str, workspace: &str) -> String {
    let workspace = lua_string(workspace);
    format!(
        "hl.dsp.window.move({{ workspace = {workspace}, follow = false, window = {} }})",
        window(address)
    )
}

fn set_floating(address: &str, action: &str) -> String {
    format!(
        "hl.dsp.window.float({{ action = \"{action}\", window = {} }})",
        window(address)
    )
}

/// The dispatchers that float a window at `rect`.
fn float(address: &str, rect: Rect) -> [String; 3] {
    let window = window(address);
    let Rect {
        x,
        y,
        width,
        height,
    } = rect;
    [
        set_floating(address, "enable"),
        format!("hl.dsp.window.resize({{ x = {width}, y = {height}, window = {window} }})"),
        format!("hl.dsp.window.move({{ x = {x}, y = {y}, window = {window} }})"),
    ]
}

fn raise(address: &str) -> String {
    format!(
        "hl.dsp.window.alter_zorder({{ mode = \"top\", window = {} }})",
        window(address)
    )
}

fn maximize(address: &str, zoom: Zoom) -> String {
    let action = match zoom {
        Zoom::In => "set",
        Zoom::Out => "unset",
    };
    format!(
        "hl.dsp.window.fullscreen({{ mode = \"maximized\", action = \"{action}\", window = {} }})",
        window(address)
    )
}

fn focus(address: &str) -> String {
    format!("hl.dsp.focus({{ window = {} }})", window(address))
}

/// Lua that focuses a window if the focused monitor shows `workspace`.
fn focus_on_screen(workspace: &str, address: &str) -> String {
    format!(
        "local shown = hl.get_active_special_workspace() \
         if shown and shown.name == {} then hl.dispatch({}) end",
        lua_string(workspace),
        focus(address)
    )
}

/// Lua that focuses a window if one in `workspace` has the focus.
fn focus_within(workspace: &str, address: &str) -> String {
    format!(
        "local on = hl.get_active_window() \
         if on and on.workspace and on.workspace.name == {} then hl.dispatch({}) end",
        lua_string(workspace),
        focus(address)
    )
}

fn window(address: &str) -> String {
    lua_string(&format!("address:{address}"))
}

/// A Lua string literal that reads back as `text`.
fn lua_string(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('"');
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            // Three digits, so a digit after it isn't read into the escape.
            '\0' => out.push_str("\\000"),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Intent;
    use crate::testing::{
        ByHand, INTO_AN_EMPTY_TAB, Like, PATIENCE, does_as_the_fake, draw_parts, follows_the_fake,
        moment, read_parts, scratch,
    };
    use crate::wm::Events as _;
    use std::time::Instant;

    #[async_trait]
    impl ByHand for Hypr {
        const LIKE: Like = Like::Hyprland;

        async fn leave(&self) -> Result<()> {
            self.dispatch(r#"hl.dsp.focus({ workspace = "1" })"#).await
        }

        async fn take_out(&self, class: &str) -> Result<()> {
            let windows = self.windows().await?;
            let window = windows.iter().find(|w| w.class == class);
            let address = &window.context("it is open")?.address;
            self.dispatch(&move_silent(address, "1")).await?;
            for tab in self.shown_tabs().await? {
                self.hide(&tab).await?;
            }
            self.dispatch(&focus(address)).await
        }
    }

    #[hegel::test(test_cases = 150)]
    #[ignore = "needs a Hyprland of its own; the vm-hypr-client check starts one"]
    fn the_fake_does_as_hyprland_does(tc: hegel::TestCase) {
        let dir = std::env::var("XDG_RUNTIME_DIR").unwrap();
        does_as_the_fake(&tc, &Hypr::running(Path::new(&dir)).unwrap());
    }

    /// The window that moves had the focus before, but not as it moves.
    #[tokio::test]
    #[ignore = "needs a Hyprland of its own; the vm-hypr-client check starts one"]
    async fn a_window_moved_without_the_focus_is_as_one_that_never_had_it() {
        let dir = std::env::var("XDG_RUNTIME_DIR").unwrap();
        let hypr = Hypr::running(Path::new(&dir)).unwrap();
        let into_a_tab = [
            ("spawn", 0, 0),
            ("take out", 0, 0),
            ("move", 0, 1),
            ("move", 0, 0),
            ("spawn", 1, 0),
            ("show", 0, 0),
        ];
        follows_the_fake(&hypr, &into_a_tab).await;

        let out_of_one = [
            ("show", 0, 1),
            ("spawn", 0, 1),
            ("spawn", 1, 0),
            ("move", 0, 0),
            ("release", 0, 1),
            ("release", 1, 0),
            ("hide", 0, 1),
        ];
        follows_the_fake(&hypr, &out_of_one).await;
        follows_the_fake(&hypr, INTO_AN_EMPTY_TAB).await;
    }

    /// Such as while NixOS switches, which reloads twice.
    #[tokio::test]
    #[ignore = "needs a Hyprland of its own; the vm-hypr-client check starts one"]
    async fn the_layout_loads_through_reloads() {
        const TIMES: usize = 100;

        let dir = std::env::var("XDG_RUNTIME_DIR").unwrap();
        let hypr = Hypr::running(Path::new(&dir)).unwrap();
        let reloads = async {
            for _ in 0..TIMES {
                hypr.request("/reload").await.unwrap();
            }
        };
        let loads = async {
            for time in 0..TIMES {
                let loaded = hypr.install().await;
                loaded.unwrap_or_else(|err| panic!("load {time}: {err:#}"));
            }
        };
        tokio::join!(reloads, loads);
    }

    /// Such as when the user goes there just as the tab's windows have opened.
    #[tokio::test]
    #[ignore = "needs a Hyprland of its own; the vm-hypr-client check starts one"]
    async fn a_tab_stays_on_its_monitor_once_another_has_the_focus() {
        const TAB: &str = "rex-side";
        const CLASSES: [&str; 2] = ["dev.rextile.side1", "dev.rextile.side2"];

        let dir = std::env::var("XDG_RUNTIME_DIR").unwrap();
        let hypr = Hypr::running(Path::new(&dir)).unwrap();
        let main = hypr.monitors().await.unwrap().remove(0).name;
        hypr.request("/output create headless side").await.unwrap();
        hypr.dispatch(&focus_monitor("side")).await.unwrap();
        hypr.show(TAB).await.unwrap();
        for class in CLASSES {
            let foot = format!("foot --app-id {class} sleep 600");
            hypr.spawn(&foot, class, TAB, Manner::Tiled).await.unwrap();
            let deadline = Instant::now() + PATIENCE;
            while !hypr
                .windows()
                .await
                .unwrap()
                .iter()
                .any(|w| w.class == class)
            {
                assert!(Instant::now() < deadline, "no window of {class}");
                moment().await;
            }
        }
        let windows = hypr.windows().await.unwrap();
        let first = windows.iter().find(|w| w.class == CLASSES[0]).unwrap();
        let focused = async || hypr.focused().await.unwrap().map(|w| w.class);

        hypr.focus_within(TAB, &first.address).await.unwrap();
        assert_eq!(focused().await.as_deref(), Some(CLASSES[0]));

        hypr.dispatch(&focus_monitor(&main)).await.unwrap();
        hypr.focus_within(TAB, &first.address).await.unwrap();
        let on = hypr.showing(TAB).await.unwrap().map(|m| m.name);
        assert_eq!(on.as_deref(), Some("side"));
        assert_eq!(focused().await, None);

        hypr.focus_on_screen(TAB, &first.address).await.unwrap();
        let on = hypr.showing(TAB).await.unwrap().map(|m| m.name);
        assert_eq!(on.as_deref(), Some("side"));
        assert_eq!(focused().await, None);

        for window in &windows {
            hypr.close(&window.address).await.unwrap();
        }
        hypr.request("/output remove side").await.unwrap();
    }

    #[test]
    fn parses_window_events() {
        assert_eq!(
            parse("openwindow>>55e6de562440,1,dev.rextile.probe1,Ghostty"),
            Event::WindowOpened {
                address: "0x55e6de562440".into(),
                class: "dev.rextile.probe1".into()
            }
        );
        assert_eq!(
            parse("closewindow>>55e6de562440"),
            Event::WindowClosed {
                address: "0x55e6de562440".into()
            }
        );
        assert_eq!(
            parse("custom>>rextile>>moved 0x55e6de562440"),
            Event::WindowMoved {
                address: "0x55e6de562440".into()
            }
        );
    }

    #[test]
    fn parses_focus_by_class() {
        assert_eq!(
            parse("activewindow>>dev.rextile.b1,fish, in ~"),
            Event::WindowFocused {
                class: "dev.rextile.b1".into()
            }
        );
    }

    #[test]
    fn reads_the_active_window_if_any() {
        assert!(active("{}").unwrap().is_none());

        let firefox = serde_json::json!({
            "address": "0x55e6", "class": "firefox", "pid": 7, "monitor": 0, "at": [0, 0],
            "size": [800, 600], "fullscreen": 0, "workspace": {"id": -98, "name": "special:rex-a"},
        });
        let window = active(&firefox.to_string()).unwrap().expect("a window");
        assert_eq!(window.address, "0x55e6");
        assert_eq!(window.hidden.as_deref(), Some("rex-a"));
    }

    #[test]
    fn parses_special_shown_and_hidden() {
        assert_eq!(
            parse("activespecial>>special:rexA,WAYLAND-1"),
            Event::TabShown(Some("rexA".into()))
        );
        assert_eq!(parse("activespecial>>,WAYLAND-1"), Event::TabShown(None));
    }

    /// As the probe VM saw them.
    #[test]
    fn parses_custom_events_and_reloads() {
        assert_eq!(
            parse("custom>>rextile>>swap dev.rextile.ba dev.rextile.bb"),
            Event::Arranged(Intent::Swap {
                block: "block:a".into(),
                other: "block:b".into(),
            })
        );
        assert_eq!(
            parse("custom>>rextile>>float dev.rextile.ba"),
            Event::FloatDropped {
                block: "block:a".into()
            }
        );
        assert_eq!(parse("custom>>rextile>>float firefox"), Event::Other);
        assert_eq!(parse("custom>>rextile>>pong B,C"), Event::Other);
        assert_eq!(parse("custom>>rextile>>mark 7"), Event::Marked(7));
        assert_eq!(
            parse(&format!("custom>>{}", layout::mark(7))),
            Event::Marked(7)
        );
        assert_eq!(parse("configreloaded>>"), Event::ConfigReloaded);
        assert_eq!(parse("fullscreen>>1"), Event::Zoomed);
    }

    #[test]
    fn other_lines_are_other() {
        assert_eq!(parse("workspace>>2"), Event::Other);
        assert_eq!(parse("submap>>rex-key"), Event::Other);
        assert_eq!(parse("garbage"), Event::Other);
        assert_eq!(parse(""), Event::Other);
    }

    #[test]
    fn builds_dispatchers() {
        assert_eq!(
            place("dev.rextile.b1-a", "rex-a", Manner::Tiled),
            r#"hl.window_rule({ name = "dev.rextile.b1-a", match = { class = "dev\\.rextile\\.b1-a" }, workspace = "special:rex-a silent", float = false })"#
        );
        assert_eq!(
            place("dev.rextile.b1-a", "rex-a", Manner::Floating),
            r#"hl.window_rule({ name = "dev.rextile.b1-a", match = { class = "dev\\.rextile\\.b1-a" }, workspace = "special:rex-a silent", float = true })"#
        );
        assert_eq!(
            rule("dev.rextile.prompt", FLOATS),
            r#"hl.window_rule({ name = "dev.rextile.prompt", match = { class = "dev\\.rextile\\.prompt" }, float = true })"#
        );
        assert_eq!(
            toggle_special("rex-a"),
            r#"hl.dsp.workspace.toggle_special("rex-a")"#
        );
        assert_eq!(
            focus_monitor("DP-1"),
            r#"hl.dsp.focus({ monitor = "DP-1" })"#
        );
        assert_eq!(
            clear_special("DP-1"),
            r#"hl.get_monitor("DP-1"):set_special_workspace(nil)"#
        );
        assert_eq!(
            close("0x55e6"),
            r#"hl.dsp.window.close({ window = "address:0x55e6" })"#
        );
        assert_eq!(
            move_silent("0x55e6", "special:rex-a"),
            r#"hl.dsp.window.move({ workspace = "special:rex-a", follow = false, window = "address:0x55e6" })"#
        );
    }

    /// A 1000x600 px screen at `scale` 2, turned on its side, with a 20 px bar on top.
    /// A window that stays put is where it was placed; one dragged goes back to the same pixels.
    #[hegel::test]
    fn a_dragged_window_s_area_places_it_there(tc: hegel::TestCase) {
        use hegel::generators::{integers, sampled_from};
        let pixels = |low, high| tc.draw(integers::<i64>().min_value(low).max_value(high));
        let monitor = Monitor {
            id: 0,
            name: "main".into(),
            x: pixels(-4000, 4000) as f64,
            y: 0.0,
            width: pixels(800, 4000) as f64,
            height: pixels(800, 4000) as f64,
            scale: tc.draw(sampled_from(vec![1.0, 1.25, 1.5, 2.0])),
            transform: tc.draw(sampled_from(vec![0, 1])),
            reserved: [0.0, pixels(0, 60) as f64, 0.0, 0.0],
            focused: true,
            regular: Regular {
                address: "1".into(),
            },
            special: WorkspaceRef { name: "".into() },
        };
        let rect = Rect {
            x: pixels(-4000, 8000),
            y: pixels(-4000, 8000),
            width: pixels(1, 4000),
            height: pixels(1, 4000),
        };
        assert_eq!(monitor.place(monitor.area(rect)), rect);
    }

    #[test]
    fn places_an_area_within_what_bars_leave() {
        let monitor: Monitor = serde_json::from_value(serde_json::json!({
            "id": 1, "name": "DP-1", "x": 100, "y": 50, "width": 1000, "height": 600,
            "scale": 2.0, "transform": 1, "reserved": [0, 20, 0, 0], "focused": true,
            "activeWorkspace": {"address": "1"}, "specialWorkspace": {"name": ""},
        }))
        .unwrap();

        // It is 300x500 to its windows.
        assert_eq!(
            monitor.place([0.0, 0.0, 1.0, 1.0].into()),
            Rect {
                x: 100,
                y: 70,
                width: 300,
                height: 480
            }
        );
        assert_eq!(
            monitor.place([0.5, 0.25, 0.25, 0.5].into()),
            Rect {
                x: 250,
                y: 190,
                width: 75,
                height: 240
            }
        );
    }

    /// The instance whose socket answers; a newer one left behind by a crashed Hyprland doesn't.
    #[test]
    fn finds_the_running_instance() {
        let runtime = scratch("instances");
        let live = runtime.join(INSTANCES).join("live");
        let stale = runtime.join(INSTANCES).join("stale");
        std::fs::create_dir_all(&live).unwrap();
        let _listener = std::os::unix::net::UnixListener::bind(live.join(COMMAND_SOCKET)).unwrap();
        std::fs::create_dir_all(&stale).unwrap();
        drop(std::os::unix::net::UnixListener::bind(stale.join(COMMAND_SOCKET)).unwrap());

        assert_eq!(Hypr::running(&runtime).unwrap().dir, live);

        std::fs::remove_dir_all(&live).unwrap();
        assert!(Hypr::running(&runtime).is_none());
    }

    /// A request Hyprland dropped unread, as it does under load, is sent again.
    #[tokio::test]
    async fn retries_a_request_dropped_unread() {
        let dir = std::env::temp_dir().join(format!("rextile-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(COMMAND_SOCKET);
        let _ = std::fs::remove_file(&path);
        let listener = tokio::net::UnixListener::bind(&path).unwrap();

        let server = tokio::spawn(async move {
            // Closing with the request unread resets the connection.
            let (dropped, _) = listener.accept().await.unwrap();
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            drop(dropped);

            let (mut answered, _) = listener.accept().await.unwrap();
            let mut request = vec![0; 64];
            let read = answered.read(&mut request).await.unwrap();
            assert_eq!(&request[..read], b"/dispatch x");
            answered.write_all(OK.as_bytes()).await.unwrap();
        });

        let hypr = Hypr { dir: dir.clone() };
        hypr.dispatch("x").await.unwrap();
        server.await.unwrap();
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// Hyprland cuts an event's data at a byte count, which can split a character.
    #[hegel::test]
    fn reads_events_cut_at_any_byte(tc: hegel::TestCase) {
        use hegel::generators::{integers, text, vecs};

        let titles: Vec<String> = tc.draw(vecs(text()).max_size(8));
        let mut raw = Vec::new();
        for title in &titles {
            let mut line = format!("activewindow>>dev.rextile.b1,{title}").into_bytes();
            let cut = tc.draw(integers::<usize>().max_value(line.len()));
            line.truncate(cut);
            line.retain(|b| *b != b'\n');
            raw.extend(line);
            raw.push(b'\n');
        }

        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let read = runtime.block_on(async {
            let mut events = Events::new(raw.as_slice());
            let mut read = 0;
            while events.next().await.expect("no error").is_some() {
                read += 1;
            }
            read
        });
        assert_eq!(read, titles.len());
    }

    /// The daemon waits for much else, and drops the wait for an event whenever that comes first.
    #[hegel::test]
    fn reads_events_that_arrive_in_parts(tc: hegel::TestCase) {
        use hegel::generators::{integers, vecs};

        let windows: Vec<u32> = tc.draw(vecs(integers()).max_size(5));
        let lines = windows
            .iter()
            .map(|n| format!("activewindow>>dev.rextile.b{n},é"));
        let lines: Vec<String> = lines.collect();
        let raw: String = lines.iter().map(|line| format!("{line}\n")).collect();

        let parts = draw_parts(&tc, raw.as_bytes());
        let sent: Vec<Event> = lines.iter().map(|line| parse(line)).collect();
        assert_eq!(read_parts(parts, Events::new).unwrap(), sent);
    }

    /// Lua reads the literal back as the original text.
    #[hegel::test]
    fn lua_string_round_trips(tc: hegel::TestCase) {
        let text: String = tc.draw(hegel::generators::text());
        let literal = lua_string(&text);

        let lua = mlua::Lua::new();
        let read: mlua::String = lua.load(format!("return {literal}")).eval().unwrap();
        assert_eq!(read.as_bytes().as_ref(), text.as_bytes(), "{literal}");
    }
}
