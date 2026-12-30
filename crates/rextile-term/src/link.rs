//! The block's side of a window: its stream and what is typed into it. It outlives its
//! connection, and picks up where it left off once Rex is back.

use std::{
    path::{Path, PathBuf},
    time::Duration,
};

use anyhow::{Context, Result, bail, ensure};
use rex_client::{
    Server,
    control::{Block, Control, Refusal, Role},
    data,
    event::Event,
    link::{Signal, link},
    steady::{Next, Rex, Steady},
};
use rextile_pane::{
    call::Call,
    drag::{Files, News, Offer, Part, Place, Role as Drags, part},
    ipc::{self, Open, Request},
    leader::{self, Binding, Chosen},
    operate::{Asked as Tasks, Task},
    session::{Change, arrival, change, labels},
};
use rextile_vt::{
    copying::Operation,
    drag::Cell,
    theme::{RgbColor, Theme},
};
use rextile_wm::{model::Labels, wm};
use serde_json::{Value, json};
use tokio::sync::{mpsc, oneshot, watch};

/// Most updates held for the window. A program that writes faster than it draws waits.
pub const HELD: usize = 64;
/// Rex's limit for a file it pastes.
const LARGEST_UPLOAD: u64 = 100 << 20;
/// How long a window's size must stay before the daemon is told of it: a border being dragged
/// changes it many times.
const STILL: Duration = Duration::from_millis(100);

/// What the window learns of the block, in order.
#[derive(Debug, PartialEq)]
pub enum Update {
    /// A new stream, which starts with a snapshot. The nonce marks Rex's own messages in it.
    Started {
        nonce: u64,
    },
    Bytes(Vec<u8>),
    /// Whether what is shown is live.
    Live(bool),
    /// Where the block is: `None` if that isn't known.
    Labels(Option<Labels>),
    /// How it takes part in drags.
    Part(Part),
    Sent(Upload),
    /// How far a drag's files are.
    Copying(String),
    /// They are here, or won't come.
    Copied,
    /// Something the user asked for is done.
    Said(String),
    /// Why something the user asked for wasn't done.
    Failed(String),
    /// For the window's copy mode.
    Operate(Operation),
    /// Take the next keys for these.
    Lead(Vec<Binding>),
    /// The daemon no longer waits for them.
    Led,
    /// The block is gone; nothing follows.
    Closed,
}

/// How far a file sent to the block's machine is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Upload {
    Begun,
    /// Rex has pasted its path.
    Done,
}

/// What the window asks of the block.
#[derive(Debug)]
pub enum Input {
    Typed(String),
    /// Text, for Rex to mark as a paste where the program wants that.
    Paste(String),
    /// An image, which the program is given as a file on its own machine.
    Image {
        name: String,
        bytes: Vec<u8>,
    },
    /// The files at a cell, for a drag. Dropped unanswered if there are none.
    Grab {
        at: Cell,
        offer: oneshot::Sender<Offer>,
    },
    /// Files of this machine that were dropped at a cell, or pasted.
    Drop {
        at: Option<Cell>,
        files: Vec<PathBuf>,
    },
    /// A link the user clicked.
    Open(String),
    /// Have the window manager's binds off until the user chose what to run.
    Lead(oneshot::Receiver<Chosen>),
    /// Own the block, at the window's size and in its colors.
    Claim,
}

/// Columns and rows.
pub type Cells = (u16, u16);

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Extent {
    pub cells: Cells,
    /// A cell's width and height in pixels, once known.
    pub cell: Option<(u32, u32)>,
}

impl From<Cells> for Extent {
    fn from(cells: Cells) -> Self {
        Self { cells, cell: None }
    }
}

/// A window's ends of the link.
pub struct Ends {
    pub updates: mpsc::Receiver<Update>,
    pub input: mpsc::UnboundedSender<Input>,
    pub size: watch::Sender<Extent>,
    pub theme: watch::Sender<Theme>,
}

/// How the window shows the block.
#[derive(Clone)]
struct Looks {
    size: watch::Receiver<Extent>,
    theme: watch::Receiver<Theme>,
}

