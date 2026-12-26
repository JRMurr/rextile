//! `rextile pane`: one Rex terminal block in the local terminal. It outlives its connection:
//! while Rex is away it shows that it is disconnected, drops what is typed, and picks up where
//! it left off once Rex is back.

mod drag;

use std::time::Duration;

use anyhow::{Context, Result, bail};
use rex_client::{
    Server,
    apc::{Piece, Splitter},
    control::{Block, Control, Lost, Refusal, Role, unless_lost},
    data::{Next, Resume, Stream},
    event::Event as RexEvent,
    link::{Signal, Signals, link},
};
use rextile_pane::{
    call::Call,
    ipc::{self, Request},
    session::{Change, arrival, change, labels, program_title},
};
use rextile_vt::{
    arrival::{Arrival, Unreadable},
    drag as terminal,
};
use serde_json::{Value, json};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWriteExt, Stdout},
    signal::unix::{SignalKind, signal},
    sync::{mpsc, watch},
    task::JoinHandle,
    time::{Instant, sleep_until},
};

use self::drag::{Drags, Outcome};
use crate::{
    input::Utf8Chunks,
    model::{Labels, block_class},
    queries, screen, title, tty,
    wm::{self, Event},
};

/// Full reset (RIS): the blank terminal a paint starts from.
const RESET: &[u8] = b"\x1bc";
const STDIN_BUFFER: usize = 4096;

/// How long the pane shows why it ends before its window closes. The daemon opens another then.
const READING_TIME: Duration = Duration::from_secs(5);

const FIRST_RETRY: Duration = Duration::from_millis(100);
const LONGEST_RETRY: Duration = Duration::from_secs(5);

/// How long a window's size must stay before the daemon is told of it: a border being dragged
/// changes it many times.
const STILL: Duration = Duration::from_millis(100);

/// Why the pane stopped.
#[derive(Debug)]
pub enum End {
    BlockClosed,
    /// SIGHUP or SIGTERM: the window went away. The block keeps running.
    Hangup,
    StdinClosed,
}

/// Show `block` here until it closes or the pane is told to stop.
pub async fn run(server: Server, block: Block) -> Result<End> {
    let _raw = tty::RawMode::enable()?;
    let signals = link(server.clone(), Role::Other);
    let (control, typed_to) = watch::channel(None);
    let (moved, typed_in) = watch::channel(block.clone());
    let (drags, outcomes) = Drags::new(server.clone());
    let pane = Pane {
        server,
        drags,
        block: block.clone(),
        moved,
        out: tokio::io::stdout(),
        control,
        stream: None,
        resume: None,
        splitter: Splitter::new(0),
        filter: Filter::default(),
        title: Title::default(),
        retry_at: Instant::now(),
        delay: FIRST_RETRY,
    };
    let mut hangup = signal(SignalKind::hangup())?;
    let mut terminate = signal(SignalKind::terminate())?;
    // Beside the whole pane: whatever it is waiting for, its window is gone.
    tokio::select! {
        end = bridge(pane, signals, outcomes, typed_to, typed_in) => end,
        _ = hangup.recv() => Ok(End::Hangup),
        _ = terminate.recv() => Ok(End::Hangup),
    }
}

/// Show the block until it closes or stdin does.
async fn bridge(
    mut pane: Pane,
    mut signals: Signals,
    mut outcomes: mpsc::UnboundedReceiver<Outcome>,
    typed_to: watch::Receiver<Option<Control>>,
    typed_in: watch::Receiver<Block>,
) -> Result<End> {
    pane.show_state().await?;

    // Without a window manager there is no focus to follow.
    let mut focus = Focus::follow(&pane.block).await;

    let (told, mut events) = mpsc::unbounded_channel();
    let mut input = spawn_input(tokio::io::stdin(), told, typed_to, typed_in);
    let mut winch = signal(SignalKind::window_change())?;
    // When to tell the daemon of the window's new size.
    let mut tell_at = None;

    loop {
        tokio::select! {
            signal = signals.recv() => {
                pane.signal(signal.context("the Rex link stopped")?).await?;
            }
            next = read(&mut pane.stream) => {
                if let Some(end) = pane.next(next).await? {
                    return Ok(end);
                }
            }
            _ = sleep_until(pane.retry_at), if pane.wants_stream() => pane.reopen().await?,
            ended = &mut input => {
                ended.context("input task")??;
                return Ok(End::StdinClosed);
            }
            _ = winch.recv() => {
                pane.claim().await?;
                tell_at = focus.misses_resizes.then(|| Instant::now() + STILL);
            }
            _ = sleep_until(tell_at.unwrap_or_else(Instant::now)), if tell_at.is_some() => {
                tell_at = None;
                // The daemon may be away, or of a version that doesn't ask for it.
                tokio::spawn(async { ipc::send(&Request::Resized).await });
            }
            _ = focus.gained() => pane.claim().await?,
            Some(event) = events.recv() => pane.dragged(event).await?,
            Some(outcome) = outcomes.recv() => {
                let out = pane.drags.outcome(outcome);
                pane.write(&out).await?;
            }
        }
    }
}

