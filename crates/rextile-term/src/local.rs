//! A program of this machine as a window's block, for what Rex doesn't run: rextile's questions.

use anyhow::{Context, Result};
use pty_process::{Command, OwnedReadPty, OwnedWritePty, Size};
use rextile_vt::{input::marked, screen::blank, theme::Theme};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    process::Child,
    sync::{mpsc, watch},
};

use crate::link::{Cells, Ends, Extent, HELD, Input, Update};

const TERM: &str = "xterm-256color";
const READ: usize = 8 << 10;

/// Run `program` until it ends or the window's ends are dropped. Needs a Tokio runtime.
///
/// It gets no answers to what it asks the terminal, and all pastes marked.
pub fn run(program: &[String], size: Cells, theme: Theme) -> Result<Ends> {
    let (name, args) = program.split_first().context("no program to run")?;
    let (pty, pts) = pty_process::open()?;
    pty.resize(Size::new(size.1, size.0))?;
    let child = Command::new(name)
        .args(args)
        .env("TERM", TERM)
        .kill_on_drop(true)
        .spawn(pts)
        .with_context(|| format!("running {name}"))?;

    let (screen, keys) = pty.into_split();
    let (updates, received) = mpsc::channel(HELD);
    let (input, asked) = mpsc::unbounded_channel();
    let (sized, size) = watch::channel(Extent::from(size));
    let (columns, rows) = size.borrow().cells;
    let start = blank(columns, rows)?;
    tokio::spawn(async move {
        // Fails once the window is gone.
        let _ = updates.send(Update::Started { nonce: 0 }).await;
        let _ = updates.send(Update::Bytes(start)).await;
        let _ = updates.send(Update::Live(true)).await;
        let local = Local {
            child,
            keys,
            size,
            asked,
        };
        tokio::select! {
            () = show(screen, &updates) => {}
            () = local.answer(&updates) => {}
        }
        let _ = updates.send(Update::Closed).await;
    });
    Ok(Ends {
        updates: received,
        input,
        size: sized,
        // The program can't ask for it.
        theme: watch::channel(theme).0,
    })
}

/// Pass on what the program writes, until it ends.
async fn show(mut screen: OwnedReadPty, updates: &mpsc::Sender<Update>) {
    let mut buffer = vec![0; READ];
    loop {
        let Ok(len @ 1..) = screen.read(&mut buffer).await else {
            return;
        };
        if updates
            .send(Update::Bytes(buffer[..len].to_vec()))
            .await
            .is_err()
        {
            return;
        }
    }
}

struct Local {
    /// Killed with this.
    child: Child,
    keys: OwnedWritePty,
    size: watch::Receiver<Extent>,
    asked: mpsc::UnboundedReceiver<Input>,
}

impl Local {
    /// Do what the window asks, until it closes or the program ends.
    async fn answer(mut self, updates: &mpsc::Sender<Update>) {
        loop {
            let input = tokio::select! {
                input = self.asked.recv() => input,
                resized = self.size.changed() => {
                    if resized.is_err() {
                        return;
                    }
                    let (columns, rows) = self.size.borrow_and_update().cells;
                    let _ = self.keys.resize(Size::new(rows, columns));
                    continue;
                }
            };
            let Some(input) = input else {
                // Told by its terminal's end, or killed.
                let _ = self.child.start_kill();
                return;
            };
            let sent = match input {
                Input::Typed(text) => text.into_bytes(),
                Input::Paste(text) => marked(&text).unwrap_or_default(),
                Input::Image { .. } | Input::Drop { .. } => {
                    let refused = Update::Failed("Can't paste files here".into());
                    let _ = updates.send(refused).await;
                    continue;
                }
                Input::Grab { .. } | Input::Lead(_) | Input::Open(_) | Input::Claim => continue,
            };
            if self.keys.write_all(&sent).await.is_err() {
                return;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use tokio::time::timeout;

    use super::*;

    const SIZE: Cells = (90, 7);
    const PATIENCE: Duration = Duration::from_secs(10);

    fn theme() -> Theme {
        Theme::new([]).0
    }

    fn sh(script: &str) -> Ends {
        run(&["sh".into(), "-c".into(), script.into()], SIZE, theme()).unwrap()
    }

    /// What is written until `until` is, or the program ends.
    async fn written(ends: &mut Ends, until: &str) -> String {
        let mut output = String::new();
        let reading = async {
            while let Some(update) = ends.updates.recv().await {
                match update {
                    Update::Bytes(bytes) => output.push_str(&String::from_utf8_lossy(&bytes)),
                    Update::Closed => return,
                    _ => {}
                }
                if output.contains(until) {
                    return;
                }
            }
        };
        timeout(PATIENCE, reading).await.expect("it goes on");
        output
    }

    #[tokio::test]
    async fn a_program_has_a_terminal_of_the_window_s_size() {
        let mut ends = sh("stty size; tty; read _; stty size");
        let first = written(&mut ends, "/dev/pts").await;
        assert!(first.contains("7 90"), "{first}");

        ends.size.send_replace((40, 5).into());
        tokio::time::sleep(Duration::from_millis(100)).await;
        ends.input.send(Input::Typed("\r".into())).unwrap();
        let then = written(&mut ends, "5 40").await;
        assert!(then.contains("5 40"), "{then}");
    }

    #[tokio::test]
    async fn the_window_closes_once_the_program_ends() {
        let mut ends = sh("echo done");
        let mut last = None;
        while let Some(update) = timeout(PATIENCE, ends.updates.recv()).await.unwrap() {
            last = Some(update);
        }
        assert_eq!(last, Some(Update::Closed));
    }

    #[tokio::test]
    async fn a_paste_is_marked_and_cant_end_early() {
        let mut ends = sh("stty raw -echo; echo ready; head -c 20 | od -An -c; echo over");
        written(&mut ends, "ready").await;
        ends.input
            .send(Input::Paste("a\x1b[201~b\n".into()))
            .unwrap();
        let got = written(&mut ends, "over").await;
        assert_eq!(got.matches("033").count(), 2, "{got}");
    }

    #[tokio::test]
    async fn a_closed_window_ends_its_program() {
        let dir = rex_fake::scratch("local-closed");
        let left = dir.join("left");
        let mut ends = sh(&format!("echo up; sleep 1; touch {}", left.display()));
        written(&mut ends, "up").await;
        drop(ends);
        tokio::time::sleep(Duration::from_millis(1500)).await;
        assert!(!left.exists());
    }

    #[tokio::test]
    async fn a_program_that_isnt_there_opens_no_window() {
        assert!(run(&["no-such-program".into()], SIZE, theme()).is_err());
    }
}
