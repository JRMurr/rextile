use hegel::generators::{binary, from_regex, integers, sampled_from};

use super::*;

const SHELL: &[u8] = include_bytes!("../../../../fixtures/stream/shell.bin");

/// A small terminal with some content, as Rex would snapshot it.
fn draw_snapshot(tc: &hegel::TestCase) -> Vec<u8> {
    const CONTROLS: &[&str] = &[
        "\r\n",
        "\x1b[1;31m",
        "\x1b[2J",
        "\x1b[?1049h",
        "\x1b[?1049l",
    ];

    let mut terminal = Terminal::new(Options {
        cols: tc.draw(integers::<u16>().min_value(2).max_value(20)),
        rows: tc.draw(integers::<u16>().min_value(2).max_value(6)),
        ..Options::default()
    })
    .unwrap();
    for _ in 0..tc.draw(integers::<usize>().max_value(20)) {
        let text = tc.draw(from_regex("[a-z0-9 ]{0,30}").fullmatch(true));
        terminal.vt_write(text.as_bytes());
        terminal.vt_write(tc.draw(sampled_from(CONTROLS.to_vec())).as_bytes());
    }
    snapshot::encode(&terminal).unwrap().to_vec()
}

fn len(stream: &[u8]) -> Result<Option<usize>> {
    Ok(decode(stream)?.map(|(_, len)| len))
}

/// Whatever follows it in the stream.
#[hegel::test]
fn a_snapshot_s_length_is_told(tc: hegel::TestCase) {
    let snapshot = draw_snapshot(&tc);
    let live = tc.draw(binary().max_size(64));
    let stream = [snapshot.as_slice(), &live].concat();

    assert_eq!(len(&stream).unwrap(), Some(snapshot.len()));
}

#[hegel::test]
fn a_snapshot_cut_short_is_waited_for(tc: hegel::TestCase) {
    let snapshot = draw_snapshot(&tc);
    let cut = tc.draw(integers::<usize>().max_value(snapshot.len() - 1));

    assert_eq!(len(&snapshot[..cut]).unwrap(), None);
}

/// Damage shows at once, but in a length: that one may read as a longer snapshot still
/// arriving.
#[test]
fn a_damaged_snapshot_is_never_taken() {
    const LENGTHS: usize = 8;

    let whole = len(SHELL).unwrap().expect("a whole snapshot");
    let mut waiting = Vec::new();
    for at in 0..whole {
        let mut damaged = SHELL.to_vec();
        damaged[at] ^= 0xff;
        match len(&damaged) {
            Err(_) => {}
            Ok(None) => waiting.push(at),
            Ok(Some(_)) => panic!("taken with byte {at} damaged"),
        }
    }
    assert!(waiting.len() < LENGTHS, "waits for more at {waiting:?}");
}

#[test]
fn rex_s_messages_follow_its_snapshot() {
    const REX_APC: &[u8] = b"\x1b_rex1;";

    let whole = len(SHELL).unwrap().expect("a whole snapshot");
    assert!(SHELL[whole..].starts_with(REX_APC));
}
