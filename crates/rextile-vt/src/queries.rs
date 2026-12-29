//! Keeps a program's queries from the local terminal. Rex answers them, and also sends them here:
//! a second answer would reach the program as typing. What the terminal has to act on, and would
//! answer too, goes there with its answer turned off.
//!
//! Desktop notifications are kept from it too: the daemon shows them.

use ghostty_vt::osc::{CommandType, Parser};

const ESC: u8 = 0x1b;
const BEL: u8 = 0x07;
/// Either cancels the sequence it is in.
const CANCELS: [u8; 2] = [0x18, 0x1a];
const ST_FINAL: u8 = b'\\';

/// Longest sequence held while deciding what it is; no real query is as long.
const LONGEST_HELD: usize = 512;

/// `CSI t` operations that ask for a size, position, state or title.
const WINDOW_REPORTS: [&[u8]; 9] = [
    b"11", b"13", b"14", b"15", b"16", b"18", b"19", b"20", b"21",
];
/// OSC commands that ask for a color when given `?` for one.
const COLOR_COMMANDS: [&[u8]; 13] = [
    b"4", b"5", b"10", b"11", b"12", b"13", b"14", b"15", b"16", b"17", b"18", b"19", b"21",
];
/// OSC commands that can show a notification.
const NOTIFY_COMMANDS: [&[u8]; 2] = [b"9", b"777"];

const OSC: &[u8] = b"\x1b]";
const GRAPHICS: &[u8] = b"\x1b_G";
/// In a graphics command: don't answer, not even that it failed.
const QUIET: &[u8] = b"q=2";

/// Removes queries and notifications from program output, chunk by chunk.
#[derive(Default)]
pub struct Filter {
    state: State,
    /// The start of a sequence, held until it is settled.
    held: Vec<u8>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
enum State {
    #[default]
    Ground,
    /// In a sequence that may be one to remove.
    Holding,
    /// Inside one to remove, dropping it up to its terminator.
    Dropping,
    /// After ESC inside one to remove: its terminator, or a new sequence.
    DroppingEscape,
}

/// What a sequence is, as far as it has come.
#[derive(Debug, PartialEq)]
enum Verdict {
    Undecided,
    /// A query or a notification.
    Remove,
    /// The same, with its terminator yet to come.
    RemoveStart,
    Other,
}

impl Filter {
    /// `chunk` without queries and notifications. A sequence that may be one waits for the next chunk.
    pub fn filter(&mut self, chunk: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(chunk.len());
        for &byte in chunk {
            self.step(byte, &mut out);
        }
        out
    }

    fn step(&mut self, byte: u8, out: &mut Vec<u8>) {
        match self.state {
            State::Ground if byte == ESC => self.hold(),
            State::Ground => out.push(byte),

            State::Holding => {
                // ESC ends the sequence and starts another, unless it starts the terminator.
                if self.held.len() > 1 && self.held.last() == Some(&ESC) && byte != ST_FINAL {
                    self.held.pop();
                    if !notifies(&self.held) {
                        out.append(&mut self.held);
                    }
                    self.hold();
                }
                self.held.push(byte);
                self.settle(out);
            }

            State::Dropping if byte == BEL => self.state = State::Ground,
            State::Dropping if byte == ESC => self.state = State::DroppingEscape,
            State::Dropping => {}

            State::DroppingEscape if byte == ST_FINAL => self.state = State::Ground,
            State::DroppingEscape => {
                self.hold();
                self.step(byte, out);
            }
        }
    }

    fn hold(&mut self) {
        self.held = vec![ESC];
        self.state = State::Holding;
    }