/// Follow `block` until it closes or the window's ends are dropped. Needs a Tokio runtime.
pub fn follow(server: Server, block: Block, size: Cells, theme: Theme) -> Ends {
    let (updates, received) = mpsc::channel(HELD);
    let (input, asked) = mpsc::unbounded_channel();
    let (sized, size) = watch::channel(Extent::from(size));
    let (themed, theme) = watch::channel(theme);
    let looks = Looks { size, theme };
    let (control, to) = watch::channel(None);
    let (moved, asked_of) = watch::channel(block.clone());
    let (taking, part) = watch::channel(None);
    let asker = Asker {
        server: server.clone(),
        block: asked_of,
        part,
        control: to,
        looks: looks.clone(),
        updates: updates.downgrade(),
    };
    tokio::spawn(asker.answer(asked));
    tokio::spawn(tell_resizes(looks.size.clone()));
    tokio::spawn(take_tasks(
        block.id.clone(),
        updates.downgrade(),
        looks.size.clone(),
    ));
    let link = Link {
        server,
        block,
        moved,
        part: taking,
        looks,
        control,
        updates,
        stream: Steady::default(),
    };
    tokio::spawn(link.run());
    Ends {
        updates: received,
        input,
        size: sized,
        theme: themed,
    }
}

/// What the window asks, in order.
struct Asked {
    asked: mpsc::UnboundedReceiver<Input>,
    /// Taken out already.
    next: Option<Input>,
}

impl Asked {
    /// The next thing asked. What was typed meanwhile comes as one: a distant Rex takes a while
    /// to answer each, and a touchpad scrolls faster.
    async fn next(&mut self) -> Option<Input> {
        let mut input = match self.next.take() {
            Some(input) => input,
            None => self.asked.recv().await?,
        };
        while let Input::Typed(text) = &mut input {
            match self.asked.try_recv() {
                Ok(Input::Typed(more)) => text.push_str(&more),
                Ok(other) => {
                    self.next = Some(other);
                    break;
                }
                Err(_) => break,
            }
        }
        Some(input)
    }
}

/// Does what the window asks.
#[derive(Clone)]
struct Asker {
    server: Server,
    block: watch::Receiver<Block>,
    part: watch::Receiver<Option<Part>>,
    control: watch::Receiver<Option<Control>>,
    looks: Looks,
    /// Weak: the updates end with the link.
    updates: mpsc::WeakSender<Update>,
}

impl Asker {
    /// In order, but for files: typing goes on while one is sent. What is typed while Rex is
    /// away is dropped: held, it would land in whatever runs once Rex is back.
    async fn answer(mut self, asked: mpsc::UnboundedReceiver<Input>) {
        let mut asked = Asked { asked, next: None };
        while let Some(input) = asked.next().await {
            let control = self.control.borrow().clone();
            match (input, control) {
                (Input::Typed(text), Some(control)) => {
                    if self.write(&control, &text).await.is_err() {
                        return;
                    }
                }
                (Input::Claim, Some(control)) => {
                    let block = self.block.borrow().clone();
                    let _ = claim(&control, &block, &self.looks).await;
                }
                (Input::Typed(_) | Input::Claim | Input::Grab { .. }, None) => {}
                (Input::Lead(chosen), _) => {
                    let asker = self.clone();
                    tokio::spawn(async move { asker.lead(chosen).await });
                }
                (Input::Open(url), _) => {
                    let asker = self.clone();
                    tokio::spawn(async move { asker.open(url).await });
                }

                (Input::Paste(text), Some(control)) => {
                    if let Err(err) = self.paste(&control, &text).await {
                        self.tell(Update::Failed(format!("Can't paste: {err:#}")))
                            .await;
                    }
                }
                (Input::Image { name, bytes }, Some(control)) => {
                    let asker = self.clone();
                    tokio::spawn(async move {
                        asker.tell(Update::Sent(Upload::Begun)).await;
                        let sent = asker.upload(&control, &name, &bytes).await;
                        let sent = sent.context("Can't paste the image");
                        asker
                            .conclude(sent.map(|()| Update::Sent(Upload::Done)))
                            .await;
                    });
                }
                (Input::Grab { at, offer }, Some(control)) => {
                    let asker = self.clone();
                    tokio::spawn(async move { asker.grab(control, at, offer).await });
                }
                (Input::Drop { at, files }, Some(control)) => {
                    let asker = self.clone();
                    tokio::spawn(async move {
                        let put = asker.put(control, at, &files).await;
                        asker.conclude(put).await;
                    });
                }
                (Input::Paste(_) | Input::Image { .. } | Input::Drop { .. }, None) => {
                    self.tell(Update::Failed("Can't paste: Rex is away".into()))
                        .await;
                }
            }
        }
    }

