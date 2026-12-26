//! One block in a window: draws its terminal, and gives it the keyboard, mouse and clipboard.

use std::{
    collections::HashSet,
    sync::Arc,
    time::{Duration, Instant},
};

use anyhow::{Context as _, Result};
use gpui::{
    App, BorderStyle, Bounds, ClipboardEntry, ClipboardItem, ContentMask, Context, Corners,
    CursorStyle, DispatchPhase, Div, Empty, Entity, ExternalPaths, FileDropEvent, FocusHandle,
    Focusable, Hsla, Keystroke, Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, Pixels, Point, RenderImage, Rgba, ScrollDelta, ScrollEvent, SharedString,
    TextRun, UnderlineStyle, WeakEntity, Window, WindowAppearance, canvas, div, fill, outline,
    point, prelude::*, px, size,
};
use rex_client::apc::{Piece, Splitter};
use rextile_pane::drag::{Part, Role};
use rextile_vt::{
    arrival::Arrival,
    drag::Cell,
    grid::{
        Beat, ClipboardLocation, Copy, Cursor, Did, Focus, Frame, Grid, Row, Rule, Ruled,
        ScrollViewport, Shape, Size, Strength, Underline, Word,
    },
    hyperlink::Link,
    keys::{Action, Keyboard, Mods, Stroke},
    mouse::{Button, Motion, Spot, Told},
    picture::{Layer, Picture},
    search::Found,
    theme::{RgbColor, Theme},
    title::{DISCONNECTED, compose},
};
use rextile_wm::model::Labels;
use tokio::sync::oneshot;

use crate::{
    bar::{self, Act, Bar},
    binding::{Bindings, Does},
    copied,
    font::{Metrics, place},
    grab::Grab,
    keys::Shortcut,
    link::{Cells, Ends, Input, Update, Upload},
    picture::Gallery,
    theme::{Bell, Scheme, Source},
};

/// For what went wrong, where the theme has no red.
const PROBLEM: RgbColor = RgbColor {
    r: 0xf3,
    g: 0x8b,
    b: 0xa8,
};
/// Its place in the palette.
const RED: u8 = 1;
const SMALLEST_FONT: Pixels = px(4.);
const BIGGEST_FONT: Pixels = px(200.);
/// Of a text to paste, shown before it is.
const LINES_SHOWN: usize = 5;
/// Around the cells.
const PADDING: Pixels = px(2.);
/// Between the lines that a drag past the top or bottom scrolls.
const DRAG_SCROLL: Duration = Duration::from_millis(15);
/// Of a moving picture.
const SHORTEST_FRAME: Duration = Duration::from_millis(10);
/// Between a blinking cursor's going and coming, as Ghostty has it.
const BLINK: Duration = Duration::from_millis(600);
/// Goes before the title until the user looks.
const RANG: &str = "🔔 ";
/// How many times faster a touchpad scrolls than the fingers on it, as gpui counts them.
const TOUCHPAD_SPEED: f32 = 1.7;
const SENDING: &str = "Sending the file…";
const FAINT: f32 = 0.5;

/// How far a stream is.
enum Stream {
    /// Its snapshot is still arriving.
    Arriving {
        nonce: u64,
        arrival: Arrival,
    },
    Live(Splitter),
    /// Nothing of it can be shown.
    Failed(String),
}

pub struct View {
    link: Ends,
    stream: Stream,
    /// What the window shows: the last stream's, until the next one's snapshot is whole.
    grid: Option<Grid>,
    gallery: Gallery,
    /// Whether the next frame of a moving picture is awaited.
    playing: bool,
    /// Whether a redraw that may take too long is awaited.
    waiting: bool,
    /// Whether a blinking cursor's going or coming is awaited.
    blinking: bool,
    /// When a blinking cursor last came to stay for a while.
    lit: Instant,
    /// Whether what is shown is up to date.
    live: bool,

    keyboard: Keyboard,
    bindings: Bindings,
    focus: FocusHandle,

    /// Where the colors come from.
    source: Source,
    theme: Theme,
    /// Whether the cursor blinks where the program doesn't say.
    blinks: bool,
    bell: Bell,
    family: SharedString,
    /// The font's size, and the one it starts with.
    font_size: Pixels,
    usual_size: Pixels,
    /// For the display's scale, which it is read at.
    metrics: Option<(f32, Metrics)>,
    size: Option<Size>,
    /// The first cell's top left, in the window.
    origin: Point<Pixels>,
    /// Where the mouse is.
    spot: Spot,
    /// What the mouse's times count from.
    opened: Instant,
    /// Whether a drag past the top or bottom is scrolling.
    scrolling: bool,
    notice: Option<Notice>,
    bar: Option<Bar>,
    /// Held keys that the program hears nothing of.
    kept: HashSet<String>,
    title: String,
    /// Whether a bell awaits the user.
    rang: bool,
    labels: Option<Labels>,
    /// How the block takes part in drags; `None` until known.
    part: Option<Part>,
    /// Where the left button went down.
    pressed: Cell,
    /// The drag that began here.
    grab: Option<Grab>,
    /// The link under the pointer when the left button went down.
    clicked: Option<Link>,
}

/// What gpui drags: files of this view's block.
struct Dragged(WeakEntity<View>);

/// A line over the terminal.
enum Notice {
    Sending,
    /// The files of a drag, with how far they are.
    Copying(String),
    /// Until the next key or click.
    Said(String),
    /// Likewise.
    Failed(String),
}