struct Pane {
    server: Server,
    block: Block,
    /// The block, for the input task: its session changes when its tab moves to another.
    moved: watch::Sender<Block>,
    out: Stdout,
    /// The connection to Rex; `None` while it is away. Shared with the input task.
    control: watch::Sender<Option<Control>>,
    stream: Option<Stream>,
    /// Where the dropped stream picks up; `None` when a new one is needed.
    resume: Option<Resume>,
    splitter: Splitter,
    filter: Filter,
    title: Title,
    drags: Drags,
    /// When to try for a stream next.
    retry_at: Instant,
    delay: Duration,
}

impl Pane {
    fn rex(&self) -> Result<Control> {
        Ok(self.control.borrow().clone().ok_or(Lost)?)
    }

    fn wants_stream(&self) -> bool {
        self.stream.is_none() && self.control.borrow().is_some()
    }

    async fn signal(&mut self, signal: Signal) -> Result<()> {
        match signal {
            Signal::Up(control) => {
                unless_lost(self.attach(&control).await)?;
                // Only now: Rex refuses what is typed before the session is attached.
                self.control.send_replace(Some(control));
                self.retry_at = Instant::now();
                self.delay = FIRST_RETRY;
            }
            Signal::Down => {
                self.control.send_replace(None);
            }
            Signal::Event(event) => self.event(&event).await,
            // The title says it's disconnected; the reason is the daemon's to log.
            Signal::Unreachable(_) => {}
        }
        self.show_state().await
    }

    /// Follow the block's session, own the block, and read its title anew.
    async fn attach(&mut self, control: &Control) -> Result<()> {
        control
            .call::<Value>("session.attach", json!({"session_id": self.block.session}))
            .await?;
        claim(control, &self.block).await?;

        // Kept as they were if unreadable now.
        if let Ok(labels) = labels(control, &self.block).await {
            self.title.labels = labels;
        }
        if let Ok(program) = program_title(control, &self.block).await {
            self.title.program = program;
        }
        let _ = self.drags.look(control, &self.block).await;
        Ok(())
    }

    /// Claim the block; if Rex refuses, as when its tab moved to another session, follow it.
    async fn claim(&mut self) -> Result<()> {
        let Ok(control) = self.rex() else {
            return Ok(());
        };
        match claim(&control, &self.block).await {
            Err(err) if refusal(&err) && self.follow().await => Ok(()),
            claimed => unless_lost(claimed),
        }
    }

    async fn event(&mut self, event: &Value) {
        let Ok(control) = self.rex() else {
            return;
        };
        if let Some(call) = Call::of(&RexEvent::of(event)) {
            let block = self.block.id.clone();
            tokio::spawn(async move {
                let opened = async {
                    let open = call.open(Some(&block))?;
                    ipc::send(&Request::Open(open)).await.map(drop)
                };
                let opened = opened.await;
                call.reply(&control, opened).await;
            });
            return;
        }
        match change(event, &self.block) {
            // Keep the old labels if the view is gone, as when the session closes.
            Some(Change::Labels) => {
                if let Ok(labels) = labels(&control, &self.block).await {
                    self.title.labels = labels;
                }
            }
            Some(Change::Program(program)) => self.title.program = program,
            None => {}
        }
    }

