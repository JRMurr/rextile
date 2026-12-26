use ghostty_vt::terminal::Options;
use hegel::generators::{integers, sampled_from, vecs};

use super::*;
use crate::theme::settings;

const SHELL: &[u8] = include_bytes!("../../../../fixtures/stream/shell.bin");
const TEXT: RgbColor = rgb(0xcd, 0xd6, 0xf4);
const BACKGROUND: RgbColor = rgb(0x1e, 0x1e, 0x2e);
const RED: RgbColor = rgb(0xff, 0, 0);
const COLUMNS: u16 = 20;
const ROWS: u16 = 4;

const fn rgb(r: u8, g: u8, b: u8) -> RgbColor {
    RgbColor { r, g, b }
}

fn theme() -> Theme {
    colored("foreground = cdd6f4\nbackground = 1e1e2e")
}

fn colored(file: &str) -> Theme {
    Theme::new(&settings(file)).0
}

fn grid(output: &str) -> Grid {
    let size = Options {
        cols: COLUMNS,
        rows: ROWS,
        ..Options::default()
    };
    let mut grid = Grid::new(Terminal::new(size).unwrap(), theme()).unwrap();
    grid.write(output.as_bytes());
    grid
}

fn row(output: &str) -> Row {
    grid(output).frame(Focus::Here).unwrap().rows[0].clone()
}

fn texts(row: &Row) -> Vec<(u16, &str)> {
    row.words
        .iter()
        .map(|word| (word.column(0), word.text.as_str()))
        .collect()
}

#[test]
fn a_ligature_s_cells_stay_in_one_word() {
    assert_eq!(
        texts(&row("a -> b != c\r\n")),
        [(0, "a"), (2, "->"), (5, "b"), (7, "!="), (10, "c"),]
    );
}

/// Programs mark where a redraw begins and ends, so that none is shown half done.
#[test]
fn a_redraw_shows_once_it_is_whole() {
    let mut grid = grid("old");
    let mut shown = |output: &str| {
        grid.write(output.as_bytes());
        grid.frame(Focus::Here).unwrap().rows[0].words[0]
            .text
            .clone()
    };
    assert_eq!(shown(""), "old");
    assert_eq!(shown("\x1b[?2026h\rnew"), "old");
    assert_eq!(shown("er\x1b[?2026l"), "newer");
    // The next one can begin before the last was ever shown.
    assert_eq!(
        shown("\x1b[?2026h\rnewest\x1b[?2026l\x1b[?2026h\r\x1b[K"),
        "newest"
    );
}

#[test]
fn a_redraw_that_takes_too_long_shows() {
    let mut grid = grid("old");
    grid.write(b"\x1b[?2026h\rnew");
    assert!(grid.held().unwrap().is_some());

    grid.canvas().redrawing = Some(Instant::now() - LONGEST_REDRAW);
    assert_eq!(grid.held().unwrap(), None);
    assert_eq!(
        texts(&grid.frame(Focus::Here).unwrap().rows[0]),
        [(0, "new")]
    );
}

#[test]
fn a_change_of_look_splits_a_word() {
    let row = row("-\x1b[38;2;255;0;0m>\r\n");
    assert_eq!(texts(&row), [(0, "-"), (1, ">")]);
    assert_eq!(row.words[0].look.color, TEXT);
    assert_eq!(row.words[1].look.color, RED);
}

/// A program that underlines or fills part of a ligature leaves it whole.
#[test]
fn fills_and_rules_dont_split_a_word() {
    let row = row("-\x1b[4;48;2;255;0;0m>\r\n");
    assert_eq!(texts(&row), [(0, "->")]);
    assert_eq!(
        row.fills,
        [Fill {
            columns: 1..2,
            color: RED
        }]
    );
    assert_eq!(
        row.rules,
        [Ruled {
            rule: Rule::Under(Underline::Single),
            columns: 1..2,
            color: TEXT,
        }]
    );
}

#[test]
fn a_block_cursor_splits_a_word_and_takes_the_background_s_color() {
    let mut grid = grid("=>\x1b[D");
    let frame = grid.frame(Focus::Here).unwrap();
    assert_eq!(texts(&frame.rows[0]), [(0, "="), (1, ">")]);
    assert_eq!(frame.rows[0].words[1].look.color, BACKGROUND);
    let cursor = frame.cursor.as_ref().unwrap();
    assert_eq!((cursor.row, cursor.columns.clone()), (0, 1..2));
    assert_eq!(cursor.shape, Shape::Block);
}

/// The ligature forms again once the cursor has left, though nothing was written there.
#[test]
fn a_word_is_whole_again_once_the_cursor_leaves() {
    let mut grid = grid("=>\x1b[D");
    grid.frame(Focus::Here).unwrap();
    grid.write(b"\r\n");
    let frame = grid.frame(Focus::Here).unwrap();
    assert_eq!(texts(&frame.rows[0]), [(0, "=>")]);
}