/// Room for at least `cells`, whatever the display's scale: a window learns that only once open.
pub fn room(cells: Cells, metrics: &Metrics) -> gpui::Size<Pixels> {
    let (columns, rows) = cells;
    let along = |cell: Pixels, count: u16| {
        // Rounded to device pixels, a cell is up to a pixel bigger than here.
        (cell + px(1.)) * f32::from(count) + PADDING * 2.
    };
    size(
        along(metrics.cell.width, columns),
        along(metrics.cell.height, rows),
    )
}

impl View {
    /// `updates` must reach [`View::take`].
    pub fn new(
        link: Ends,
        source: Source,
        (family, font_size): (SharedString, Pixels),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<Self> {
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        // Another client may have taken the block meanwhile, and its size with it.
        cx.observe_window_activation(window, |view, window, cx| {
            if window.is_window_active() {
                view.ask(Input::Claim);
                view.lit = Instant::now();
                view.notice_bell(window);
            }
            view.tell_focus(window);
            cx.notify();
        })
        .detach();

        cx.observe_window_appearance(window, |view, window, cx| {
            view.recolor(scheme(window.appearance()), cx);
        })
        .detach();

        let theme = link.theme.borrow().clone();
        let config = source.config();
        let (bindings, problems) = Bindings::new(&config);
        for problem in problems {
            eprintln!("rextile-term: keys: {problem}");
        }
        Ok(Self {
            link,
            stream: Stream::Arriving {
                nonce: 0,
                arrival: Arrival::default(),
            },
            grid: None,
            gallery: Gallery::default(),
            playing: false,
            waiting: false,
            blinking: false,
            lit: Instant::now(),
            live: false,
            keyboard: Keyboard::new()?,
            bindings,
            focus,
            source,
            theme,
            blinks: Source::blinks(&config),
            bell: Source::bell(&config),
            family,
            font_size,
            usual_size: font_size,
            metrics: None,
            size: None,
            origin: Point::default(),
            spot: Spot {
                at: (0., 0.),
                mods: Mods::empty(),
            },
            opened: Instant::now(),
            scrolling: false,
            notice: None,
            bar: None,
            kept: HashSet::new(),
            title: String::new(),
            rang: false,
            labels: None,
            part: None,
            pressed: Cell { x: 0, y: 0 },
            grab: None,
            clicked: None,
        })
    }

    /// Act on what the block's link tells, until the block or the window is gone.
    pub fn listen(&mut self, window: &Window, cx: &mut Context<Self>) {
        // One is left in its place that never gives any.
        let (_, none) = tokio::sync::mpsc::channel(1);
        let mut updates = std::mem::replace(&mut self.link.updates, none);
        cx.spawn_in(window, async move |view, cx| {
            while let Some(first) = updates.recv().await {
                let taken = view.update_in(cx, |view, window, cx| {
                    view.take(first, window, cx);
                    // Drawn once for all that has arrived.
                    while let Ok(next) = updates.try_recv() {
                        view.take(next, window, cx);
                    }
                    view.tell_focus(window);
                    view.retitle(window);
                    cx.notify();
                });
                if taken.is_err() {
                    return;
                }
            }
        })
        .detach();
    }

    fn take(&mut self, update: Update, window: &mut Window, cx: &mut Context<Self>) {
        match update {
            Update::Started { nonce } => {
                self.stream = Stream::Arriving {
                    nonce,
                    arrival: Arrival::default(),
                };
            }
            Update::Bytes(bytes) => match self.show(bytes) {
                Ok(done) => done.into_iter().for_each(|did| match did {
                    Did::Copied(copy) => put(copy, cx),
                    Did::Rang => self.ring(window),
                }),
                Err(err) => {
                    self.grid = None;
                    self.stream = Stream::Failed(format!("{err:#}"));
                }
            },
            Update::Live(live) => self.live = live,
            Update::Labels(labels) => self.labels = labels,
            Update::Part(part) => self.part = Some(part),
            Update::Sent(Upload::Begun) => self.notice = Some(Notice::Sending),
            Update::Sent(Upload::Done) => self.notice = None,
            Update::Copying(what) => self.notice = Some(Notice::Copying(what)),
            Update::Copied => {
                if matches!(self.notice, Some(Notice::Copying(_))) {
                    self.notice = None;
                }
            }
            Update::Said(what) => self.notice = Some(Notice::Said(what)),
            Update::Failed(why) => self.notice = Some(Notice::Failed(why)),
            Update::Closed => window.remove_window(),
        }
    }

    /// Gives what programs did besides drawing.
    fn show(&mut self, bytes: Vec<u8>) -> Result<Vec<Did>> {
        // While output comes, the cursor stays.
        self.lit = Instant::now();
        let output = match &mut self.stream {
            Stream::Failed(_) => return Ok(Vec::new()),
            Stream::Live(_) => bytes,
            Stream::Arriving { nonce, arrival } => {
                let open = |stream: &[u8]| Grid::open(stream, self.theme.clone());
                let Some((mut grid, live)) = arrival.take(&bytes, open)? else {
                    return Ok(Vec::new());
                };
                grid.blink(self.blinks)?;
                if let Some(size) = self.size {
                    grid.resize(size)?;
                }
                if let Some(Bar::Find(needle)) = &self.bar {
                    grid.find(needle)?;
                }
                self.grid = Some(grid);
                self.stream = Stream::Live(Splitter::new(*nonce));
                live
            }
        };

        let (Stream::Live(splitter), Some(grid)) = (&mut self.stream, &mut self.grid) else {
            return Ok(Vec::new());
        };
        let mut done = Vec::new();
        for piece in splitter.split(&output) {
            match piece {
                Piece::Output(output) => done.extend(grid.write(&output)),
                // None is needed: the window sets the size, and the stream's end tells of the
                // block's.
                Piece::Message(_) => {}
            }
        }
        Ok(done)
    }

    fn ring(&mut self, window: &Window) {
        self.rang |= self.bell.title;
        if self.bell.system {
            window.play_system_bell();
        }
    }

    /// The user is at the window.
    fn notice_bell(&mut self, window: &mut Window) {
        if std::mem::take(&mut self.rang) {
            self.retitle(window);
        }
    }

    fn retitle(&mut self, window: &mut Window) {
        let program = self.grid.as_ref().and_then(|grid| {
            let title = grid.terminal().title().ok()?;
            Some(title.to_string())
        });
        let away = if self.live { "" } else { DISCONNECTED };
        let program = program.unwrap_or_default();
        let title = match &self.labels {
            Some(labels) => compose(&labels.session, &labels.tab, &labels.block, &program),
            None => program,
        };
        let rang = if self.rang { RANG } else { "" };
        let title = format!("{rang}{away}{title}");
        if title != self.title {
            window.set_window_title(&title);
            self.title = title;
        }
    }

    fn tell_focus(&mut self, window: &Window) {
        let Some(grid) = &mut self.grid else {
            return;
        };
        match grid.turn(focus(window)) {
            Ok(Some(report)) => self.ask(Input::Typed(report)),
            Ok(None) => {}
            Err(err) => eprintln!("rextile-term: the focus: {err:#}"),
        }
    }

    fn ask(&self, input: Input) {
        // Fails once the block is gone, as the window soon is.
        let _ = self.link.input.send(input);
    }

    fn key(
        &mut self,
        action: Action,
        key: &Keystroke,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.stop_propagation();
        if action == Action::Press {
            self.dismiss(cx);
            self.notice_bell(window);
        }
        // The program hears of neither its press nor its release.
        if action == Action::Release {
            if self.kept.remove(&key.key) {
                return;
            }
        } else if self.keep(key, cx) {
            self.kept.insert(key.key.clone());
            return;
        }

        let Some(grid) = &mut self.grid else {
            return;
        };
        let stroke = Stroke {
            action,
            name: &key.key,
            text: key.key_char.as_deref(),
            mods: mods(&key.modifiers),
        };
        let sent = match self.keyboard.encode(grid.terminal(), &stroke) {
            Ok(sent) if !sent.is_empty() => sent,
            // A key that means nothing to the program.
            Ok(_) | Err(_) => return,
        };
        if action != Action::Release {
            // To where the typing shows.
            grid.scroll(ScrollViewport::Bottom);
            let _ = grid.deselect();
            cx.notify();
        }
        self.ask(Input::Typed(sent));
    }

    /// Whether a key was for the window.
    fn keep(&mut self, key: &Keystroke, cx: &mut Context<Self>) -> bool {
        match self.bindings.find(key) {
            Some(Does::Act(shortcut)) => {
                self.act(shortcut, cx);
                return true;
            }
            Some(Does::Nothing) => return true,
            // A bar takes what is typed.
            Some(Does::Type(text)) if self.bar.is_none() => {
                self.scroll(ScrollViewport::Bottom, cx);
                self.ask(Input::Typed(text));
                return true;
            }
            Some(Does::Type(_)) | None => {}
        }
        let Some(bar) = &mut self.bar else {
            return false;
        };
        match bar.key(key) {
            Act::Nothing => {}
            Act::Close => self.close(),
            Act::Find => self.find(),
            Act::Step(step) => {
                if let Some(grid) = &mut self.grid {
                    report("searching", grid.step(step));
                }
            }
            Act::Paste => {
                if let Some(Bar::Paste(text)) = self.bar.take() {
                    self.ask(Input::Paste(text));
                }
            }
        }
        cx.notify();
        true
    }

    /// Find what the bar has now.
    fn find(&mut self) {
        if let (Some(Bar::Find(needle)), Some(grid)) = (&self.bar, &mut self.grid) {
            report("searching", grid.find(needle));
        }
    }

    /// Take the bar away.
    fn close(&mut self) {
        self.bar = None;
        if let Some(grid) = &mut self.grid {
            grid.stop_finding();
        }
    }

    /// Take away a notice once the user goes on.
    fn dismiss(&mut self, cx: &mut Context<Self>) {
        if matches!(self.notice, Some(Notice::Said(_) | Notice::Failed(_))) {
            self.notice = None;
            cx.notify();
        }
    }

    fn act(&mut self, shortcut: Shortcut, cx: &mut Context<Self>) {
        let page = self.size.map_or(0, |size| size.rows) as isize;
        match shortcut {
            Shortcut::Copy => {
                if let Some(text) = self.selected() {
                    cx.write_to_clipboard(ClipboardItem::new_string(text));
                }
            }
            Shortcut::Paste => self.paste_copied(cx),
            Shortcut::PasteSelection => self.paste(cx.read_from_primary(), cx),
            Shortcut::PageUp => self.scroll(ScrollViewport::Delta(-page), cx),
            Shortcut::PageDown => self.scroll(ScrollViewport::Delta(page), cx),
            Shortcut::Top => self.scroll(ScrollViewport::Top, cx),
            Shortcut::Bottom => self.scroll(ScrollViewport::Bottom, cx),
            Shortcut::Find => {
                if !matches!(self.bar, Some(Bar::Find(_))) {
                    self.bar = Some(Bar::Find(String::new()));
                    cx.notify();
                }
            }
            Shortcut::Resize(points) => self.resize_font(self.font_size + px(points), cx),
            Shortcut::UsualSize => self.resize_font(self.usual_size, cx),
        }
    }

    fn resize_font(&mut self, size: Pixels, cx: &mut Context<Self>) {
        self.font_size = size.clamp(SMALLEST_FONT, BIGGEST_FONT);
        self.metrics = None;
        cx.notify();
    }

    /// The desktop turned light or dark.
    fn recolor(&mut self, scheme: Scheme, cx: &mut Context<Self>) {
        self.theme = self.source.theme(scheme);
        self.link.theme.send_replace(self.theme.clone());
        self.ask(Input::Claim);
        if let Some(grid) = &mut self.grid {
            report("the colors", grid.recolor(self.theme.clone()));
        }
        cx.notify();
    }

    fn scroll(&mut self, to: ScrollViewport, cx: &mut Context<Self>) {
        if let Some(grid) = &mut self.grid {
            grid.scroll(to);
            cx.notify();
        }
    }

    fn selected(&self) -> Option<String> {
        let text = self.grid.as_ref()?.selected().ok()??;
        Some(text).filter(|text| !text.is_empty())
    }

    /// Files copied in a file manager go the way of dropped ones.
    fn paste_copied(&mut self, cx: &mut Context<Self>) {
        let finding = matches!(self.bar, Some(Bar::Find(_)));
        if finding || !copied::is_there() {
            self.paste(cx.read_from_clipboard(), cx);
            return;
        }

        cx.spawn(async move |view, cx| {
            let reading = cx.background_executor().spawn(async { copied::files() });
            let files = reading.await.unwrap_or_default();
            // Fails once the window is gone.
            let _ = view.update(cx, |view, cx| {
                if files.is_empty() {
                    view.paste(cx.read_from_clipboard(), cx);
                } else {
                    view.scroll(ScrollViewport::Bottom, cx);
                    view.ask(Input::Drop { at: None, files });
                }
            });
        })
        .detach();
    }

    /// Give the program text, once the user agrees if it could run at once.
    fn paste_text(&mut self, text: String) {
        let grid = self.grid.as_ref();
        if grid.is_some_and(|grid| grid.is_safe(&text).unwrap_or(false)) {
            self.ask(Input::Paste(text));
            return;
        }
        self.close();
        self.bar = Some(Bar::Paste(text));
    }

    /// Give the program what was copied: text as it is, an image as a file.
    fn paste(&mut self, item: Option<ClipboardItem>, cx: &mut Context<Self>) {
        let Some(item) = item else {
            return;
        };
        if let Some(Bar::Find(needle)) = &mut self.bar {
            bar::insert(needle, &item.text().unwrap_or_default());
            self.find();
            cx.notify();
            return;
        }
        self.scroll(ScrollViewport::Bottom, cx);
        for entry in item.entries {
            match entry {
                ClipboardEntry::String(text) => self.paste_text(text.text().clone()),
                ClipboardEntry::Image(image) => self.ask(Input::Image {
                    name: format!("pasted.{}", image.format.extension()),
                    bytes: image.bytes,
                }),
                // See `copied`: gpui gives none on Wayland.
                ClipboardEntry::ExternalPaths(_) => {}
            }
        }
    }

    fn mouse(
        &mut self,
        motion: Motion,
        at: Point<Pixels>,
        held: &Modifiers,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.spot = self.spot(at, held, window);
        if held.control {
            // For the link there.
            cx.notify();
        }
        match motion {
            Motion::Press(button) => {
                self.dismiss(cx);
                self.notice_bell(window);
                if button == Button::Left {
                    self.pressed = self.cell(at);
                }
            }
            // The files under the pointer move, not it.
            Motion::Move if self.grab.as_mut().is_some_and(Grab::has_files) => return,
            Motion::Move => {}
            Motion::Release(_) => {
                if let Some(grab) = self.grab.take() {
                    grab.cancel();
                }
            }
        }
        if self.click(motion) {
            cx.notify();
            return;
        }

        let Some(grid) = &mut self.grid else {
            return;
        };
        let told = grid.mouse(motion, self.spot, self.opened.elapsed());
        self.told(told, cx);

        let past = self.grid.as_ref().is_some_and(is_dragged_past);
        if past && !self.scrolling {
            self.scrolling = true;
            self.drag_on(cx);
        }
    }

    /// The link that a click where the mouse is opens.
    fn link(&self) -> Option<Link> {
        self.grid.as_ref()?.link(self.spot).ok()?
    }

    /// Whether the mouse is on a link, whose clicks nothing else hears of.
    fn click(&mut self, motion: Motion) -> bool {
        match motion {
            Motion::Press(Button::Left) => {
                self.clicked = self.link();
                self.clicked.is_some()
            }
            Motion::Release(Button::Left) => {
                let Some(clicked) = self.clicked.take() else {
                    return false;
                };
                if self.link().as_ref() == Some(&clicked) {
                    self.ask(Input::Open(clicked.url));
                }
                true
            }
            Motion::Move => self.clicked.is_some(),
            _ => false,
        }
    }

    /// Links show while Ctrl is held.
    fn held(&mut self, held: &Modifiers, cx: &mut Context<Self>) {
        self.spot.mods = mods(held);
        cx.notify();
    }

    /// Scroll for as long as a drag is past the top or bottom, though the mouse stays still.
    fn drag_on(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |view, cx| {
            loop {
                cx.background_executor().timer(DRAG_SCROLL).await;
                let on = view.update(cx, |view, cx| {
                    view.scrolling = view.grid.as_ref().is_some_and(is_dragged_past);
                    if let Some(grid) = view.grid.as_mut().filter(|_| view.scrolling) {
                        let _ = grid.tick(view.spot);
                        cx.notify();
                    }
                    view.scrolling
                });
                if !matches!(on, Ok(true)) {
                    return;
                }
            }
        })
        .detach();
    }

