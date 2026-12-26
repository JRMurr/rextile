//! A read-only folder with files of another machine, copied here once something reads them. So
//! `rextile pane` can start a drag of any size at once.
//!
//! The first line it prints is the folder's path. Any other line is what went wrong, or with
//! `--progress` a [`Progress`]. The folder lasts while stdin is open, and then until nothing has used it for a while.

mod mount;
mod tree;

use std::convert::Infallible;
use std::ffi::OsString;
use std::fs::{self, DirBuilder, File};
use std::future::pending;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, ensure};
use clap::Parser;
use rex_client::{
    Server,
    cp::{self, Progress},
};
use tokio::{
    signal::unix::{Signal, SignalKind, signal},
    sync::mpsc,
    time::sleep,
};

use tree::{Item, Tree};

/// How long nothing may use the files before the folder goes away. Apps ask the user about names
/// already taken before they read.
const IDLE_MS: u64 = 10 * 60 * 1000;
const IDLE_CHECK: Duration = Duration::from_secs(10);
/// Between two tellings of the progress.
const TELL_EACH: Duration = Duration::from_millis(250);
/// How many times longer to rest than it took to count what a big folder has.
const REST: u32 = 10;

#[derive(Parser)]
#[command(about = "Show another machine's files in a folder, copied once they are read")]
struct Cli {
    /// Where the files' server listens, in the order to try.
    #[arg(long = "endpoint", required = true)]
    endpoints: Vec<String>,
    /// JSON list of the files, each with its `kind`, `path` and `size`.
    items: String,
    /// Tell how far the copies are.
    #[arg(long)]
    progress: bool,
    /// For tests.
    #[arg(long, hide = true, default_value_t = IDLE_MS)]
    idle_ms: u64,
}

#[tokio::main(flavor = "current_thread")]
async fn main() {
    let done = serve(Cli::parse()).await;
    if let Err(err) = &done {
        tell(&format!("{err:#}"));
    }
    // Now: the runtime would otherwise wait on stdin's blocking read.
    std::process::exit(done.is_err().into());
}

/// Print a line for the pane, which may be gone.
fn tell(line: &str) {
    use std::io::Write;

    let _ = writeln!(std::io::stdout(), "{}", line.replace('\n', " "));
}

async fn serve(cli: Cli) -> Result<()> {
    let items: Vec<Item> = serde_json::from_str(&cli.items).context("bad list of files")?;
    let server = Server::any(cli.endpoints.iter().map(String::as_str));
    let ends = Ends::new()?;

    let folders = Folders::new()?;
    let sources = items
        .iter()
        .map(|item| format!(":{}", cp::literal(&item.path)));
    let mut args: Vec<OsString> = sources.map(Into::into).collect();
    args.push(folders.copies.clone().into());

    let (want, wanted) = mpsc::unbounded_channel();
    let tree = Tree::new(items, folders.copies.clone(), move || {
        let (copied, done) = std::sync::mpsc::channel();
        want.send(copied)?;
        // Fails when this ends before the copy does.
        ensure!(done.recv()?, "not copied");
        Ok(())
    })?;

    let mounted = mount::spawn(tree.clone(), &folders.mount).context("mounting a folder")?;
    tell(
        folders
            .mount
            .to_str()
            .context("a folder that isn't UTF-8")?,
    );

    tokio::select! {
        () = ends.wait() => {}
        () = unused(&tree, Duration::from_millis(cli.idle_ms)) => {}
        // Dropped with the rest, which stops `rex cp`.
        never = copy(server, args, cli.progress.then_some(&*folders.copies), wanted) => match never {},
    }
    mounted.end().context("unmounting")
}

/// Copy the files when the tree wants them. Tells how much `counted` has meanwhile.
async fn copy(
    server: Server,
    args: Vec<OsString>,
    counted: Option<&Path>,
    mut wanted: mpsc::UnboundedReceiver<std::sync::mpsc::Sender<bool>>,
) -> Infallible {
    while let Some(copied) = wanted.recv().await {
        let copying = cp::run(&server, &args);
        let done = match counted {
            Some(folder) => tokio::select! {
                done = copying => done,
                never = count(folder) => match never {},
            },
            None => copying.await,
        };
        if let Err(err) = &done {
            tell(&format!("{err:#}"));
        }
        if counted.is_some() {
            tell_progress(Progress::Over);
        }
        // The tree waits for it.
        let _ = copied.send(done.is_ok());
    }
    pending().await
}