    /// Type into the block. Refused while its tab moves to another session: sent again once the
    /// link follows. Fails once the link has ended.
    async fn write(
        &mut self,
        control: &Control,
        text: &str,
    ) -> Result<(), watch::error::RecvError> {
        loop {
            let block = self.block.borrow_and_update().clone();
            let written = control
                .terminal::<Value>(&block, "write", json!({"data": text}))
                .await;
            // Lost: the stream's end tells what became of the block.
            if !written.is_err_and(|err| err.is::<Refusal>()) {
                return Ok(());
            }
            self.block.changed().await?;
        }
    }

    async fn paste(&self, control: &Control, text: &str) -> Result<()> {
        let block = self.block.borrow().clone();
        let args = json!({"parts": [{"paste": text}]});
        control
            .terminal::<Value>(&block, "input", args)
            .await
            .map(drop)
    }

    async fn upload(&self, control: &Control, name: &str, bytes: &[u8]) -> Result<()> {
        let block = self.block.borrow().clone();
        data::upload(&self.server, control, &block, name, bytes).await
    }

    fn files(&self, control: Control, place: Place) -> Files {
        Files {
            control,
            block: self.block.borrow().clone(),
            server: self.server.clone(),
            place,
        }
    }

    /// The files of a drag that begins at `at`.
    async fn grab(&self, control: Control, at: Cell, offer: oneshot::Sender<Offer>) {
        let Some(part) = *self.part.borrow() else {
            return;
        };
        let (news, mut told) = mpsc::unbounded_channel();
        match self.files(control, part.place).grab(at, news).await {
            Ok(Some(found)) => {
                // Fails if the drag is over, which stops what the offer has.
                if let Err(late) = offer.send(found) {
                    late.withdraw();
                }
            }
            Ok(None) => {}
            Err(err) => self.tell(Update::Failed(format!("{err:#}"))).await,
        }
        while let Some(news) = told.recv().await {
            self.tell(match news {
                News::Copying(what) => Update::Copying(what),
                News::Copied => Update::Copied,
                News::Trouble(why) => Update::Failed(why),
            })
            .await;
        }
        // It may have been stopped halfway.
        self.tell(Update::Copied).await;
    }

    /// Give the block files dropped at `at`: a browser copies them, any other program gets their
    /// paths.
    async fn put(&self, control: Control, at: Option<Cell>, files: &[PathBuf]) -> Result<Update> {
        let part = *self.part.borrow();
        let part = part.context("Rex doesn't tell where the pane is")?;
        if part.role == Drags::Browser {
            let said = self.files(control, part.place).put(at, files).await?;
            return Ok(said.map_or(Update::Sent(Upload::Done), Update::Said));
        }

        if part.place == Place::Here {
            self.paste(&control, &words(files)).await?;
            return Ok(Update::Sent(Upload::Done));
        }
        self.tell(Update::Sent(Upload::Begun)).await;
        for file in files {
            let (name, bytes) = read_file(file).await?;
            self.upload(&control, &name, &bytes)
                .await
                .with_context(|| format!("Can't send {name}"))?;
        }
        Ok(Update::Sent(Upload::Done))
    }

    /// As a program in the block would with `rex open`: the daemon knows where links lead.
    async fn open(&self, url: String) {
        let block = self.block.borrow().id.clone();
        let failed = format!("Can't open {url}");
        let open = Request::Open(Open {
            block,
            url,
            back: None,
        });
        if let Err(err) = ipc::send(&open).await.context(failed) {
            self.tell(Update::Failed(format!("{err:#}"))).await;
        }
    }

    async fn lead(&self, chosen: oneshot::Receiver<Chosen>) {
        let block = self.block.borrow().id.clone();
        let done = leader::wait(block, chosen).await;
        self.tell(Update::Led).await;
        if let Err(err) = done {
            self.tell(Update::Failed(format!("{err:#}"))).await;
        }
    }

    async fn conclude(&self, done: Result<Update>) {
        self.tell(done.unwrap_or_else(|err| Update::Failed(format!("{err:#}"))))
            .await;
    }

    async fn tell(&self, update: Update) {
        if let Some(updates) = self.updates.upgrade() {
            // Fails once the window is gone.
            let _ = updates.send(update).await;
        }
    }
}