    fn wheel(&mut self, event: &ScrollEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.spot = self.spot(event.position, &event.modifiers, window);
        let (Some(grid), Some((_, metrics))) = (&mut self.grid, &self.metrics) else {
            return;
        };
        let lines = match event.delta {
            ScrollDelta::Lines(lines) => lines.y,
            ScrollDelta::Pixels(pixels) => pixels.y / metrics.cell.height * TOUCHPAD_SPEED,
        };
        let told = grid.wheel(lines.into(), self.spot);
        self.told(told, cx);
    }

    fn told(&mut self, told: Result<Told>, cx: &mut Context<Self>) {
        match told {
            Ok(Told::Send(sent)) => self.ask(Input::Typed(sent)),
            Ok(Told::Selected) => {
                if let Some(text) = self.selected() {
                    cx.write_to_primary(ClipboardItem::new_string(text));
                }
            }
            Ok(Told::Paste) => self.paste(cx.read_from_primary(), cx),
            Ok(Told::Redraw) => cx.notify(),
            Ok(Told::Nothing) => {}
            Err(err) => eprintln!("rextile-term: the mouse: {err:#}"),
        }
    }

    fn spot(&self, at: Point<Pixels>, held: &Modifiers, window: &Window) -> Spot {
        let scale = window.scale_factor();
        let from = |at: Pixels, origin: Pixels| f64::from((at - origin).as_f32() * scale);
        Spot {
            at: (from(at.x, self.origin.x), from(at.y, self.origin.y)),
            mods: mods(held),
        }
    }