    /// Act on what the local terminal tells of a drag.
    async fn dragged(&mut self, event: terminal::Event) -> Result<()> {
        // Without Rex there is nothing to drag, and nowhere to drop.
        let Ok(control) = self.rex() else {
            return Ok(());
        };
        let answer = self.drags.event(event, &control, &self.block);
        self.write(&answer).await
    }

    async fn write(&mut self, bytes: &[u8]) -> Result<()> {
        self.out.write_all(bytes).await?;
        self.out.flush().await?;
        Ok(())
    }

    /// Act on what the stream gave. `Some` when the pane is done.
    async fn next(&mut self, next: Next) -> Result<Option<End>> {
        match next {
            Next::Bytes(bytes) => {
                relay(&mut self.splitter, &mut self.filter, &bytes, &mut self.out).await?;
                return Ok(None);
            }
            Next::BlockClosed if !self.follow().await => return Ok(Some(End::BlockClosed)),
            Next::BlockClosed => self.resume = None,
            Next::Ended => self.resume = None,
            Next::Lost => self.resume = self.stream.as_ref().map(Stream::resume_point),
        }
        self.stream = None;
        self.retry_at = Instant::now();
        self.show_state().await?;
        Ok(None)
    }

    /// Get a stream again: resume the dropped one, or start anew. A failure that may pass is
    /// tried again later.
    async fn reopen(&mut self) -> Result<()> {
        match self.open().await {
            Ok(()) => self.delay = FIRST_RETRY,
            Err(err) if refusal(&err) => {
                if !self.follow().await {
                    return Err(err.context("opening the stream"));
                }
                self.retry_at = Instant::now();
            }
            Err(err) if err.is::<Unreadable>() => {
                self.out.write_all(RESET).await?;
                self.out
                    .write_all(format!("{err:#}\r\n").as_bytes())
                    .await?;
                self.out.flush().await?;
                tokio::time::sleep(READING_TIME).await;
                return Err(err);
            }
            // Not said here: it would land on the program's screen. The title shows the pane is
            // disconnected, and the daemon logs why.
            Err(_) => {
                self.retry_at = Instant::now() + self.delay;
                self.delay = (self.delay * 2).min(LONGEST_RETRY);
            }
        }
        self.show_state().await
    }

    async fn open(&mut self) -> Result<()> {
        if let Some(resume) = self.resume.take() {
            match Stream::resume(&self.server, resume).await {
                Ok(Ok(stream)) => {
                    self.stream = Some(stream);
                    return Ok(());
                }
                // Rex no longer has it, as after a restart: start anew.
                Ok(Err(_refused)) => {}
                Err(err) => {
                    self.resume = Some(resume);
                    return Err(err);
                }
            }
        }

        let mut stream = Stream::open(&self.server, &self.rex()?, &self.block).await?;
        self.splitter = paint(&mut stream, &mut self.out).await?;
        self.filter = Filter::default();
        self.stream = Some(stream);
        self.out.write_all(&self.drags.setup()).await?;
        self.title.rewrite(&mut self.out).await
    }

    /// Follow the block to the session its tab moved to. `false` when no other session holds
    /// it, or Rex can't say.
    async fn follow(&mut self) -> bool {
        let Ok(control) = self.rex() else {
            return false;
        };
        let Ok(Some(session)) = arrival(&control, &self.block).await else {
            return false;
        };

        self.block.session = session;
        self.moved.send_replace(self.block.clone());
        self.resume = None;
        // If it fails, the block is claimed again once the window resizes or gains focus.
        let _ = self.attach(&control).await;
        true
    }

    /// Show in the title whether the pane is live.
    async fn show_state(&mut self) -> Result<()> {
        self.title.connected = self.stream.is_some() && self.control.borrow().is_some();
        self.title.write(&mut self.out).await
    }
}

/// The stream's next message; never, without a stream.
async fn read(stream: &mut Option<Stream>) -> Next {
    match stream {
        Some(stream) => stream.next().await,
        None => std::future::pending().await,
    }
}