/// Paths as words of a shell, ready for more.
fn words(files: &[PathBuf]) -> String {
    let quote = |file: &PathBuf| format!("'{}' ", file.to_string_lossy().replace('\'', r"'\''"));
    files.iter().map(quote).collect()
}

async fn read_file(file: &Path) -> Result<(String, Vec<u8>)> {
    let name = file.file_name().context("a file without a name")?;
    let name = name.to_string_lossy().into_owned();
    let about = tokio::fs::metadata(file)
        .await
        .with_context(|| format!("Can't read {name}"))?;
    ensure!(about.is_file(), "Can't send {name}: it isn't a file");
    ensure!(
        about.len() <= LARGEST_UPLOAD,
        "Can't send {name}: Rex takes up to {} MiB",
        LARGEST_UPLOAD >> 20
    );
    let bytes = tokio::fs::read(file)
        .await
        .with_context(|| format!("Can't read {name}"))?;
    Ok((name, bytes))
}

/// Tell the daemon of the window's new sizes, where the window manager doesn't.
async fn tell_resizes(mut size: watch::Receiver<Extent>) {
    if !wm::find().is_ok_and(|wm| wm.misses_resizes()) {
        return;
    }
    while size.changed().await.is_ok() {
        while let Ok(changed) = tokio::time::timeout(STILL, size.changed()).await {
            if changed.is_err() {
                return;
            }
        }
        // The daemon may be away.
        let _ = ipc::send(&Request::Resized).await;
    }
}

/// Pass on what the daemon asks of the window, until that is gone.
async fn take_tasks(
    block: String,
    updates: mpsc::WeakSender<Update>,
    mut size: watch::Receiver<Extent>,
) {
    let mut asked = Tasks::of(block);
    let pass = async {
        loop {
            let update = match asked.next().await {
                Task::Copying(operation) => Update::Operate(operation),
                Task::Lead { bindings } => Update::Lead(bindings),
            };
            if let Some(updates) = updates.upgrade() {
                // Fails once the window is gone.
                let _ = updates.send(update).await;
            }
        }
    };
    let gone = async { while size.changed().await.is_ok() {} };
    tokio::select! {
        () = pass => {}
        () = gone => {}
    }
}

/// Own the block, taking it from any other client, and have it look as the window does.
async fn claim(control: &Control, block: &Block, looks: &Looks) -> Result<()> {
    let owned = json!({"session_id": block.session, "block_ids": [block.id]});
    control.call::<Value>("session.own_block", owned).await?;

    let Extent { cells, cell } = *looks.size.borrow();
    control.resize(block, cells, cell).await?;
    // Rex answers programs that ask for the colors.
    let colors = colors(&looks.theme.borrow());
    control
        .terminal::<Value>(block, "set_theme", colors)
        .await?;
    Ok(())
}

/// Colors as Rex takes them.
fn colors(theme: &Theme) -> Value {
    let hex = |RgbColor { r, g, b }: RgbColor| format!("#{r:02x}{g:02x}{b:02x}");
    let palette = theme.palette.iter();
    let palette: Vec<String> = palette
        .map(|(index, &color)| format!("{index}={}", hex(color)))
        .collect();
    json!({
        "foreground": hex(theme.text),
        "background": hex(theme.background),
        "cursor": hex(theme.cursor.unwrap_or(theme.text)),
        "palette": palette,
    })
}

/// The window or the block is gone.
struct Dropped;

struct Link {
    server: Server,
    block: Block,
    /// The block, for the asker: its session changes when its tab moves to another.
    moved: watch::Sender<Block>,
    part: watch::Sender<Option<Part>>,
    looks: Looks,
    /// The connection to Rex; `None` while it is away.
    control: watch::Sender<Option<Control>>,
    updates: mpsc::Sender<Update>,
    stream: Steady,
}

impl Link {
    async fn run(mut self) {
        // Its only failure: nobody is left to tell.
        let _ = self.relay().await;
    }