    /// The cell at a place in the window, or the nearest one.
    fn cell(&self, at: Point<Pixels>) -> Cell {
        let (Some(size), Some((_, metrics))) = (self.size, &self.metrics) else {
            return Cell { x: 0, y: 0 };
        };
        let from = at - self.origin;
        let count = |along: Pixels, each: Pixels, most: u16| {
            // Below 0 it becomes 0.
            ((along / each) as u16).min(most.saturating_sub(1))
        };
        Cell {
            x: count(from.x, metrics.cell.width, size.columns),
            y: count(from.y, metrics.cell.height, size.rows),
        }
    }

    /// The left button moved off from where it went down, on a block with files.
    fn grab(&mut self) {
        let (offer, answer) = oneshot::channel();
        self.grab = Some(Grab::Asked(answer));
        self.ask(Input::Grab {
            at: self.pressed,
            offer,
        });
    }

    /// The desktop is done with the drag. Another app may still be reading the files.
    fn dragged(&mut self) {
        self.grab = None;
    }

    fn dropped(&mut self, files: &ExternalPaths, at: Point<Pixels>) {
        self.ask(Input::Drop {
            at: Some(self.cell(at)),
            files: files.paths().to_vec(),
        });
    }

    /// Whether the program takes the mouse, for its pointer to look the part.
    fn pointer(&self) -> CursorStyle {
        if self.link().is_some() {
            return CursorStyle::PointingHand;
        }
        let terminal = self.grid.as_ref().map(Grid::terminal);
        match terminal.map(|terminal| terminal.is_mouse_tracking()) {
            Some(Ok(true)) => CursorStyle::Arrow,
            _ => CursorStyle::IBeam,
        }
    }