/// Own the block, taking it from any other client, and size it to the local terminal. Another
/// client, such as Rex's own app, may have taken it; Rex applies only its owner's size.
async fn claim(control: &Control, block: &Block) -> Result<()> {
    control
        .call::<Value>(
            "session.own_block",
            json!({"session_id": block.session, "block_ids": [block.id]}),
        )
        .await?;

    let (columns, rows) = tty::size()?;
    // Not known, and Rex takes no such size.
    if columns == 0 || rows == 0 {
        return Ok(());
    }
    control
        .terminal::<Value>(block, "resize", json!({"columns": columns, "rows": rows}))
        .await?;
    Ok(())
}

/// Focus changes, watched for this block's window.
struct Focus {
    events: Option<Box<dyn wm::Events>>,
    class: String,
    /// Whether the window manager needs the pane to tell that its size changed.
    misses_resizes: bool,
}

impl Focus {
    async fn follow(block: &Block) -> Self {
        let wm = wm::find().ok();
        let events = match &wm {
            Some(wm) => wm.events().await.ok(),
            None => None,
        };
        Self {
            events,
            misses_resizes: wm.is_some_and(|wm| wm.misses_resizes()),
            class: block_class(&block.id),
        }
    }

    /// When this block's window next gains focus; never, without a window manager's events.
    async fn gained(&mut self) {
        while let Some(events) = &mut self.events {
            match events.next().await {
                Ok(Some(Event::WindowFocused { class })) if class == self.class => return,
                Ok(Some(_)) => {}
                Ok(None) | Err(_) => self.events = None,
            }
        }
        std::future::pending().await
    }
}

/// Read the stream until its snapshot is whole, paint it over a reset terminal, and relay what
/// followed it.
async fn paint(stream: &mut Stream, out: &mut Stdout) -> Result<Splitter> {
    let mut arrival = Arrival::default();
    let painted = |stream: &[u8]| Ok(screen::paint(stream)?.map(|paint| (paint.vt, paint.len)));
    loop {
        let bytes = match stream.next().await {
            Next::Bytes(bytes) => bytes,
            other => bail!("stream ended before its snapshot: {other:?}"),
        };
        let Some((vt, live)) = arrival.take(&bytes, painted)? else {
            continue;
        };
        out.write_all(RESET).await?;
        out.write_all(&vt).await?;

        let mut splitter = Splitter::new(stream.nonce);
        let mut filter = Filter::default();
        relay(&mut splitter, &mut filter, &live, out).await?;
        return Ok(splitter);
    }
}

/// Keeps what only Rex may act on out of the local terminal: titles and queries.
#[derive(Default)]
struct Filter {
    titles: title::Filter,
    queries: queries::Filter,
}

impl Filter {
    fn filter(&mut self, output: &[u8]) -> Vec<u8> {
        self.queries.filter(&self.titles.filter(output))
    }
}

/// Write program output to the local terminal, keeping Rex's messages out of it.
async fn relay(
    splitter: &mut Splitter,
    filter: &mut Filter,
    bytes: &[u8],
    out: &mut Stdout,
) -> Result<()> {
    for piece in splitter.split(bytes) {
        match piece {
            Piece::Output(output) => out.write_all(&filter.filter(&output)).await?,
            // None is needed: the pane sets the size itself, and the block closing ends the stream.
            Piece::Message(_) => {}
        }
    }
    out.flush().await?;
    Ok(())
}

/// The local window's title, kept to the block's labels and its program's title.
#[derive(Default)]
struct Title {
    labels: Option<Labels>,
    program: String,
    /// Whether the pane is live; marked in the title when it isn't.
    connected: bool,
    /// What the local terminal was last given.
    written: String,
}

impl Title {
    fn text(&self) -> String {
        let text = match &self.labels {
            Some(labels) => {
                title::compose(&labels.session, &labels.tab, &labels.block, &self.program)
            }
            None => title::compose("", "", "", &self.program),
        };
        if self.connected {
            return text;
        }
        format!("{}{text}", title::DISCONNECTED)
    }

    /// Set the title, if it changed.
    async fn write(&mut self, out: &mut Stdout) -> Result<()> {
        let text = self.text();
        if text == self.written {
            return Ok(());
        }
        self.written = text;
        self.rewrite(out).await
    }

