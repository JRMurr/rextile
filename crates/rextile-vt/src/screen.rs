//! Rex's Ghostty snapshot of a pane, which its stream starts with.

use std::io::Read;

use anyhow::{Context, Result};
use ghostty_vt::{
    Error, Terminal,
    snapshot::{self, Decoder},
    terminal::Options,
};

/// The snapshot of a terminal that nothing has been written to.
pub fn blank(columns: u16, rows: u16) -> Result<Vec<u8>> {
    let size = Options {
        cols: columns,
        rows,
        ..Options::default()
    };
    Ok(snapshot::encode(&Terminal::new(size)?)?.to_vec())
}

/// The snapshot at the start of `stream` and its length; `None` if `stream` ends before it does.
pub(crate) fn decode(stream: &[u8]) -> Result<Option<(Terminal, usize)>> {
    // The decoder calls a source that ends early as invalid as a damaged one, but reports one
    // that fails apart.
    let mut decoder = Decoder::new(Arriving(stream))?;
    match decoder.ready() {
        Err(Error::IoError) => return Ok(None),
        ready => ready.context("decoding snapshot")?,
    };
    loop {
        match decoder.next_page() {
            Ok(Some(_)) => {}
            Ok(None) => break,
            Err(Error::IoError) => return Ok(None),
            Err(err) => return Err(err).context("decoding snapshot history"),
        }
    }

    let len = decoder
        .source_offset()?
        .context("snapshot length unknown")?;
    let terminal = decoder
        .into_terminal()
        .context("decoder kept no terminal")?;
    Ok(Some((terminal, len)))
}

/// What has arrived of a stream: reading past it fails, as more may come.
struct Arriving<'a>(&'a [u8]);

impl Read for Arriving<'_> {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        if self.0.is_empty() && !buffer.is_empty() {
            return Err(std::io::ErrorKind::WouldBlock.into());
        }
        self.0.read(buffer)
    }
}

#[cfg(test)]
mod tests;