    /// Fit the terminal to the window.
    fn fit(&mut self, bounds: Bounds<Pixels>, window: &Window) -> Result<()> {
        let scale = window.scale_factor();
        if self.metrics.as_ref().is_none_or(|(at, _)| *at != scale) {
            let metrics = Metrics::new(
                self.family.clone(),
                self.font_size,
                scale,
                window.text_system(),
            )?;
            self.metrics = Some((scale, metrics));
        }
        let (_, metrics) = self.metrics.as_ref().context("just measured")?;
        self.origin = bounds.origin + point(PADDING, PADDING);

        let cell = metrics.cell;
        let count =
            |room: Pixels, each: Pixels| ((room - PADDING * 2.) / each).floor().max(1.) as u16;
        let pixels = |length: Pixels| (length.as_f32() * scale).round() as u32;
        let size = Size {
            columns: count(bounds.size.width, cell.width),
            rows: count(bounds.size.height, cell.height),
            cell: (pixels(cell.width), pixels(cell.height)),
        };
        if self.size == Some(size) {
            return Ok(());
        }

        self.size = Some(size);
        self.link.size.send_replace((size.columns, size.rows));
        self.ask(Input::Claim);
        if let Some(grid) = &mut self.grid {
            grid.resize(size)?;
        }
        Ok(())
    }

    /// Move pictures on, and draw again when the next one of them moves.
    fn play(&mut self, cx: &mut Context<Self>) -> Result<()> {
        let now = self.opened.elapsed();
        let Some(grid) = &mut self.grid else {
            return Ok(());
        };
        let Some(due) = grid.play(now)? else {
            return Ok(());
        };
        if self.playing {
            return Ok(());
        }

        self.playing = true;
        let wait = due.saturating_sub(now).max(SHORTEST_FRAME);
        cx.spawn(async move |view, cx| {
            cx.background_executor().timer(wait).await;
            // Fails once the window is gone.
            let _ = view.update(cx, |view, cx| {
                view.playing = false;
                cx.notify();
            });
        })
        .detach();
        Ok(())
    }

    /// Show what a program has redrawn once it takes too long.
    fn wait(&mut self, cx: &mut Context<Self>) -> Result<()> {
        let held = self.grid.as_ref().map_or(Ok(None), Grid::held)?;
        let Some(left) = held.filter(|_| !self.waiting) else {
            return Ok(());
        };

        self.waiting = true;
        cx.spawn(async move |view, cx| {
            cx.background_executor().timer(left).await;
            // Fails once the window is gone.
            let _ = view.update(cx, |view, cx| {
                view.waiting = false;
                cx.notify();
            });
        })
        .detach();
        Ok(())
    }