#[test]
fn without_focus_the_cursor_is_hollow_and_splits_nothing() {
    let mut grid = grid("=>\x1b[D");
    let frame = grid.frame(Focus::Elsewhere).unwrap();
    assert_eq!(texts(&frame.rows[0]), [(0, "=>")]);
    assert_eq!(frame.cursor.as_ref().unwrap().shape, Shape::Hollow);
}

/// Away, it hides nothing: the text under it is drawn as ever.
#[test]
fn a_blinking_cursor_goes_away_and_comes_back() {
    let mut grid = grid("=>\x1b[D\x1b[1 q");
    let mut at = |beat| {
        grid.beat(beat);
        let frame = grid.frame(Focus::Here).unwrap();
        assert!(frame.blinks);
        (frame.cursor.is_some(), frame.rows[0].words.len())
    };
    assert_eq!(at(Beat::On), (true, 2));
    assert_eq!(at(Beat::Off), (false, 1));
    assert_eq!(at(Beat::On), (true, 2));

    // Without the focus it stays.
    grid.beat(Beat::Off);
    let frame = grid.frame(Focus::Elsewhere).unwrap();
    assert!(!frame.blinks && frame.cursor.is_some());
}

#[test]
fn the_cursor_blinks_as_the_program_says_or_else_the_user() {
    for (output, usual, blinks) in [
        ("", true, true),
        ("", false, false),
        ("\x1b[2 q", true, false),
        ("\x1b[1 q", false, true),
        ("\x1b[2 q\x1b[0 q", true, true),
        ("\x1b[?25l", true, false),
    ] {
        let mut grid = grid(output);
        grid.blink(usual).unwrap();
        let frame = grid.frame(Focus::Here).unwrap();
        assert_eq!(frame.blinks, blinks, "{output:?} {usual}");
    }
}

#[test]
fn a_bell_is_told() {
    assert_eq!(grid("").write(b"a\x07b"), [Did::Rang]);
    // This one ends a title.
    assert_eq!(grid("").write(b"\x1b]2;title\x07"), []);
}

#[test]
fn wide_characters_take_two_columns() {
    let row = row("\x1b[41m漢x\r\n");
    assert_eq!(row.words[0].columns(0), 0..2);
    assert_eq!(row.words.last().unwrap().text.chars().last(), Some('x'));
    let last = row.words.last().unwrap();
    assert_eq!(last.columns(last.text.len() - 1), 2..3);
    assert_eq!(row.fills[0].columns, 0..3);
}

#[test]
fn inverse_swaps_colors() {
    let row = row("\x1b[7mx\r\n");
    assert_eq!(row.words[0].look.color, BACKGROUND);
    assert_eq!(
        row.fills,
        [Fill {
            columns: 0..1,
            color: TEXT
        }]
    );
}

#[test]
fn opens_from_what_rex_sends_and_waits_for_all_of_it() {
    let (_, len) = Grid::open(SHELL, theme()).unwrap().expect("a snapshot");
    assert!(Grid::open(&SHELL[..len - 1], theme()).unwrap().is_none());
    let (mut grid, _) = Grid::open(&SHELL[..len], theme()).unwrap().unwrap();
    let frame = grid.frame(Focus::Here).unwrap();
    assert!(frame.rows.iter().any(|row| !row.words.is_empty()));
}

/// Rex answers what programs ask; answers of our own must not pile up.
#[test]
fn keeps_no_answers() {
    let mut grid = grid("\x1b[c\x1b[6n");
    assert!(!grid.terminal.has_events());
    grid.write(b"\x1b[c");
    assert!(!grid.terminal.has_events());
}

const PIECES: &[&str] = &[
    "->",
    "=>",
    "a",
    " ",
    "  ",
    "漢",
    "e\u{301}",
    "👩‍🚀",
    "\t",
    "\r\n",
    "\x1b[D",
    "\x1b[A",
    "\x1b[H",
    "\x1b[1m",
    "\x1b[31m",
    "\x1b[7m",
    "\x1b[4m",
    "\x1b[0m",
    "\x1b[K",
    "\x1b[L",
    "\x1b[?25l",
    "\x1b[?25h",
    "\x1b[?1049h",
    "\x1b[?1049l",
];

fn pieces(tc: &hegel::TestCase) -> String {
    tc.draw(vecs(sampled_from(PIECES.to_vec())).max_size(30))
        .concat()
}

const REPORTS_FOCUS: &str = "\x1b[?1004h";
const GAINED: &str = "\x1b[I";
const LOST: &str = "\x1b[O";

#[test]
fn a_program_that_asks_is_told_of_the_focus() {
    let mut grid = grid(REPORTS_FOCUS);
    let told = [Focus::Here, Focus::Elsewhere].map(|focus| grid.turn(focus).unwrap());
    assert_eq!(told, [Some(GAINED.into()), Some(LOST.into())]);
}

