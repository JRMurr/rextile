//! Reaching Rex over the user's own `ssh`, so their keys, agent and `ssh_config` apply.

use std::io;
use std::path::Path;
use std::pin::Pin;
use std::process::Stdio;
use std::task::{Context, Poll, ready};

use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::process::{Child, ChildStderr, ChildStdin, ChildStdout, Command};

const SSH: &str = "ssh";
/// Connects its standard input and output to that machine's server, which it doesn't start.
const DIAL: [&str; 4] = ["rex", "--autostart=false", "__internal", "dial-stdio"];
const OPTIONS: [&str; 6] = [
    // Nothing could answer a question.
    "BatchMode=yes",
    "ClearAllForwardings=yes",
    "ForwardAgent=no",
    // A dead connection must not outlive our own, or reconnecting would share it.
    "ServerAliveInterval=5",
    "ServerAliveCountMax=3",
    "ConnectTimeout=10",
];
/// Panes share a login: each would otherwise make its own.
const SHARING: [&str; 2] = ["ControlMaster=auto", "ControlPersist=10"];

/// The command that connects to the server at `address`, an `ssh://` URL. Its login's socket is
/// kept in `runtime`; without one, logins aren't shared.
pub fn command(address: &str, runtime: Option<&Path>) -> Command {
    let mut command = Command::new(SSH);
    command.arg("-T");
    for option in OPTIONS {
        command.args(["-o", option]);
    }
    if let Some(runtime) = runtime {
        for option in SHARING {
            command.args(["-o", option]);
        }
        let socket = runtime.join("rextile-ssh-%C");
        command.args(["-o", &format!("ControlPath=\"{}\"", socket.display())]);
    }
    command.args(["--", address]).args(DIAL);
    command
}

/// What a running command reads and writes, as one stream. If the command ends before it writes
/// anything, reading and writing fail with the last line of its standard error.
pub struct Tunnel {
    stdin: ChildStdin,
    stdout: ChildStdout,
    stderr: ChildStderr,
    said: Vec<u8>,
    answered: bool,
    /// Killed when dropped.
    _child: Child,
}

impl Tunnel {
    pub fn start(mut command: Command) -> io::Result<Self> {
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()?;
        Ok(Self {
            stdin: child.stdin.take().expect("piped"),
            stdout: child.stdout.take().expect("piped"),
            stderr: child.stderr.take().expect("piped"),
            said: Vec::new(),
            answered: false,
            _child: child,
        })
    }

    /// Reads standard error to its end. Once the server has answered, only so that the pipe
    /// doesn't fill.
    fn poll_errors(&mut self, cx: &mut Context<'_>) -> Poll<()> {
        loop {
            let mut chunk = [0; 1024];
            let mut buf = ReadBuf::new(&mut chunk);
            let read = ready!(Pin::new(&mut self.stderr).poll_read(cx, &mut buf));
            if read.is_err() || buf.filled().is_empty() {
                return Poll::Ready(());
            }
            if !self.answered {
                self.said.extend_from_slice(buf.filled());
            }
        }
    }

    fn poll_failure(&mut self, cx: &mut Context<'_>) -> Poll<io::Error> {
        ready!(self.poll_errors(cx));
        let said = String::from_utf8_lossy(&self.said);
        let last = said.lines().map(str::trim).rfind(|line| !line.is_empty());
        Poll::Ready(io::Error::other(
            last.unwrap_or("ssh ended without an answer").to_string(),
        ))
    }
}

impl AsyncRead for Tunnel {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        let _ = this.poll_errors(cx);

        let before = buf.filled().len();
        ready!(Pin::new(&mut this.stdout).poll_read(cx, buf))?;
        if buf.filled().len() > before {
            this.answered = true;
        }
        if this.answered {
            return Poll::Ready(Ok(()));
        }
        this.poll_failure(cx).map(Err)
    }
}

impl AsyncWrite for Tunnel {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        let this = self.get_mut();
        match ready!(Pin::new(&mut this.stdin).poll_write(cx, buf)) {
            Err(_) if !this.answered => this.poll_failure(cx).map(Err),
            written => Poll::Ready(written),
        }
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().stdin).poll_flush(cx)
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().stdin).poll_shutdown(cx)
    }
}

#[cfg(test)]
mod tests {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    use super::*;

    fn shell(script: &str) -> Tunnel {
        let mut command = Command::new("sh");
        command.args(["-c", script]);
        Tunnel::start(command).unwrap()
    }

    fn words(command: &Command) -> Vec<String> {
        let args = command.as_std().get_args();
        args.map(|a| a.to_string_lossy().into_owned()).collect()
    }

    #[test]
    fn dials_the_server_there() {
        let words = words(&command("ssh://alice@studio:2222", None));
        let end = words.iter().position(|w| w == "--").unwrap();
        assert_eq!(
            words[end + 1..].join(" "),
            "ssh://alice@studio:2222 rex --autostart=false __internal dial-stdio"
        );
        assert!(!words.iter().any(|w| w.starts_with("Control")));
    }

    #[test]
    fn shares_a_login_through_the_runtime_folder() {
        let words = words(&command("ssh://studio", Some(Path::new("/run/user/1000"))));
        let path = "ControlPath=\"/run/user/1000/rextile-ssh-%C\"";
        assert!(words.iter().any(|w| w == path), "{words:?}");
    }

    #[tokio::test]
    async fn carries_bytes_both_ways() {
        // More than a pipe holds, on standard error too.
        let mut tunnel = shell("head -c 200000 /dev/zero >&2; exec cat");
        let sent: Vec<u8> = (0..300_000).map(|n| n as u8).collect();
        let mut got = vec![0; sent.len()];
        let (mut reader, mut writer) = tokio::io::split(&mut tunnel);
        let (wrote, read) = tokio::join!(writer.write_all(&sent), reader.read_exact(&mut got));
        wrote.unwrap();
        read.unwrap();
        assert_eq!(got, sent);
    }

    #[tokio::test]
    async fn fails_with_what_ssh_said() {
        let script = "echo Welcome >&2; echo 'Permission denied (publickey).' >&2; exit 255";
        let read = shell(script).read_u8().await.unwrap_err();
        assert_eq!(read.to_string(), "Permission denied (publickey).");

        let mut tunnel = shell(script);
        let written = loop {
            if let Err(err) = tunnel.write_all(b"GET").await {
                break err;
            }
            tokio::task::yield_now().await;
        };
        assert_eq!(written.to_string(), "Permission denied (publickey).");
    }

    #[tokio::test]
    async fn ends_quietly_once_answered() {
        let mut tunnel = shell("echo hi; echo 'Connection closed.' >&2");
        let mut got = String::new();
        tunnel.read_to_string(&mut got).await.unwrap();
        assert_eq!(got, "hi\n");
    }
}