    fn settle(&mut self, out: &mut Vec<u8>) {
        let verdict = judge(&self.held);
        self.state = match verdict {
            Verdict::Undecided if self.held.len() < LONGEST_HELD => return,
            Verdict::RemoveStart => State::Dropping,
            _ => State::Ground,
        };
        if verdict == Verdict::Other
            && let Some(quiet) = quieted(&self.held)
        {
            out.extend(quiet);
        } else if matches!(verdict, Verdict::Undecided | Verdict::Other) {
            out.append(&mut self.held);
            // The ESC may start a sequence of its own.
            if out.last() == Some(&ESC) {
                out.pop();
                self.hold();
            }
        }
        if self.state != State::Holding {
            self.held.clear();
        }
    }
}

/// Judge a sequence that starts with ESC and one more byte.
fn judge(sequence: &[u8]) -> Verdict {
    let body = &sequence[2..];
    match sequence[1] {
        b'[' => csi(body),
        b']' => osc(body),
        b'P' => dcs(body),
        b'_' => apc(body),
        _ => Verdict::Other,
    }
}

fn csi(body: &[u8]) -> Verdict {
    let Some((&last, parameters)) = body.split_last() else {
        return Verdict::Undecided;
    };
    if matches!(last, 0x20..=0x3f) {
        return Verdict::Undecided;
    }

    let prefix = parameters.first().filter(|b| matches!(b, b'<'..=b'?'));
    let query = match last {
        // Device attributes.
        b'c' => prefix != Some(&b'?'),
        // Status, cursor position and color scheme; with `>` it sets key modifiers.
        b'n' => matches!(prefix, None | Some(b'?')),
        // Whether a mode is set.
        b'p' => parameters.ends_with(b"$"),
        // Version. Without `>` it sets the cursor's shape.
        b'q' => prefix == Some(&b'>'),
        b't' => {
            let operation = parameters.split(|&b| b == b';').next();
            operation.is_some_and(|o| WINDOW_REPORTS.contains(&o))
        }
        // Kitty keyboard flags.
        b'u' => parameters == b"?",
        _ => false,
    };
    if query {
        Verdict::Remove
    } else {
        Verdict::Other
    }
}

/// Colors and notifications. One that both sets and asks is dropped whole.
fn osc(body: &[u8]) -> Verdict {
    let Some(end) = body.iter().position(|&b| b == b';') else {
        let mut commands = COLOR_COMMANDS.iter().chain(&NOTIFY_COMMANDS);
        let command = commands.any(|c| c.starts_with(body));
        return if command {
            Verdict::Undecided
        } else {
            Verdict::Other
        };
    };
    if NOTIFY_COMMANDS.contains(&&body[..end]) {
        return notification(body);
    }
    if !COLOR_COMMANDS.contains(&&body[..end]) {
        return Verdict::Other;
    }

    let Some(colors) = terminated(&body[end + 1..]) else {
        return Verdict::Undecided;
    };
    let asks = |color: &[u8]| color == b"?" || color.ends_with(b"=?");
    if colors.split(|&b| b == b';').any(asks) {
        Verdict::Remove
    } else {
        Verdict::Other
    }
}

fn notification(body: &[u8]) -> Verdict {
    if body.last().is_some_and(|last| CANCELS.contains(last)) {
        return Verdict::Other;
    }
    match terminated(body) {
        Some(command) if shows_notification(command) => Verdict::Remove,
        Some(_) => Verdict::Other,
        // Only a notification is as long.
        None if OSC.len() + body.len() >= LONGEST_HELD => Verdict::RemoveStart,
        None => Verdict::Undecided,
    }
}

/// Whether a sequence without its terminator is a notification: one that is cut short counts.
fn notifies(sequence: &[u8]) -> bool {
    sequence.strip_prefix(OSC).is_some_and(shows_notification)
}

fn shows_notification(command: &[u8]) -> bool {
    if let Some(texts) = command.strip_prefix(b"777;notify;") {
        return texts.contains(&b';');
    }
    command.starts_with(b"9;") && is_plain_osc_9(command)
}

/// Asks Ghostty's own parser, which Rex uses too: OSC 9 is also progress, folders and more. It
/// panics on a command it finds invalid, which no OSC 9 this short is.
fn is_plain_osc_9(command: &[u8]) -> bool {
    let Ok(mut parser) = Parser::new() else {
        return false;
    };
    for &byte in command {
        parser.next_byte(byte);
    }
    let kind = parser.end(BEL).command_type();
    matches!(kind, CommandType::ShowDesktopNotification)
}

/// `body` without the terminator it ends with, if it does.
fn terminated(body: &[u8]) -> Option<&[u8]> {
    body.strip_suffix(&[BEL])
        .or_else(|| body.strip_suffix(&[ESC, ST_FINAL]))
}

/// Terminfo capabilities (`+q`) and settings (`$q`).
fn dcs(body: &[u8]) -> Verdict {
    match body {
        b"" | b"+" | b"$" => Verdict::Undecided,
        b"+q" | b"$q" => Verdict::RemoveStart,
        _ => Verdict::Other,
    }
}

/// Kitty graphics commands with the action `q`, which test for support.
fn apc(body: &[u8]) -> Verdict {
    let Some((&b'G', control)) = body.split_first() else {
        return if body.is_empty() {
            Verdict::Undecided
        } else {
            Verdict::Other
        };
    };
    let asks = |control: &[u8]| control.split(|&b| b == b',').any(|pair| pair == b"a=q");

    if let Some(control) = control.strip_suffix(b";") {
        return if asks(control) {
            Verdict::RemoveStart
        } else {
            Verdict::Other
        };
    }
    match terminated(control) {
        Some(control) if asks(control) => Verdict::Remove,
        Some(_) => Verdict::Other,
        None => Verdict::Undecided,
    }
}

/// A graphics command, as far as its data, that isn't answered; `None` for other sequences.
fn quieted(sequence: &[u8]) -> Option<Vec<u8>> {
    let command = sequence.strip_prefix(GRAPHICS)?;
    let control = command.strip_suffix(b";").or_else(|| terminated(command))?;
    let end = &command[control.len()..];

    let pairs = control.split(|&b| b == b',');
    let others = pairs.filter(|pair| !pair.is_empty() && !pair.starts_with(b"q="));
    let pairs: Vec<&[u8]> = others.chain([QUIET]).collect();
    Some([GRAPHICS, &pairs.join(&b','), end].concat())
}

#[cfg(test)]
mod tests {
    use hegel::generators::{binary, integers, sampled_from, vecs};