async fn count(folder: &Path) -> Infallible {
    let mut rest = TELL_EACH;
    loop {
        sleep(rest).await;
        let begun = Instant::now();
        tell_progress(Progress::Copying(size(folder)));
        rest = TELL_EACH.max(begun.elapsed() * REST);
    }
}

fn tell_progress(progress: Progress) {
    tell(&serde_json::to_string(&progress).unwrap_or_default());
}

/// Of all files in a folder, as far as they can be read.
fn size(folder: &Path) -> u64 {
    let entries = fs::read_dir(folder).into_iter().flatten().flatten();
    entries
        .filter_map(|entry| Some((entry.path(), entry.metadata().ok()?)))
        .map(|(path, metadata)| match metadata.is_dir() {
            true => size(&path),
            false => metadata.len(),
        })
        .sum()
}

/// Until nothing has used the files for `patience`, counted from the end of the drag.
async fn unused(tree: &Arc<Tree>, patience: Duration) {
    let dragged = tree.busy();
    // The pane closes it once the drag is over, or by going away.
    let _ = tokio::io::copy(&mut tokio::io::stdin(), &mut tokio::io::sink()).await;
    drop(dragged);

    while tree.idle() < patience {
        sleep(IDLE_CHECK.min(patience)).await;
    }
}

/// The signals that end this.
struct Ends([Signal; 3]);

impl Ends {
    fn new() -> Result<Self> {
        let terminate = signal(SignalKind::terminate())?;
        let interrupt = signal(SignalKind::interrupt())?;
        Ok(Self([terminate, interrupt, signal(SignalKind::hangup())?]))
    }

    async fn wait(self) {
        let [mut terminate, mut interrupt, mut hangup] = self.0;
        tokio::select! {
            _ = terminate.recv() => {}
            _ = interrupt.recv() => {}
            _ = hangup.recv() => {}
        }
    }
}

/// Where the files show, and where the copies are. Both go with this.
struct Folders {
    mount: PathBuf,
    copies: PathBuf,
    /// Locked while this runs.
    _lock: File,
}

impl Folders {
    fn new() -> Result<Self> {
        let home = |name| std::env::var_os(name).map(PathBuf::from);
        let mounts = home("XDG_RUNTIME_DIR").context("no XDG_RUNTIME_DIR")?;
        // Not in memory, as the runtime directory and often /tmp are.
        let cache = home("XDG_CACHE_HOME").or_else(|| Some(home("HOME")?.join(".cache")));
        let (mounts, cache) = (
            mounts.join("rextile"),
            cache.context("no HOME")?.join("rextile"),
        );
        sweep(&mounts, &cache);

        let now = SystemTime::now().duration_since(UNIX_EPOCH)?;
        let name = format!("drag-{}", now.as_nanos());
        let copies = private(cache.join(&name))?;
        let lock = File::open(&copies)?;
        lock.try_lock()?;
        Ok(Self {
            mount: private(mounts.join(&name))?,
            copies,
            _lock: lock,
        })
    }
}

/// A new folder that only this user can enter.
fn private(folder: PathBuf) -> Result<PathBuf> {
    let mut builder = DirBuilder::new();
    builder.recursive(true).mode(0o700).create(&folder)?;
    Ok(folder)
}

/// Remove what was left by any that were killed.
fn sweep(mounts: &Path, cache: &Path) {
    for left in fs::read_dir(cache).into_iter().flatten().flatten() {
        let copies = left.path();
        let unlocked = File::open(&copies).is_ok_and(|lock| lock.try_lock().is_ok());
        if unlocked {
            remove(&mounts.join(left.file_name()), &copies);
        }
    }
}

fn remove(mount: &Path, copies: &Path) {
    // Not with what is in it: it may still be mounted.
    let _ = fs::remove_dir(mount);
    let _ = fs::remove_dir_all(copies);
}

impl Drop for Folders {
    fn drop(&mut self) {
        remove(&self.mount, &self.copies);
    }
}