    /// Draw again when a blinking cursor next goes or comes.
    fn blink(&mut self, cx: &mut Context<Self>) -> Result<()> {
        let Some(grid) = &mut self.grid else {
            return Ok(());
        };
        if self.blinking || !grid.blinks() {
            return Ok(());
        }

        self.blinking = true;
        let left = until_beat(self.lit.elapsed());
        cx.spawn(async move |view, cx| {
            cx.background_executor().timer(left).await;
            // Fails once the window is gone.
            let _ = view.update(cx, |view, cx| {
                view.blinking = false;
                cx.notify();
            });
        })
        .detach();
        Ok(())
    }

    fn paint(&mut self, bounds: Bounds<Pixels>, window: &mut Window) -> Result<()> {
        let link = self.link();
        let (Some(grid), Some((_, metrics))) = (&mut self.grid, &self.metrics) else {
            return Ok(());
        };
        grid.beat(beat(self.lit.elapsed()));
        let frame = grid.frame(focus(window))?.clone();
        self.gallery.hang(&frame.pictures, grid, window)?;
        window.paint_quad(fill(bounds, hsla(frame.background)));

        let mut brush = Brush {
            metrics,
            origin: self.origin,
            window,
        };
        brush.pictures(&frame, Layer::BelowBackground, &self.gallery)?;
        for (y, row) in frame.rows.iter().enumerate() {
            brush.fills(y, row);
        }
        brush.pictures(&frame, Layer::BelowText, &self.gallery)?;
        if let Some(cursor) = &frame.cursor {
            brush.cursor(cursor);
        }
        for (y, row) in frame.rows.iter().enumerate() {
            for ruled in &row.rules {
                brush.rule(y, ruled);
            }
            for word in &row.words {
                brush.word(y, word)?;
            }
        }
        for (row, columns) in link.iter().flat_map(|link| &link.pieces) {
            let ruled = Ruled {
                rule: Rule::Under(Underline::Single),
                columns: columns.clone(),
                color: self.theme.text,
            };
            brush.rule((*row).into(), &ruled);
        }
        brush.pictures(&frame, Layer::AboveText, &self.gallery)
    }
}

/// What is shown over the terminal.
impl View {
    fn line(&self) -> Div {
        let line = div().absolute();
        // A search is mostly after what is at the bottom.
        let line = match self.bar {
            Some(Bar::Find(_)) => line.top_0().right_0(),
            _ => line.bottom_0().left_0(),
        };
        line.px_2()
            .border_1()
            .border_color(hsla(self.theme.text))
            .bg(hsla(self.theme.background))
            .text_color(hsla(self.theme.text))
    }

    fn problem(&self) -> Hsla {
        hsla(self.theme.palette.get(&RED).copied().unwrap_or(PROBLEM))
    }

    fn lines(&self, bar: &Bar) -> Vec<String> {
        match bar {
            Bar::Find(needle) => {
                let found = self.grid.as_ref().and_then(|grid| grid.found().ok());
                let Found { at, of } = found.unwrap_or_default();
                vec![format!("Find: {needle}▏ {at}/{of}")]
            }
            Bar::Paste(text) => {
                let count = text.lines().count();
                let shown = text.lines().take(LINES_SHOWN).map(Into::into);
                let more = (count > LINES_SHOWN).then(|| "…".into());
                let plural = if count == 1 { "" } else { "s" };
                let question = format!("Paste {count} line{plural}? Enter: yes, Escape: no");
                shown.chain(more).chain([question]).collect()
            }
        }
    }
}

impl Focusable for View {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for View {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let page = div()
            .id("terminal")
            .size_full()
            .bg(hsla(self.theme.background))
            .cursor(self.pointer())
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|view, event: &gpui::KeyDownEvent, window, cx| {
                let action = if event.is_held {
                    Action::Repeat
                } else {
                    Action::Press
                };
                view.key(action, &event.keystroke, window, cx);
            }))
            .on_key_up(cx.listener(|view, event: &gpui::KeyUpEvent, window, cx| {
                view.key(Action::Release, &event.keystroke, window, cx);
            }))
            .on_modifiers_changed(cx.listener(
                |view, event: &gpui::ModifiersChangedEvent, _, cx| {
                    view.held(&event.modifiers, cx);
                },
            ))
            .on_drop(cx.listener(|view, files: &ExternalPaths, window, _| {
                view.dropped(files, window.mouse_position());
            }));
        let page = match self.part {
            Some(part) if part.role == Role::Browser => page
                .on_drag(Dragged(cx.weak_entity()), |dragged: &Dragged, _, _, cx| {
                    // Fails once the window is gone.
                    let _ = dragged.0.update(cx, |view, _| view.grab());
                    cx.new(|_| Empty)
                })
                .external_drag_payload(|dragged: &Dragged, _, cx| {
                    let files = dragged
                        .0
                        .update(cx, |view, _| view.grab.as_mut()?.payload());
                    files.ok()?
                }),
            _ => page,
        };
        if let Stream::Failed(why) = &self.stream {
            return page.p_4().text_color(self.problem()).child(why.clone());
        }

        // A bar waits for keys, so it goes first.
        let line = match (&self.bar, &self.notice) {
            (Some(bar), _) => Some(self.line().children(self.lines(bar))),
            (None, Some(Notice::Sending)) => Some(self.line().child(SENDING)),
            (None, Some(Notice::Copying(what) | Notice::Said(what))) => {
                Some(self.line().child(what.clone()))
            }
            (None, Some(Notice::Failed(why))) => {
                Some(self.line().text_color(self.problem()).child(why.clone()))
            }
            (None, None) => None,
        };
        let (fitted, painted) = (cx.entity(), cx.entity());
        let screen = canvas(
            move |bounds, window, cx| fitted.update(cx, |view, _| view.fit(bounds, window)).err(),
            move |bounds, failed, window, cx| {
                listen_to_mouse(&painted, bounds, window);
                let drawn = match failed {
                    Some(err) => Err(err),
                    None => painted.update(cx, |view, cx| {
                        view.play(cx)?;
                        view.wait(cx)?;
                        view.paint(bounds, window)?;
                        view.blink(cx)
                    }),
                };
                if let Err(err) = drawn {
                    eprintln!("rextile-term: drawing: {err:#}");
                }
            },
        )
        .size_full();
        page.child(screen).children(line)
    }
}