    use super::*;

    const QUERIES: &[&[u8]] = &[
        b"\x1b[c",
        b"\x1b[0c",
        b"\x1b[>c",
        b"\x1b[=c",
        b"\x1b[5n",
        b"\x1b[6n",
        b"\x1b[?996n",
        b"\x1b[?2026$p",
        b"\x1b[4$p",
        b"\x1b[>q",
        b"\x1b[>0q",
        b"\x1b[?u",
        b"\x1b[14t",
        b"\x1b[18t",
        b"\x1b]11;?\x1b\\",
        b"\x1b]10;?\x07",
        b"\x1b]4;1;?;2;?\x1b\\",
        b"\x1b]21;foreground=?\x1b\\",
        b"\x1bP+q544e\x1b\\",
        b"\x1bP$qm\x1b\\",
        b"\x1b_Gi=31,s=1,v=1,a=q,t=d,f=24;AAAA\x1b\\",
        b"\x1b_Ga=q,i=1\x1b\\",
        b"\x1b]777;notify;Build;done\x07",
        b"\x1b]9;4 tests failed\x1b\\",
        b"\x1b]9;42;\xc3\xa9\x07",
    ];

    const OTHERS: &[&[u8]] = &[
        b"plain text\r\n",
        "caf\u{e9} \u{10eeee}".as_bytes(),
        b"\x1b7",
        b"\x1b[1;31m",
        b"\x1b[2;3H",
        b"\x1b[>4;2m",
        b"\x1b[>4n",
        b"\x1b[?2026h",
        b"\x1b[!p",
        b"\x1b[5 q",
        b"\x1b[1\"q",
        b"\x1b[=1;1u",
        b"\x1b[>1u",
        b"\x1b[<u",
        b"\x1b[u",
        b"\x1b[22;0t",
        b"\x1b[8;24;80t",
        b"\x1b]11;#102030\x1b\\",
        b"\x1b]4;1;rgb:aa/bb/cc\x07",
        b"\x1b]8;;https://example.com/?q=?\x1b\\",
        b"\x1b]52;c;?\x07",
        b"\x1b]7;file://attic/home\x1b\\",
        b"\x1b_Ga=T,f=24,s=1,v=1,i=1,q=2;/wAA\x1b\\",
        b"\x1bPq#0;2;0;0;0\x1b\\",
        // Progress and a folder.
        b"\x1b]9;4;1;50\x07",
        b"\x1b]9;9;/srv\x1b\\",
        b"\x1b]777;precmd\x1b\\",
        // Cancelled.
        b"\x1b]9;Build done\x18",
        // Cut short by what follows.
        b"\x1b]11;?\x1b[1m",
        b"\x1b[12\x1b[1m",
        b"\x1b\x1b[1m",
    ];