/// A program hears of each change once, while it asks to.
#[hegel::test]
fn focus_is_told_when_it_changes(tc: hegel::TestCase) {
    let mut grid = grid("");
    let mut asks = false;
    let mut last = None;
    for _ in 0..tc.draw(integers::<usize>().max_value(12)) {
        if tc.draw(sampled_from(vec![true, false])) {
            asks = !asks;
            grid.write(if asks { REPORTS_FOCUS } else { "\x1b[?1004l" }.as_bytes());
        }
        let focus = tc.draw(sampled_from(vec![Focus::Here, Focus::Elsewhere]));
        let told = grid.turn(focus).unwrap();
        assert_eq!(told.is_some(), asks && last != Some(focus));
        last = Some(focus);
    }
}

/// Rows kept from the frame before are what a grid that draws them for the first time gives.
#[hegel::test]
fn a_frame_doesnt_depend_on_earlier_ones(tc: hegel::TestCase) {
    let mut kept = grid("");
    let mut all = String::new();
    for _ in 0..tc.draw(integers::<usize>().min_value(1).max_value(4)) {
        let output = pieces(&tc);
        let focus = tc.draw(sampled_from(vec![Focus::Here, Focus::Elsewhere]));
        kept.write(output.as_bytes());
        all.push_str(&output);
        assert_eq!(
            *kept.frame(focus).unwrap(),
            *grid(&all).frame(focus).unwrap()
        );
    }
}

/// Words, in order, cover every cell with text once, and none holds a blank.
#[hegel::test]
fn words_hold_each_cell_s_text_once(tc: hegel::TestCase) {
    let mut grid = grid(&pieces(&tc));
    let frame = grid.frame(Focus::Here).unwrap().clone();
    for (y, row) in frame.rows.iter().enumerate() {
        let mut columns = Vec::new();
        for word in &row.words {
            assert!(!word.text.contains(' '), "{word:?}");
            columns.extend(word.cells.iter().map(|(_, columns)| columns.start));
        }
        assert!(columns.is_sorted_by(|a, b| a < b), "{columns:?}");
        assert!(columns.iter().all(|&column| column < COLUMNS));
        assert_eq!(columns, inked(&grid.terminal, y as u16), "row {y}");
    }
}

/// The columns of a row that hold text other than a space.
fn inked(terminal: &Terminal, y: u16) -> Vec<u16> {
    use ghostty_vt::terminal::{Point, PointCoordinate};
    (0..COLUMNS)
        .filter(|&x| {
            let at = Point::Active(PointCoordinate { x, y: y.into() });
            let cell = terminal.grid_ref(at).unwrap().cell().unwrap();
            cell.has_text().unwrap() && cell.codepoint().unwrap() != u32::from(' ')
        })
        .collect()
}

#[test]
fn a_theme_colors_the_palette_unless_the_program_did() {
    let mut grid = grid("\x1b]4;2;#010203\x07\x1b[31mr\x1b[32mg\r\n");
    grid.recolor(colored("palette = 1=#aa0000\npalette = 2=#00aa00"))
        .unwrap();
    let row = &grid.frame(Focus::Here).unwrap().rows[0];
    let colors: Vec<_> = row.words.iter().map(|word| word.look.color).collect();
    assert_eq!(colors, [rgb(0xaa, 0, 0), rgb(1, 2, 3)]);
}

#[test]
fn a_theme_colors_the_cursor_and_the_text_under_it() {
    let mut grid = grid("a\x1b[D");
    grid.recolor(colored("cursor-color = ff0000\ncursor-text = 00ff00"))
        .unwrap();
    let frame = grid.frame(Focus::Here).unwrap();
    assert_eq!(frame.cursor.as_ref().unwrap().color, RED);
    assert_eq!(frame.rows[0].words[0].look.color, rgb(0, 0xff, 0));
}

#[test]
fn new_colors_show_on_rows_that_didnt_change() {
    let mut grid = grid("kept\r\n");
    grid.frame(Focus::Here).unwrap();
    grid.recolor(colored("foreground = ff0000")).unwrap();
    let row = &grid.frame(Focus::Here).unwrap().rows[0];
    assert_eq!(row.words[0].look.color, RED);
}

#[test]
fn several_lines_are_safe_to_paste_only_if_the_program_marks_pastes() {
    let safe = |output: &str, text: &str| grid(output).is_safe(text).unwrap();
    assert!(safe("", "one line"));
    assert!(!safe("", "rm -rf a\n"));
    assert!(!safe("", "rm -rf a\r"));
    assert!(safe("\x1b[?2004h", "one\ntwo\n"));
    assert!(!safe("\x1b[?2004h", "one\x1b[201~\ntwo"));
}