/// Of the whole window, as a drag that leaves the terminal goes on.
fn listen_to_mouse(view: &Entity<View>, bounds: Bounds<Pixels>, window: &mut Window) {
    let pressed = view.clone();
    window.on_mouse_event(move |event: &MouseDownEvent, phase, window, cx| {
        let Some(button) = button(event.button).filter(|_| phase == DispatchPhase::Bubble) else {
            return;
        };
        if bounds.contains(&event.position) {
            pressed.update(cx, |view, cx| {
                let motion = Motion::Press(button);
                view.mouse(motion, event.position, &event.modifiers, window, cx);
            });
        }
    });
    let released = view.clone();
    window.on_mouse_event(move |event: &MouseUpEvent, phase, window, cx| {
        let Some(button) = button(event.button).filter(|_| phase == DispatchPhase::Bubble) else {
            return;
        };
        released.update(cx, |view, cx| {
            let motion = Motion::Release(button);
            view.mouse(motion, event.position, &event.modifiers, window, cx);
        });
    });
    let moved = view.clone();
    window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
        if phase == DispatchPhase::Bubble {
            moved.update(cx, |view, cx| {
                view.mouse(Motion::Move, event.position, &event.modifiers, window, cx);
            });
        }
    });
    let ended = view.clone();
    window.on_mouse_event(move |event: &FileDropEvent, phase, _, cx| {
        if phase == DispatchPhase::Bubble && matches!(event, FileDropEvent::Ended) {
            ended.update(cx, |view, _| view.dragged());
        }
    });
    let turned = view.clone();
    window.on_mouse_event(move |event: &ScrollEvent, phase, window, cx| {
        if phase == DispatchPhase::Bubble {
            turned.update(cx, |view, cx| view.wheel(event, window, cx));
        }
    });
}

pub fn scheme(appearance: WindowAppearance) -> Scheme {
    match appearance {
        WindowAppearance::Light | WindowAppearance::VibrantLight => Scheme::Light,
        WindowAppearance::Dark | WindowAppearance::VibrantDark => Scheme::Dark,
    }
}

fn report(what: &str, done: Result<()>) {
    if let Err(err) = done {
        eprintln!("rextile-term: {what}: {err:#}");
    }
}

fn focus(window: &Window) -> Focus {
    if window.is_window_active() {
        Focus::Here
    } else {
        Focus::Elsewhere
    }
}

/// Of a cursor that has blinked for so long.
fn beat(lit: Duration) -> Beat {
    if (lit.as_millis() / BLINK.as_millis()).is_multiple_of(2) {
        Beat::On
    } else {
        Beat::Off
    }
}

fn until_beat(lit: Duration) -> Duration {
    let since = lit.as_millis() % BLINK.as_millis();
    BLINK - Duration::from_millis(since as u64)
}

fn button(button: MouseButton) -> Option<Button> {
    match button {
        MouseButton::Left => Some(Button::Left),
        MouseButton::Right => Some(Button::Right),
        MouseButton::Middle => Some(Button::Middle),
        MouseButton::Navigate(_) => None,
    }
}

fn is_dragged_past(grid: &Grid) -> bool {
    grid.dragging_past().unwrap_or(false)
}

/// Put a program's copy where it asks.
fn put(copy: Copy, cx: &mut App) {
    let item = ClipboardItem::new_string(copy.text);
    match copy.to {
        ClipboardLocation::Standard => cx.write_to_clipboard(item),
        ClipboardLocation::Selection | ClipboardLocation::Primary => cx.write_to_primary(item),
    }
}

/// Paints in cells.
struct Brush<'a> {
    metrics: &'a Metrics,
    /// The top left of the first cell.
    origin: Point<Pixels>,
    window: &'a mut Window,
}