    /// Set the title again, as after a reset.
    async fn rewrite(&mut self, out: &mut Stdout) -> Result<()> {
        out.write_all(&title::sequence(&self.written)).await?;
        out.flush().await?;
        Ok(())
    }
}

/// Type stdin into the block, in order, until stdin closes, and pass on what the terminal tells of
/// drags. What is typed while Rex is away is
/// dropped: held, it would land in whatever runs once Rex is back.
fn spawn_input(
    mut stdin: impl AsyncRead + Unpin + Send + 'static,
    told: mpsc::UnboundedSender<terminal::Event>,
    control: watch::Receiver<Option<Control>>,
    mut block: watch::Receiver<Block>,
) -> JoinHandle<Result<()>> {
    tokio::spawn(async move {
        let mut buffer = vec![0; STDIN_BUFFER];
        let mut chunks = Utf8Chunks::default();
        let mut splitter = terminal::Splitter::default();
        let mut pressed = None;
        loop {
            let read = stdin.read(&mut buffer).await?;
            if read == 0 {
                return Ok(());
            }

            let (typed, events) = splitter.split(&buffer[..read]);
            let text = chunks.push(&typed);
            pressed = terminal::pressed(&text).or(pressed);
            for event in events {
                let event = match event {
                    // The terminal tells where the pointer was once it had moved a bit.
                    terminal::Event::Grabbed(at) => {
                        terminal::Event::Grabbed(pressed.take().unwrap_or(at))
                    }
                    other => other,
                };
                // Fails only once the pane is done.
                let _ = told.send(event);
            }
            if text.is_empty() {
                continue;
            }
            let Some(control) = control.borrow().clone() else {
                continue;
            };
            loop {
                let target = block.borrow_and_update().clone();
                let written = control
                    .terminal::<Value>(&target, "write", json!({"data": text}))
                    .await;
                match written {
                    Err(err) if refusal(&err) => {}
                    other => {
                        unless_lost(other.map(drop))?;
                        break;
                    }
                }
                // Its tab may be moving to another session: sent again once the pane follows.
                // If none holds it, the pane ends.
                if block.changed().await.is_err() {
                    return Ok(());
                }
            }
        }
    })
}

fn refusal(err: &anyhow::Error) -> bool {
    err.downcast_ref::<Refusal>().is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn block() -> Block {
        Block {
            session: "session:a".into(),
            id: "block:1".into(),
        }
    }

    /// Typed while the block's tab moves to another session: Rex refuses it for the old one
    /// until the pane has followed, and it then goes to the new one.
    #[tokio::test]
    async fn typing_follows_a_moved_tab() {
        use std::sync::{Arc, Mutex};

        use crate::testing::{Answer, PATIENCE, fake_rex, scratch};

        let typed = Arc::new(Mutex::new(String::new()));
        let written = typed.clone();
        let endpoint = fake_rex(&scratch("moved-tab"), move |method, payload| {
            if method != "block.method" || payload["method"] != "write" {
                return Answer::Ok(json!({}));
            }
            if payload["session_id"] == "session:a" {
                return Answer::Refuse("not_found");
            }
            written
                .lock()
                .unwrap()
                .push_str(payload["args"]["data"].as_str().unwrap());
            Answer::Ok(json!({}))
        });
        let (control, _events) = Control::subscribe(&Server::parse(&endpoint), Role::Other)
            .await
            .unwrap();

        let (mut keyboard, stdin) = tokio::io::duplex(64);
        let (_control, typed_to) = watch::channel(Some(control));
        let (moved, typed_in) = watch::channel(block());
        let input = spawn_input(stdin, mpsc::unbounded_channel().0, typed_to, typed_in);

        keyboard.write_all(b"echo ").await.unwrap();
        tokio::time::sleep(Duration::from_millis(200)).await;
        moved.send_replace(Block {
            session: "session:b".into(),
            ..block()
        });
        keyboard.write_all(b"moved").await.unwrap();

        let deadline = Instant::now() + PATIENCE;
        while typed.lock().unwrap().as_str() != "echo moved" {
            assert!(!input.is_finished(), "input stopped: {:?}", input.await);
            assert!(
                Instant::now() < deadline,
                "typed {:?}",
                typed.lock().unwrap()
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }
}