    async fn relay(&mut self) -> Result<(), Dropped> {
        let mut signals = link(self.server.clone(), Role::Other);
        let updates = self.updates.clone();
        loop {
            let rex = match *self.control.borrow() {
                Some(_) => Rex::Up,
                None => Rex::Away,
            };
            tokio::select! {
                signal = signals.recv() => match signal {
                    Some(signal) => self.signal(signal).await?,
                    None => return Ok(()),
                },
                next = self.stream.next(rex) => match next {
                    Next::Bytes(bytes) => self.tell(Update::Bytes(bytes)).await?,
                    Next::BlockClosed => self.moved_on().await?,
                    Next::Dropped => self.tell(Update::Live(false)).await?,
                    Next::Due => match self.open().await {
                        Ok(()) => self.tell(Update::Live(true)).await?,
                        Err(err) if err.is::<Refusal>() => self.moved_on().await?,
                        // Due again later.
                        Err(_) => {}
                    },
                },
                () = updates.closed() => return Err(Dropped),
            }
        }
    }

    /// The block left its session: follow it to the one its tab moved to. Without one it is
    /// closed.
    async fn moved_on(&mut self) -> Result<(), Dropped> {
        let control = self.control.borrow().clone();
        let session = match &control {
            Some(control) => arrival(control, &self.block).await.ok().flatten(),
            None => None,
        };
        let (Some(control), Some(session)) = (control, session) else {
            self.tell(Update::Closed).await?;
            return Err(Dropped);
        };

        self.block.session = session;
        self.moved.send_replace(self.block.clone());
        // If it fails, the block is claimed again once the window resizes or gains focus.
        let _ = self.attach(&control).await;
        self.describe(&control).await?;
        self.stream.restart();
        self.tell(Update::Live(false)).await
    }

    async fn tell(&self, update: Update) -> Result<(), Dropped> {
        self.updates.send(update).await.map_err(|_| Dropped)
    }

    async fn signal(&mut self, signal: Signal) -> Result<(), Dropped> {
        match signal {
            Signal::Up(control) => {
                // If it fails, opening the stream says why.
                let _ = self.attach(&control).await;
                // First, as what is typed until then is dropped.
                self.control.send_replace(Some(control.clone()));
                self.describe(&control).await?;
                self.stream.hurry();
                if self.stream.is_open() {
                    self.tell(Update::Live(true)).await?;
                }
            }
            Signal::Down => {
                self.control.send_replace(None);
                self.tell(Update::Live(false)).await?;
            }
            Signal::Event(event) => self.event(&event).await?,
            Signal::Unreachable(_) => {}
        }
        Ok(())
    }

    async fn event(&self, event: &Value) -> Result<(), Dropped> {
        let Some(control) = self.control.borrow().clone() else {
            return Ok(());
        };
        if let Some(call) = Call::of(&Event::of(event)) {
            tokio::spawn(open(call, control, self.block.id.clone()));
            return Ok(());
        }
        // The program's title is in its output.
        if change(event, &self.block) == Some(Change::Labels) {
            self.label(&control).await?;
        }
        Ok(())
    }

    async fn label(&self, control: &Control) -> Result<(), Dropped> {
        // Kept as they were if the view is gone, as when the session closes.
        match labels(control, &self.block).await {
            Ok(labels) => self.tell(Update::Labels(labels)).await,
            Err(_) => Ok(()),
        }
    }

    async fn attach(&self, control: &Control) -> Result<()> {
        let session = json!({"session_id": self.block.session});
        control.call::<Value>("session.attach", session).await?;
        claim(control, &self.block, &self.looks).await
    }

    /// Tell what Rex knows of the block.
    async fn describe(&self, control: &Control) -> Result<(), Dropped> {
        self.label(control).await?;
        let part = part(&self.server, control, &self.block).await;
        if let Some(part) = part.ok().flatten() {
            self.part.send_replace(Some(part));
            self.tell(Update::Part(part)).await?;
        }
        Ok(())
    }

    /// Resume the dropped stream, or start a new one.
    async fn open(&mut self) -> Result<()> {
        let Some(control) = self.control.borrow().clone() else {
            bail!("Rex is away");
        };
        let nonce = async |stream: &mut data::Stream| Ok(stream.nonce);
        let opened = self
            .stream
            .open(&self.server, &control, &self.block, nonce)
            .await?;
        if let Some(nonce) = opened {
            // If the window is gone, the loop finds out.
            let _ = self.tell(Update::Started { nonce }).await;
        }
        Ok(())
    }
}

/// Open what a program asks to, as with `rex open`: the daemon does.
async fn open(call: Call, control: Control, block: String) {
    let opened = async {
        let open = call.open(Some(&block))?;
        ipc::send(&Request::Open(open)).await.map(drop)
    };
    let opened = opened.await;
    call.reply(&control, opened).await;
}

#[cfg(test)]
mod tests;
