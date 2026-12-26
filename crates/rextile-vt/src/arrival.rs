//! A stream's snapshot as it arrives, in parts of any size. Decoding tells whether it is whole, but
//! starts over each time: here that is read from the snapshot's framing.

use std::fmt;

use anyhow::{Context, Result, bail};

/// A damaged snapshot can claim to be longer than any real one; scrollback takes 10 MB by default.
const LONGEST: usize = 64 << 20;

/// What goes before the records: a magic and the format's version.
const ENVELOPE: usize = 10;
/// A record's tag, the length of its payload, and a checksum.
const HEADER: usize = 10;
/// The tag of the last record.
const FINISH: u16 = 6;

/// This build can't decode the snapshot; trying again gives the same.
#[derive(Debug)]
pub struct Unreadable;

impl fmt::Display for Unreadable {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(
            f,
            "can't read Rex's snapshot; its Rex may be newer than this rextile"
        )
    }
}

#[derive(Debug)]
pub struct Arrival {
    received: Vec<u8>,
    /// Where the first record that hasn't arrived whole starts.
    record: usize,
}

impl Default for Arrival {
    fn default() -> Self {
        Self {
            received: Vec::new(),
            record: ENVELOPE,
        }
    }
}

impl Arrival {
    /// Take in what came next. Once the snapshot is whole, gives what `read` makes of it, and the
    /// output that followed it. `read` also gives the snapshot's length, or `None` if it is cut
    /// short.
    pub fn take<T>(
        &mut self,
        bytes: &[u8],
        read: impl FnOnce(&[u8]) -> Result<Option<(T, usize)>>,
    ) -> Result<Option<(T, Vec<u8>)>> {
        // The first part shows whether this build knows the format.
        let first = self.received.is_empty();
        self.received.extend_from_slice(bytes);
        if !self.is_whole() && !first {
            if self.received.len() > LONGEST {
                bail!(Unreadable);
            }
            return Ok(None);
        }

        let Some((made, len)) = read(&self.received).context(Unreadable)? else {
            return Ok(None);
        };
        Ok(Some((made, self.received.split_off(len))))
    }

    /// Whether the last record has arrived.
    fn is_whole(&mut self) -> bool {
        while let Some((tag, len)) = self.header() {
            let next = self.record + HEADER + len;
            if self.received.len() < next {
                return false;
            }
            if tag == FINISH {
                return true;
            }
            self.record = next;
        }
        false
    }

    /// The tag and length of the record that starts at `record`.
    fn header(&self) -> Option<(u16, usize)> {
        let header = self.received.get(self.record..)?.first_chunk::<HEADER>()?;
        let [tag_low, tag_high, len @ .., _, _, _, _] = *header;
        let len = u32::from_le_bytes(len) as usize;
        Some((u16::from_le_bytes([tag_low, tag_high]), len))
    }
}

#[cfg(test)]
mod tests {
    use hegel::generators::{binary, integers};

    use super::*;
    use crate::screen::decode;

    const SHELL: &[u8] = include_bytes!("../../../fixtures/stream/shell.bin");

    fn read(stream: &[u8]) -> Result<Option<((), usize)>> {
        Ok(decode(stream)?.map(|(_, len)| ((), len)))
    }

    /// However the stream is cut up, the snapshot is read as soon as it is whole, and nothing after
    /// it is lost.
    #[hegel::test]
    fn a_snapshot_is_read_once_its_last_byte_is_here(tc: hegel::TestCase) {
        let (_, len) = decode(SHELL).unwrap().unwrap();
        let live = tc.draw(binary().max_size(40));
        let stream = [&SHELL[..len], &live].concat();
        let most = tc.draw(integers::<usize>().min_value(1).max_value(stream.len()));

        let mut arrival = Arrival::default();
        let mut rest = &stream[..];
        loop {
            let size = tc.draw(
                integers::<usize>()
                    .min_value(most.div_ceil(2))
                    .max_value(most),
            );
            let (part, later) = rest.split_at(size.min(rest.len()));
            rest = later;
            let here = stream.len() - rest.len();

            let taken = arrival.take(part, read).unwrap();
            assert_eq!(taken.is_some(), here >= len, "at {here} of {len}");
            if let Some(((), followed)) = taken {
                assert_eq!(followed, stream[len..here]);
                return;
            }
        }
    }

    /// Decoding is what takes long.
    #[test]
    fn a_snapshot_in_many_parts_is_decoded_twice_at_most() {
        let mut decoded = 0;
        let mut arrival = Arrival::default();
        for part in SHELL.chunks(64) {
            let taken = arrival.take(part, |stream| {
                decoded += 1;
                read(stream)
            });
            if taken.unwrap().is_some() {
                assert!(decoded <= 2, "decoded {decoded} times");
                return;
            }
        }
        panic!("never whole");
    }

    #[test]
    fn an_unknown_format_shows_at_once() {
        let mut other = SHELL.to_vec();
        other[0] ^= 0xff;
        let err = Arrival::default().take(&other[..64], read).unwrap_err();
        assert!(err.is::<Unreadable>());
    }
}