impl Brush<'_> {
    fn at(&self, column: u16, row: usize) -> Point<Pixels> {
        let cell = self.metrics.cell;
        self.origin + point(cell.width * f32::from(column), cell.height * row)
    }

    fn cells(&self, columns: &std::ops::Range<u16>, row: usize) -> Bounds<Pixels> {
        let cell = self.metrics.cell;
        let width = cell.width * f32::from(columns.end - columns.start);
        Bounds::new(self.at(columns.start, row), size(width, cell.height))
    }

    fn fills(&mut self, y: usize, row: &Row) {
        for filled in &row.fills {
            let bounds = self.cells(&filled.columns, y);
            self.window.paint_quad(fill(bounds, hsla(filled.color)));
        }
    }

    fn pictures(&mut self, frame: &Frame, layer: Layer, gallery: &Gallery) -> Result<()> {
        for picture in &frame.pictures {
            if picture.layer != layer {
                continue;
            }
            if let Some(image) = gallery.image(picture) {
                self.picture(picture, image)?;
            }
        }
        Ok(())
    }

    fn picture(&mut self, picture: &Picture, image: Arc<RenderImage>) -> Result<()> {
        let scale = self.window.scale_factor();
        let length = |pixels: u32| px(pixels as f32 / scale);
        let cell = self.metrics.cell;
        let (column, row) = picture.cell;
        let (left, top) = picture.offset;
        let place = Bounds::new(
            self.origin
                + point(
                    cell.width * column as f32 + length(left),
                    cell.height * row as f32 + length(top),
                ),
            size(length(picture.size.0), length(picture.size.1)),
        );

        // The whole image is drawn, cut to the piece: gpui would round a piece to whole pixels of
        // the image, and pieces next to each other wouldn't meet.
        let whole = image.size(0);
        let across = place.size.width / picture.piece.0.max(1) as f32;
        let down = place.size.height / picture.piece.1.max(1) as f32;
        let start = point(across * picture.from.0 as f32, down * picture.from.1 as f32);
        let bounds = Bounds::new(
            place.origin - start,
            size(across * whole.width.0 as f32, down * whole.height.0 as f32),
        );
        self.window
            .with_content_mask(Some(ContentMask { bounds: place }), |window| {
                window.paint_image(bounds, bounds, Corners::default(), image, 0, false)
            })
    }

    fn cursor(&mut self, cursor: &Cursor) {
        let mut bounds = self.cells(&cursor.columns, cursor.row.into());
        let color = hsla(cursor.color);
        let stroke = self.metrics.stroke;
        let quad = match cursor.shape {
            Shape::Hollow => outline(bounds, color, BorderStyle::Solid),
            Shape::Block => fill(bounds, color),
            Shape::Bar => {
                bounds.size.width = stroke;
                fill(bounds, color)
            }
            Shape::Underline => {
                bounds.origin.y += bounds.size.height - stroke;
                bounds.size.height = stroke;
                fill(bounds, color)
            }
        };
        self.window.paint_quad(quad);
    }

    fn rule(&mut self, y: usize, ruled: &Ruled) {
        let Metrics {
            baseline, stroke, ..
        } = *self.metrics;
        let color = hsla(ruled.color);
        let cells = self.cells(&ruled.columns, y);
        let mut line = |from_top: Pixels| {
            let mut line = cells;
            line.origin.y += from_top;
            line.size.height = stroke;
            self.window.paint_quad(fill(line, color));
        };

        let under = baseline + stroke;
        match ruled.rule {
            Rule::Over => line(px(0.)),
            Rule::Through => line(baseline * 0.7),
            Rule::Under(Underline::Double) => {
                line(under);
                line(under + stroke * 2.);
            }
            Rule::Under(Underline::Curly) => {
                let style = UnderlineStyle {
                    thickness: stroke,
                    color: Some(color),
                    wavy: true,
                };
                let from = cells.origin + point(px(0.), under);
                self.window.paint_underline(from, cells.size.width, &style);
            }
            Rule::Under(broken @ (Underline::Dotted | Underline::Dashed)) => {
                for column in ruled.columns.clone() {
                    for mark in self.metrics.marks(broken) {
                        let from = self.at(column, y) + point(mark.start, under);
                        let mark = Bounds::new(from, size(mark.end - mark.start, stroke));
                        self.window.paint_quad(fill(mark, color));
                    }
                }
            }
            Rule::Under(_) => line(under),
        }
    }

    fn word(&mut self, y: usize, word: &Word) -> Result<()> {
        let metrics = self.metrics;
        let mut color = hsla(word.look.color);
        if word.look.strength == Strength::Faint {
            color = color.opacity(FAINT);
        }
        let run = TextRun {
            len: word.text.len(),
            font: metrics.font(word),
            color,
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let text = self.window.text_system().clone();
        let layout = text.layout_line(word.text.as_str(), metrics.size, &[run], None);

        let start = self.at(0, y) + point(px(0.), metrics.baseline);
        let glyphs = || {
            let runs = layout.runs.iter();
            runs.flat_map(|run| run.glyphs.iter().map(|glyph| (run.font_id, glyph)))
        };
        let shaped = glyphs().map(|(_, glyph)| (word.column(glyph.index), glyph.position.x));
        let places = place(shaped, metrics.cell.width);
        for ((font, glyph), x) in glyphs().zip(places) {
            let at = start + point(x, glyph.position.y);
            if glyph.is_emoji {
                self.window.paint_emoji(at, font, glyph.id, metrics.size)?;
            } else {
                self.window
                    .paint_glyph(at, font, glyph.id, metrics.size, color)?;
            }
        }
        Ok(())
    }
}

fn mods(held: &Modifiers) -> Mods {
    [
        (held.shift, Mods::SHIFT),
        (held.control, Mods::CTRL),
        (held.alt, Mods::ALT),
        (held.platform, Mods::SUPER),
    ]
    .into_iter()
    .filter(|(held, _)| *held)
    .fold(Mods::empty(), |all, (_, one)| all | one)
}

fn hsla(RgbColor { r, g, b }: RgbColor) -> Hsla {
    let [r, g, b] = [r, g, b].map(|part| f32::from(part) / 255.);
    Rgba { r, g, b, a: 1. }.into()
}

#[cfg(test)]
mod tests {
    use hegel::generators::integers;

    use super::*;

    /// It stays for a beat after anything happens, then goes; each wait ends as the beat turns.
    #[hegel::test]
    fn a_cursor_blinks_from_when_it_was_lit(tc: hegel::TestCase) {
        assert_eq!(beat(Duration::ZERO), Beat::On);
        let lit = Duration::from_millis(tc.draw(integers::<u32>()).into());
        let turned = lit + until_beat(lit);
        assert!(turned > lit);
        assert_ne!(beat(turned), beat(lit));
    }
}
