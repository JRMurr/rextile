//! Rex's in-band messages on a block's data stream.
//!
//! Rex interleaves APC messages, `ESC _ rex1;<nonce>;<json> ESC \`, with the program's output.
//! The nonce, from the stream's welcome, tells them apart from APCs the program writes.

const TERMINATOR: &[u8] = b"\x1b\\";

/// A run of the data stream: program output, or a message from Rex.
#[derive(Debug, PartialEq)]
pub enum Piece {
    Output(Vec<u8>),
    /// A message's JSON.
    Message(Vec<u8>),
}

/// Splits a data stream, chunk by chunk, into program output and Rex messages.
pub struct Splitter {
    /// What starts a message: `ESC _ rex1;<nonce>;`.
    marker: Vec<u8>,
    /// Stream bytes not yet split: a message or a marker still arriving.
    held: Vec<u8>,
}

impl Splitter {
    pub fn new(nonce: u64) -> Self {
        Self {
            marker: format!("\x1b_rex1;{nonce};").into_bytes(),
            held: Vec::new(),
        }
    }

    /// The pieces of `chunk`, in stream order. Bytes that may start a message are held until the
    /// chunk that settles it.
    pub fn split(&mut self, chunk: &[u8]) -> Vec<Piece> {
        self.held.extend_from_slice(chunk);
        let mut pieces = Vec::new();
        let mut start = 0;

        loop {
            let rest = &self.held[start..];
            let Some(at) = find(rest, &self.marker) else {
                let output = rest.len() - self.partial_marker_len(rest);
                push_output(&mut pieces, &rest[..output]);
                start += output;
                break;
            };

            push_output(&mut pieces, &rest[..at]);
            let body = &rest[at + self.marker.len()..];
            let Some(end) = find(body, TERMINATOR) else {
                start += at;
                break;
            };

            pieces.push(Piece::Message(body[..end].to_vec()));
            start += at + self.marker.len() + end + TERMINATOR.len();
        }

        self.held.drain(..start);
        pieces
    }

    /// How many of `bytes`' last bytes are the start of a marker.
    fn partial_marker_len(&self, bytes: &[u8]) -> usize {
        (1..self.marker.len().min(bytes.len() + 1))
            .rev()
            .find(|&len| bytes.ends_with(&self.marker[..len]))
            .unwrap_or(0)
    }
}

fn push_output(pieces: &mut Vec<Piece>, output: &[u8]) {
    if !output.is_empty() {
        pieces.push(Piece::Output(output.to_vec()));
    }
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

#[cfg(test)]
mod tests {
    use super::*;
    use hegel::generators::{binary, from_regex, integers, sampled_from, vecs};

    /// Program output: arbitrary bytes, and pieces that look like the start of a message.
    fn draw_output(tc: &hegel::TestCase, marker: &[u8]) -> Vec<u8> {
        match tc.draw(integers::<u8>().max_value(3)) {
            0 => tc.draw(binary().max_size(16)),
            1 => marker[..tc.draw(integers::<usize>().max_value(marker.len() - 1))].to_vec(),
            2 => b"\x1b_rex1;1;{\"type\":\"resize\"}\x1b\\".to_vec(),
            _ => tc.draw(sampled_from(vec![
                b"\x1b".to_vec(),
                TERMINATOR.to_vec(),
                b"\x1b_Gf=24;AAAA\x1b\\".to_vec(),
            ])),
        }
    }

    /// JSON never holds a raw ESC.
    fn draw_message(tc: &hegel::TestCase) -> Vec<u8> {
        tc.draw(from_regex("[ -~]{0,40}").fullmatch(true))
            .into_bytes()
    }

    /// Feed `stream` in chunks cut at `cuts`, merging adjacent output.
    fn split_all(splitter: &mut Splitter, stream: &[u8], cuts: &[usize]) -> Vec<Piece> {
        let mut bounds: Vec<usize> = cuts.iter().map(|cut| cut % (stream.len() + 1)).collect();
        bounds.extend([0, stream.len()]);
        bounds.sort();

        let mut pieces: Vec<Piece> = Vec::new();
        for window in bounds.windows(2) {
            for piece in splitter.split(&stream[window[0]..window[1]]) {
                match (pieces.last_mut(), piece) {
                    (Some(Piece::Output(last)), Piece::Output(more)) => last.extend(more),
                    (_, piece) => pieces.push(piece),
                }
            }
        }
        pieces
    }

    /// Program output and Rex messages, interleaved and cut into chunks anywhere, come back
    /// apart: every message, and all program output between them, in order.
    #[hegel::test]
    fn split_separates_messages_from_output(tc: hegel::TestCase) {
        let nonce = tc.draw(integers::<u64>().min_value(2));
        let mut splitter = Splitter::new(nonce);
        let marker = splitter.marker.clone();

        let mut stream = Vec::new();
        let mut expected: Vec<Piece> = Vec::new();
        for _ in 0..tc.draw(integers::<usize>().max_value(8)) {
            let output: Vec<u8> = (0..tc.draw(integers::<usize>().max_value(4)))
                .flat_map(|_| draw_output(&tc, &marker))
                .collect();
            let message = draw_message(&tc);

            stream.extend(&output);
            stream.extend(&marker);
            stream.extend(&message);
            stream.extend(TERMINATOR);
            if !output.is_empty() {
                expected.push(Piece::Output(output));
            }
            expected.push(Piece::Message(message));
        }
        tc.assume(
            stream
                .windows(marker.len())
                .filter(|w| *w == marker)
                .count()
                == expected
                    .iter()
                    .filter(|p| matches!(p, Piece::Message(_)))
                    .count(),
        );

        let cuts = tc.draw(vecs(integers::<usize>()).max_size(10));
        assert_eq!(split_all(&mut splitter, &stream, &cuts), expected);
    }

    /// Output with no message in it all comes out once the stream reaches a point where no
    /// message can be starting.
    #[hegel::test]
    fn split_passes_output_through(tc: hegel::TestCase) {
        let nonce = tc.draw(integers::<u64>().min_value(2));
        let mut splitter = Splitter::new(nonce);
        let marker = splitter.marker.clone();

        let output: Vec<u8> = (0..tc.draw(integers::<usize>().max_value(6)))
            .flat_map(|_| draw_output(&tc, &marker))
            .collect();
        tc.assume(!output.windows(marker.len()).any(|w| w == marker));
        const NOT_IN_MARKER: &[u8] = b"!";
        let stream = [output.as_slice(), NOT_IN_MARKER].concat();

        let cuts = tc.draw(vecs(integers::<usize>()).max_size(10));
        assert_eq!(
            split_all(&mut splitter, &stream, &cuts),
            vec![Piece::Output(stream.clone())]
        );
    }
}