    /// Graphics commands that are answered, and what is relayed of them.
    const ANSWERED: &[(&[u8], &[u8])] = &[
        (b"\x1b_Ga=p,i=1\x1b\\", b"\x1b_Ga=p,i=1,q=2\x1b\\"),
        (b"\x1b_Ga=p,i=1\x07", b"\x1b_Ga=p,i=1,q=2\x07"),
        // Fails aloud.
        (
            b"\x1b_Gq=1,a=T,f=24,i=1;/wAA\x1b\\",
            b"\x1b_Ga=T,f=24,i=1,q=2;/wAA\x1b\\",
        ),
        (b"\x1b_Gm=0;/wAA\x1b\\", b"\x1b_Gm=0,q=2;/wAA\x1b\\"),
        (b"\x1b_G;/wAA\x1b\\", b"\x1b_Gq=2;/wAA\x1b\\"),
        // A notification counts though it is cut short.
        (b"\x1b]9;Build done\x1b[1m", b"\x1b[1m"),
    ];

    fn relayed(sequence: &'static [u8]) -> &'static [u8] {
        let answered = ANSWERED.iter().find(|(sent, _)| *sent == sequence);
        answered.map_or(sequence, |(_, relayed)| relayed)
    }

    /// Only queries are removed, wherever the output is cut into chunks.
    #[hegel::test]
    fn queries_are_removed_and_the_rest_is_kept(tc: hegel::TestCase) {
        let answered: Vec<&[u8]> = ANSWERED.iter().map(|&(sent, _)| sent).collect();
        let sequences = [QUERIES, OTHERS, &answered].concat();
        let drawn = tc.draw(vecs(sampled_from(sequences)));
        let output = drawn.concat();
        let kept = drawn.into_iter().filter(|s| !QUERIES.contains(s));
        let kept: Vec<&[u8]> = kept.map(relayed).collect();

        let mut cuts = tc.draw(vecs(integers::<usize>().max_value(output.len())));
        cuts.extend([0, output.len()]);
        cuts.sort();
        let mut filter = Filter::default();
        let filtered: Vec<u8> = cuts
            .windows(2)
            .flat_map(|cut| filter.filter(&output[cut[0]..cut[1]]))
            .collect();

        assert_eq!(
            String::from_utf8_lossy(&filtered),
            String::from_utf8_lossy(&kept.concat())
        );
    }

    /// Whatever a program writes, cut short or not, its pane goes on.
    #[hegel::test]
    fn any_would_be_notification_is_judged(tc: hegel::TestCase) {
        let command = tc.draw(sampled_from(NOTIFY_COMMANDS.to_vec()));
        let start = tc.draw(sampled_from(vec![
            "", ";", ";notify", ";notify;", ";1", ";4;", ";12;",
        ]));
        let rest = tc.draw(binary().max_size(2 * LONGEST_HELD));
        let end = tc.draw(sampled_from(vec!["\x07", "\x1b\\", "\x1b[m", "\x18"]));
        let output = [OSC, command, start.as_bytes(), &rest, end.as_bytes()].concat();
        Filter::default().filter(&output);
    }

    #[test]
    fn a_long_notification_is_removed_whole() {
        let long = [b"\x1b]9;", &[b'x'; 2 * LONGEST_HELD][..], b"\x07after"].concat();
        assert_eq!(Filter::default().filter(&long), b"after");
    }

    #[test]
    fn output_after_an_endless_sequence_still_comes() {
        let endless = [b"\x1b]11;", &[b'x'; 2 * LONGEST_HELD][..]].concat();
        assert_eq!(Filter::default().filter(&endless), endless);
    }
}
