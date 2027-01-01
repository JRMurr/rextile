//! Messages on sway's socket: a magic string, the payload's length, the message's type, and the
//! payload, in JSON or as commands.

use anyhow::{Context, Result, ensure};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

const MAGIC: &[u8] = b"i3-ipc";
const NUMBER: usize = size_of::<u32>();
const HEADER: usize = MAGIC.len() + 2 * NUMBER;

/// The types of the requests made here; an answer has its request's.
#[derive(Clone, Copy, Debug)]
pub enum Kind {
    RunCommand = 0,
    GetWorkspaces = 1,
    Subscribe = 2,
    GetTree = 4,
    SendTick = 10,
    GetBindingState = 12,
}

pub const WORKSPACE_EVENT: u32 = 0x8000_0000;
pub const WINDOW_EVENT: u32 = 0x8000_0003;
pub const BINDING_EVENT: u32 = 0x8000_0005;
pub const TICK_EVENT: u32 = 0x8000_0007;

#[derive(Debug, PartialEq)]
pub struct Message {
    /// A [`Kind`], or an event's type.
    pub kind: u32,
    pub payload: String,
}

pub async fn write(to: &mut (impl AsyncWrite + Unpin), kind: Kind, payload: &str) -> Result<()> {
    to.write_all(&encode(kind as u32, payload)?).await?;
    Ok(())
}

/// Numbers are in the machine's own byte order.
pub fn encode(kind: u32, payload: &str) -> Result<Vec<u8>> {
    let length = u32::try_from(payload.len()).context("too long for sway")?;
    let mut message = MAGIC.to_vec();
    message.extend(length.to_ne_bytes());
    message.extend(kind.to_ne_bytes());
    message.extend(payload.as_bytes());
    Ok(message)
}

/// Reads messages. One that has come in part is kept, so a read can be dropped and made again.
pub struct Reader<R> {
    from: R,
    held: Vec<u8>,
}

impl<R: AsyncRead + Unpin> Reader<R> {
    pub fn new(from: R) -> Self {
        Self {
            from,
            held: Vec::new(),
        }
    }

    /// The next message; `None` when the other side is done.
    pub async fn next(&mut self) -> Result<Option<Message>> {
        loop {
            if let Some(message) = self.take()? {
                return Ok(Some(message));
            }
            if self.from.read_buf(&mut self.held).await? == 0 {
                ensure!(self.held.is_empty(), "sway cut a message short");
                return Ok(None);
            }
        }
    }

    /// Take the first message held, if all of it is. Titles in it are whatever programs set: what
    /// isn't UTF-8 reads as U+FFFD.
    fn take(&mut self) -> Result<Option<Message>> {
        let Some((header, rest)) = self.held.split_at_checked(HEADER) else {
            return Ok(None);
        };
        let (magic, numbers) = header.split_at(MAGIC.len());
        ensure!(magic == MAGIC, "not sway's socket");
        let (length, kind) = numbers.split_at(NUMBER);

        let length = u32::from_ne_bytes(length.try_into()?) as usize;
        let Some(payload) = rest.get(..length) else {
            return Ok(None);
        };
        let message = Message {
            kind: u32::from_ne_bytes(kind.try_into()?),
            payload: String::from_utf8_lossy(payload).into_owned(),
        };
        self.held.drain(..HEADER + length);
        Ok(Some(message))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Messages read back as sent, one after another, until the other side is done.
    #[hegel::test]
    fn messages_round_trip(tc: hegel::TestCase) {
        use hegel::generators::{integers, text, vecs};

        let payloads: Vec<String> = tc.draw(vecs(text()).max_size(5));
        let sent: Vec<Message> = payloads
            .into_iter()
            .map(|payload| Message {
                kind: tc.draw(integers::<u32>()),
                payload,
            })
            .collect();
        let raw: Vec<u8> = sent
            .iter()
            .flat_map(|m| encode(m.kind, &m.payload).unwrap())
            .collect();

        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let got = runtime.block_on(async {
            let mut reader = Reader::new(raw.as_slice());
            let mut got = Vec::new();
            while let Some(message) = reader.next().await.unwrap() {
                got.push(message);
            }
            got
        });
        assert_eq!(got, sent);
    }

    #[tokio::test]
    async fn refuses_what_is_not_sway() {
        let other = b"HTTP/1.1 400 Bad Request".as_slice();
        assert!(Reader::new(other).next().await.is_err());
        let cut = encode(0, "exit").unwrap();
        assert!(Reader::new(&cut[..cut.len() - 1]).next().await.is_err());
    }
}
