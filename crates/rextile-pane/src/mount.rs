//! Files of another machine in a folder here, by `rextile-mount`, an add-on.

use std::path::Path;
use std::process::Stdio;

use anyhow::{Context, Result, bail};
use rex_client::{Server, cp::Progress};
use rustix::process::{Pid, Signal, kill_process};
use tokio::{
    io::{AsyncBufReadExt, BufReader, Lines},
    process::{Child, ChildStdin, ChildStdout, Command},
    sync::{mpsc, oneshot},
};

use crate::drag::{FILE, Item, News, Offer};

const PROGRAM: &str = "rextile-mount";
const MEGABYTE: f64 = 1e6;

/// Once dropped, lasts until nothing has used it for a while, even after the pane.
#[derive(Debug)]
pub struct Mount {
    stop: oneshot::Sender<()>,
    /// Open while the drag lasts, which the user may take their time over.
    _dragged: ChildStdin,
}

impl PartialEq for Mount {
    fn eq(&self, _: &Self) -> bool {
        false
    }
}

impl Mount {
    /// Nobody will read from it.
    pub fn stop(self) {
        // Fails when it has ended already.
        let _ = self.stop.send(());
    }
}

/// Show files of `server`'s machine here.
pub(crate) async fn show(
    server: &Server,
    items: &[Item],
    news: mpsc::UnboundedSender<News>,
) -> Result<Offer> {
    let mut command = Command::new(PROGRAM);
    for address in server.addresses() {
        command.args(["--endpoint", &address]);
    }
    let started = command
        .arg("--progress")
        .arg(serde_json::to_string(items)?)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        // What went wrong is told on stdout.
        .stderr(Stdio::null())
        // Ctrl-C where rextile-term was started isn't for it.
        .process_group(0)
        .spawn();
    let mut mount = match started {
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            bail!("Dragging from another machine needs {PROGRAM}. Or use rex cp")
        }
        started => started.with_context(|| format!("running {PROGRAM}"))?,
    };

    let dragged = mount.stdin.take().context("no input")?;
    let output = mount.stdout.take().context("no output")?;
    let mut lines = BufReader::new(output).lines();
    let folder = lines.next_line().await?.unwrap_or_default();
    if !folder.starts_with('/') {
        bail!("{PROGRAM}: {folder}");
    }

    let paths = items.iter().filter_map(|item| item.path.as_deref());
    let names = paths.filter_map(|path| Path::new(path).file_name());
    let files = names.map(|name| Path::new(&folder).join(name)).collect();
    let (stop, stopped) = oneshot::channel();
    tokio::spawn(watch(mount, lines, Dragged::new(items), stopped, news));
    Ok(Offer {
        files,
        mount: Some(Mount {
            stop,
            _dragged: dragged,
        }),
    })
}

/// What is copied, for the user.
struct Dragged {
    name: String,
    /// In bytes; `None` with a folder, whose size Rex doesn't tell.
    size: Option<u64>,
}

impl Dragged {
    fn new(items: &[Item]) -> Self {
        let path = match items {
            [item] => item.path.as_deref().map(Path::new),
            _ => None,
        };
        let name = path.and_then(Path::file_name);
        let all_files = items.iter().all(|item| item.kind == FILE);
        let size = items.iter().map(|item| item.size).sum();
        Self {
            name: name.map_or_else(
                || format!("{} files", items.len()),
                |name| name.to_string_lossy().into(),
            ),
            size: Some(size).filter(|&size| all_files && size > 0),
        }
    }

    /// What a line of the program's output tells.
    fn news(&self, line: String) -> News {
        match serde_json::from_str(&line) {
            Ok(Progress::Copying(copied)) => News::Copying(self.progress(copied)),
            Ok(Progress::Over) => News::Copied,
            Err(_) => News::Trouble(line),
        }
    }

    fn progress(&self, copied: u64) -> String {
        let name = &self.name;
        let Some(size) = self.size else {
            return format!("Copying {name}… {:.1} MB", copied as f64 / MEGABYTE);
        };
        // A file may have grown since the drag.
        let percent = (copied as f64 / size as f64 * 100.).min(100.) as u8;
        format!("Copying {name}… {percent}%")
    }
}

/// Pass on what it tells, and stop the mount when told to.
async fn watch(
    mut mount: Child,
    mut lines: Lines<BufReader<ChildStdout>>,
    dragged: Dragged,
    stopped: oneshot::Receiver<()>,
    news: mpsc::UnboundedSender<News>,
) {
    let tell = async {
        while let Ok(Some(line)) = lines.next_line().await {
            // Fails only once the pane is gone.
            let _ = news.send(dragged.news(line));
        }
    };
    tokio::pin!(tell);

    tokio::select! {
        () = &mut tell => {}
        Ok(()) = stopped => {
            let id = mount.id().and_then(|id| Pid::from_raw(id as i32));
            if let Some(id) = id {
                // Not SIGKILL: it has to unmount.
                let _ = kill_process(id, Signal::TERM);
            }
        }
    }
    let _ = mount.wait().await;
}

#[cfg(test)]
mod tests {
    use hegel::generators::integers;

    use super::*;

    fn told(items: &str, line: &str) -> News {
        let items: Vec<Item> = serde_json::from_str(items).unwrap();
        Dragged::new(&items).news(line.into())
    }

    #[test]
    fn the_user_hears_how_far_a_copy_is() {
        let movie = r#"{"kind": "file", "path": "/srv/movie.mkv", "size": 4000000}"#;
        let notes = r#"{"kind": "file", "path": "/srv/notes.txt", "size": 1000000}"#;
        let photos = r#"{"kind": "directory", "path": "/srv/photos"}"#;
        for (items, said) in [
            (format!("[{movie}]"), "Copying movie.mkv… 62%"),
            (format!("[{movie}, {notes}]"), "Copying 2 files… 50%"),
            (format!("[{photos}]"), "Copying photos… 2.5 MB"),
            (format!("[{photos}, {notes}]"), "Copying 2 files… 2.5 MB"),
        ] {
            let news = told(&items, r#"{"copying":2500000}"#);
            assert_eq!(news, News::Copying(said.into()));
        }
    }

    #[test]
    fn other_lines_are_troubles() {
        assert_eq!(told("[]", r#""over""#), News::Copied);
        assert_eq!(told("[]", "no room"), News::Trouble("no room".into()));
    }

    #[hegel::test]
    fn no_copy_is_over_full(tc: hegel::TestCase) {
        let dragged = Dragged {
            name: "disk".into(),
            size: Some(tc.draw(integers::<u64>().min_value(1))),
        };
        let said = dragged.progress(tc.draw(integers::<u64>()));
        let percent = said.strip_prefix("Copying disk… ").unwrap();
        let percent: u8 = percent.strip_suffix('%').unwrap().parse().unwrap();
        assert!(percent <= 100);
    }
}
