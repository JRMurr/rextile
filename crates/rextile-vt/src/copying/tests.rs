use ghostty_vt::{
    Terminal,
    key::Mods,
    screen::{CellWide, Screen},
    terminal::Options,
};
use hegel::generators::{integers, sampled_from, vecs};

use super::*;
use crate::{
    grid::{Focus, Shape},
    theme::{Theme, settings},
};

const CELL: (u32, u32) = (8, 16);
const MOVES: [To; 27] = [
    To::Left,
    To::Right,
    To::Up,
    To::Down,
    To::WordForward,
    To::WordBackward,
    To::WordEnd,
    To::BigWordForward,
    To::BigWordBackward,
    To::BigWordEnd,
    To::LineStart,
    To::LineFirstNonBlank,
    To::LineEnd,
    To::ScreenTop,
    To::ScreenMiddle,
    To::ScreenBottom,
    To::HalfPageUp,
    To::HalfPageDown,
    To::PageUp,
    To::PageDown,
    To::ScrollUp,
    To::ScrollDown,
    To::HistoryTop,
    To::HistoryBottom,
    To::ParagraphBackward,
    To::ParagraphForward,
    To::MatchingBracket,
];
/// Those that stay in a line, or go over its words, whatever the window's size.
const IN_TEXT: [To; 13] = [
    To::Left,
    To::Right,
    To::WordForward,
    To::WordBackward,
    To::WordEnd,
    To::BigWordForward,
    To::BigWordBackward,
    To::BigWordEnd,
    To::LineStart,
    To::LineFirstNonBlank,
    To::LineEnd,
    To::HistoryTop,
    To::MatchingBracket,
];
const LINES: [&str; 9] = [
    "",
    "one",
    "  two three-four",
    "好的 wide 字",
    "fn main() { call(a[0]); }",
    "a_b.c  d",
    "((x)",
    "the quick brown fox jumps over",
    "日本語日本語日本語",
];

fn live(columns: u16, rows: u16, output: &str) -> Grid {
    let options = Options {
        cols: columns,
        rows,
        max_scrollback: 1 << 20,
    };
    let theme = Theme::new(&settings("search-selected-background = 000002")).0;
    let mut grid = Grid::new(Terminal::new(options).unwrap(), theme).unwrap();
    grid.resize(size(columns, rows)).unwrap();
    grid.write(output.as_bytes());
    grid
}

fn size(columns: u16, rows: u16) -> Size {
    Size {
        columns,
        rows,
        cell: CELL,
    }
}

fn copying(columns: u16, rows: u16, output: &str) -> Copying {
    Copying::new(&live(columns, rows, output)).unwrap()
}

impl Copying {
    fn moved(&mut self, moves: &[To]) -> &mut Self {
        for &to in moves {
            self.go_by(to, 1);
        }
        self
    }

    fn go_by(&mut self, to: To, count: u32) -> &mut Self {
        self.done(Operation::Move(Move {
            to,
            count: Some(count),
            select: false,
        }))
    }

    fn done(&mut self, operation: Operation) -> &mut Self {
        assert_eq!(self.perform(operation).unwrap(), Done::Stays);
        self
    }

    fn selecting(&mut self, mode: Kind) -> &mut Self {
        self.done(Operation::Select { mode })
    }

    fn place(&self) -> (u32, u16) {
        let at = self.at().unwrap();
        (at.y, at.x)
    }

    fn yanked(&mut self) -> String {
        match self.perform(Operation::Yank).unwrap() {
            Done::Copies(text) => text,
            done => panic!("{done:?}"),
        }
    }

    /// Where the cursor is drawn.
    fn drawn(&mut self) -> (u16, std::ops::Range<u16>) {
        let frame = self.grid.frame(Focus::Here).unwrap();
        let cursor = frame.cursor.clone().expect("a cursor");
        assert_eq!(cursor.shape, Shape::Block);
        assert_eq!((cursor.color.r, cursor.color.g, cursor.color.b), (0, 0, 2));
        assert!(!frame.blinks);
        (cursor.row, cursor.columns)
    }
}

#[test]
fn what_scrolled_away_is_selected_and_copied() {
    let lines: Vec<String> = (0..50).map(|line| format!("line {line}")).collect();
    let mut copying = copying(20, 4, &lines.join("\r\n"));
    assert_eq!(copying.place(), (49, 6));
    copying.go_by(To::Up, 40).moved(&[To::LineStart]);
    assert_eq!(copying.drawn(), (0, 0..1));

    copying.selecting(Kind::Char).go_by(To::Down, 1);
    copying.moved(&[To::LineEnd]);
    assert_eq!(copying.yanked(), "line 9\nline 10");
}

/// A program's output, an erased scrollback and its leaving a full screen included.
#[test]
fn output_that_comes_meanwhile_changes_nothing() {
    let mut live = live(20, 3, "one\r\ntwo");
    let mut copying = Copying::new(&live).unwrap();
    copying.selecting(Kind::Line).moved(&[To::Up]);
    live.write("\x1b[2J\x1b[3J\x1b[?1049h".as_bytes());
    live.write("new\r\n".repeat(50).as_bytes());

    assert_eq!(copying.drawn(), (0, 2..3));
    assert_eq!(copying.yanked(), "one\ntwo");
}

#[test]
fn it_begins_in_view() {
    let mut live = live(20, 3, &"line\r\n".repeat(20));
    live.scroll(ScrollViewport::Top);
    let mut copying = Copying::new(&live).unwrap();
    assert_eq!(copying.place(), (2, 0));
    assert_eq!(copying.drawn().0, 2);
}

/// Output is cut anywhere, such as in the middle of a character or a color.
#[test]
fn it_begins_in_the_middle_of_a_sequence() {
    for start in ["\x1b[38;2;2".as_bytes(), &"é".as_bytes()[..1]] {
        let mut live = live(20, 3, "text");
        live.write(start);
        let mut copying = Copying::new(&live).unwrap();
        copying.moved(&[To::LineStart]);
        assert_eq!(copying.selecting(Kind::Line).yanked(), "text");
    }
}

#[test]
fn a_full_screen_program_s_text_is_copied() {
    let mut live = live(20, 3, "shell\r\n");
    live.write(b"\x1b[?1049h\x1b[Hone\r\ntwo\r\nend");
    let mut copying = Copying::new(&live).unwrap();
    assert_eq!(
        copying.grid.terminal().active_screen().unwrap(),
        Screen::Alternate
    );
    copying.selecting(Kind::Line).go_by(To::Up, 9);
    assert_eq!(copying.yanked(), "one\ntwo\nend");
}

#[test]
fn words_are_vi_s() {
    let mut copying = copying(40, 5, "ab.c  d\r\n\r\nee f");
    copying.moved(&[To::HistoryTop]);
    let mut on = |to: To| copying.moved(&[to]).place();
    let forward = [(0, 2), (0, 3), (0, 6), (1, 0), (2, 0), (2, 3)];
    for place in forward {
        assert_eq!(on(To::WordForward), place);
    }
    for place in forward[..5].iter().rev().chain(&[(0, 0)]) {
        assert_eq!(on(To::WordBackward), *place);
    }
    for place in [(0, 1), (0, 2), (0, 3), (0, 6), (2, 1), (2, 3)] {
        assert_eq!(on(To::WordEnd), place);
    }
    for place in [(2, 0), (1, 0), (0, 6), (0, 0)] {
        assert_eq!(on(To::BigWordBackward), place);
    }
    assert_eq!(on(To::BigWordEnd), (0, 3));
    assert_eq!(on(To::BigWordForward), (0, 6));
}

#[test]
fn up_and_down_keep_to_a_column() {
    let mut copying = copying(40, 5, "a long line\r\nab\r\nanother one");
    copying.moved(&[To::HistoryTop]).go_by(To::Right, 5);
    assert_eq!(copying.moved(&[To::Down]).place(), (1, 1));
    assert_eq!(copying.moved(&[To::Down]).place(), (2, 5));
    copying.moved(&[To::LineEnd, To::Up]);
    assert_eq!(copying.moved(&[To::Up]).place(), (0, 10));
}

#[test]
fn a_count_repeats_the_next_motion_only() {
    let mut copying = copying(80, 3, &"x".repeat(50));
    copying.moved(&[To::LineStart]);
    for digit in [1, 2] {
        copying.done(Operation::Count { digit });
    }
    assert_eq!(copying.count(), Some(12));
    let right = Operation::Move(Move {
        to: To::Right,
        count: None,
        select: false,
    });
    assert_eq!(copying.done(right).place(), (0, 12));
    assert_eq!(copying.done(right).place(), (0, 13));
}

#[test]
fn a_block_is_as_wide_past_short_lines() {
    let mut copying = copying(20, 5, "abcdef\r\nx\r\nghijkl");
    copying.moved(&[To::HistoryTop, To::Right]);
    copying.selecting(Kind::Block).go_by(To::Right, 2);
    copying.moved(&[To::Down]);
    assert_eq!(copying.place(), (1, 3));
    copying.moved(&[To::Down]);
    assert_eq!(copying.yanked(), "bcd\n\nhij");
}

#[test]
fn a_selection_changes_kind_and_ends() {
    let mut copying = copying(20, 3, "one two");
    copying.moved(&[To::LineStart]).selecting(Kind::Char);
    copying.selecting(Kind::Line);
    assert_eq!(copying.grid.selected().unwrap().unwrap(), "one two");
    copying.selecting(Kind::Line);
    assert_eq!(copying.grid.selected().unwrap(), None);
    assert_eq!(copying.perform(Operation::Yank).unwrap(), Done::Leaves);
}

#[test]
fn the_cursor_goes_to_the_selection_s_other_end() {
    let mut copying = copying(20, 3, "one two three");
    copying.moved(&[To::LineStart, To::WordForward]);
    copying.selecting(Kind::Char).moved(&[To::WordEnd]);
    copying.done(Operation::SwapEnds);
    assert_eq!(copying.place(), (0, 4));
    assert_eq!(copying.moved(&[To::LineStart]).yanked(), "one two");
}

/// From the left of one cell to the right of another, with Shift as the window holds it.
fn drag(copying: &mut Copying, from: (u16, u16), to: (u16, u16)) {
    let mut mouse = |motion, x: f64, y: u16| {
        let spot = Spot {
            at: (
                x * f64::from(CELL.0),
                (f64::from(y) + 0.5) * f64::from(CELL.1),
            ),
            mods: Mods::SHIFT,
        };
        copying.mouse(motion, spot, Duration::ZERO).unwrap();
    };
    mouse(Motion::Press(Button::Left), f64::from(from.0) + 0.1, from.1);
    let right = f64::from(to.0) + 0.9;
    mouse(Motion::Move, right, to.1);
    mouse(Motion::Release(Button::Left), right, to.1);
}

#[test]
fn what_the_mouse_selects_goes_on_by_keyboard() {
    let mut copying = copying(20, 3, "one two three");
    copying.moved(&[To::LineStart]).selecting(Kind::Line);
    drag(&mut copying, (4, 0), (6, 0));
    assert_eq!(copying.moved(&[To::WordEnd]).yanked(), "two three");
}

#[test]
fn a_motion_can_start_a_selection() {
    let mut copying = copying(20, 3, "one two");
    copying.moved(&[To::LineStart]);
    for _ in 0..2 {
        copying.done(Operation::Move(Move {
            to: To::Right,
            count: None,
            select: true,
        }));
    }
    assert_eq!(copying.yanked(), "one");
}

#[test]
fn a_wrapped_line_is_one() {
    let mut copying = copying(8, 5, "one two three four\r\nfive");
    copying.moved(&[To::HistoryTop, To::LineEnd]);
    assert_eq!(copying.place(), (2, 1));
    copying.moved(&[To::LineStart]);
    assert_eq!(copying.place(), (0, 0));
    copying.moved(&[To::Down]);
    let to_end = copying.perform(Operation::CopyToLineEnd).unwrap();
    assert_eq!(to_end, Done::Copies("three four".into()));

    let mut copying = self::copying(8, 5, "one two three four\r\nfive");
    copying.moved(&[To::HistoryTop, To::Down]);
    assert_eq!(copying.selecting(Kind::Line).yanked(), "one two three four");
}

#[test]
fn a_character_is_found_in_the_line() {
    let mut copying = copying(8, 5, "a.b.c.d.e.f\r\n.");
    copying.moved(&[To::HistoryTop]);
    let find = |direction, till| Operation::Find(Find { direction, till });
    copying.done(find(Direction::Forward, true));
    assert!(copying.awaits());
    copying.typed('.').unwrap();
    assert!(!copying.awaits());
    // Right before one already.
    assert_eq!(copying.place(), (0, 2));
    let again = |direction| Operation::FindAgain { direction };
    assert_eq!(copying.done(again(Again::Same)).place(), (0, 4));
    assert_eq!(copying.done(again(Again::Opposite)).place(), (0, 2));

    copying.done(Operation::Count { digit: 3 });
    copying.done(find(Direction::Forward, false));
    copying.typed('.').unwrap();
    assert_eq!(copying.place(), (0, 7));
    // Not in the next line.
    copying.done(Operation::Count { digit: 9 });
    assert_eq!(copying.done(again(Again::Same)).place(), (0, 7));
}

#[test]
fn a_search_goes_on_from_the_cursor_and_around() {
    let mut copying = copying(20, 3, "key\r\na Key\r\nb\r\nc key\r\nd");
    let direction = Direction::Backward;
    let asked = copying.perform(Operation::Search { direction }).unwrap();
    assert_eq!(asked, Done::Asks(direction));
    copying.search(direction, "KEY").unwrap();
    assert_eq!(copying.place(), (3, 2));
    assert_eq!(copying.missed().unwrap(), None);

    let again = |direction| Operation::SearchAgain { direction };
    let mut on = |way| copying.done(again(way)).place();
    assert_eq!([(); 3].map(|()| on(Again::Same)), [(1, 2), (0, 0), (3, 2)]);
    assert_eq!(on(Again::Opposite), (0, 0));

    // Blank for the last one.
    copying.search(Direction::Forward, "").unwrap();
    assert_eq!(copying.place(), (1, 2));
    copying.search(Direction::Forward, "none").unwrap();
    assert_eq!(copying.place(), (1, 2));
    assert_eq!(copying.missed().unwrap(), Some("none"));
}

#[test]
fn brackets_match_over_lines() {
    let mut copying = copying(20, 5, "f(a[0],\r\n  (b)) {\r\n}");
    copying.moved(&[To::HistoryTop, To::MatchingBracket]);
    assert_eq!(copying.place(), (1, 5));
    assert_eq!(copying.moved(&[To::MatchingBracket]).place(), (0, 1));
}

#[test]
fn paragraphs_end_at_blank_lines() {
    let mut copying = copying(20, 9, "a\r\nb\r\n\r\n\r\nc\r\n\r\nd");
    copying.moved(&[To::HistoryTop]);
    let mut on = |to: To| copying.moved(&[to]).place().0;
    assert_eq!([(); 2].map(|()| on(To::ParagraphForward)), [2, 5]);
    assert_eq!([(); 3].map(|()| on(To::ParagraphBackward)), [3, 0, 0]);
}

fn screenful(tc: &hegel::TestCase) -> Vec<&'static str> {
    tc.draw(vecs(sampled_from(LINES.to_vec())).min_size(1).max_size(20))
}

/// The cursor's line, and its character there: the same however lines wrap.
fn offset(copying: &Copying) -> (usize, usize) {
    let text = copying.text().unwrap();
    let at = copying.at().unwrap();
    let start = *text.line(at.y).unwrap().start();
    let lines = (0..start).filter(|&y| !text.row(y).unwrap().continues);
    (lines.count(), index(&text.characters(at.y).unwrap(), at))
}

#[hegel::test]
fn motions_go_over_text_however_it_wraps(tc: hegel::TestCase) {
    let output = screenful(&tc).join("\r\n");
    let columns = tc.draw(integers::<u16>().min_value(4).max_value(20));
    let (mut narrow, mut wide) = (copying(columns, 5, &output), copying(100, 5, &output));
    for copying in [&mut narrow, &mut wide] {
        copying.moved(&[To::HistoryTop]);
    }
    for to in tc.draw(vecs(sampled_from(IN_TEXT.to_vec())).max_size(12)) {
        narrow.moved(&[to]);
        wide.moved(&[to]);
        assert_eq!(offset(&narrow), offset(&wide), "{to:?}");
    }
}

/// The alternate screen is cut off, not wrapped.
#[test]
fn a_resize_that_cuts_into_a_wide_character_leaves_the_cursor_on_it() {
    let mut copying = copying(12, 1, "\x1b[?1049h\x1b[H好的 wide 字");
    copying.resize(size(2, 1)).unwrap();
    assert_eq!(copying.place(), (0, 0));
}

#[test]
fn a_resize_leaves_the_other_end_on_a_whole_character() {
    let mut copying = copying(3, 1, "好的 wide 字");
    copying.selecting(Kind::Block);
    copying.done(Operation::SwapEnds);
    copying.resize(size(2, 1)).unwrap();
    copying.done(Operation::SwapEnds);
    let at = copying.at().unwrap();
    let row = copying.text().unwrap().row(at.y).unwrap();
    assert_eq!(row.character(at.x).start, at.x);
}

/// The wide character has no room beside the space, so it wraps and leaves a cell empty there.
#[test]
fn a_resize_selects_no_wide_character_that_wraps() {
    let mut copying = copying(4, 5, "好的 wide 字");
    copying.moved(&[To::Left]);
    copying.selecting(Kind::Char);
    assert_eq!(copying.grid.selected().unwrap().as_deref(), Some(""));
    copying.resize(size(11, 5)).unwrap();
    assert_eq!(copying.grid.selected().unwrap().as_deref(), Some(""));
}

#[hegel::test]
fn the_cursor_stays_on_a_character_in_view(tc: hegel::TestCase) {
    let screen = tc.draw(sampled_from(vec!["", "\x1b[?1049h\x1b[H"]));
    let output = screen.to_string() + &screenful(&tc).join("\r\n");
    let side = || integers::<u16>().min_value(1).max_value(12);
    let mut copying = copying(tc.draw(side()), tc.draw(side()), &output);
    if tc.draw(hegel::generators::booleans()) {
        let kinds = vec![Kind::Char, Kind::Line, Kind::Block];
        copying.selecting(tc.draw(sampled_from(kinds)));
    }

    for _ in 0..tc.draw(integers::<u8>().max_value(12)) {
        match tc.draw(integers::<u8>().max_value(5)) {
            0 => copying
                .resize(size(tc.draw(side()), tc.draw(side())))
                .unwrap(),
            1 => copying
                .wheel(tc.draw(integers::<i32>().min_value(-9).max_value(9)).into())
                .unwrap(),
            2 => {
                copying.done(Operation::SwapEnds);
            }
            _ => {
                let to = tc.draw(sampled_from(MOVES.to_vec()));
                copying.go_by(to, tc.draw(integers::<u32>().max_value(30)));
            }
        }

        let (at, view) = (copying.at().unwrap(), copying.view().unwrap());
        assert!(view.contains(&at.y), "{at:?} isn't in {view:?}");
        let (row, columns) = copying.drawn();
        assert_eq!((u32::from(row), columns.start), (at.y - view.start, at.x));
        let cell = copying.grid.terminal().grid_ref(at.into()).unwrap();
        assert_ne!(cell.cell().unwrap().wide().unwrap(), CellWide::SpacerTail);
    }
}

/// From the cursor's first place to its last, whichever comes first.
#[hegel::test]
fn what_lies_between_is_selected(tc: hegel::TestCase) {
    let lines = screenful(&tc);
    let columns = tc.draw(integers::<u16>().min_value(4).max_value(40));
    let mut copying = copying(columns, 4, &lines.join("\r\n"));
    let to_place = |copying: &mut Copying| {
        copying.go_by(tc.draw(sampled_from(MOVES.to_vec())), 2);
        offset(copying)
    };
    let from = to_place(&mut copying);
    copying.selecting(Kind::Char);
    let to = to_place(&mut copying);

    let (start, end) = (from.min(to), from.max(to));
    let line = |y: usize| lines.get(y).copied().unwrap_or_default().chars();
    let want: Vec<String> = (start.0..=end.0)
        .map(|y| {
            let first = if y == start.0 { start.1 } else { 0 };
            let last = if y == end.0 { end.1 } else { usize::MAX - 1 };
            let text: String = line(y).take(last + 1).skip(first).collect();
            text.trim_end().into()
        })
        .collect();
    let got = copying.grid.selected().unwrap().unwrap_or_default();
    assert_eq!(got.trim_end(), want.join("\n").trim_end());
}

#[hegel::test]
fn a_resize_keeps_what_is_selected(tc: hegel::TestCase) {
    let output = screenful(&tc).join("\r\n");
    let side = || integers::<u16>().min_value(4).max_value(30);
    let mut copying = copying(tc.draw(side()), 5, &output);
    copying.moved(&[tc.draw(sampled_from(IN_TEXT.to_vec()))]);
    copying.selecting(Kind::Char);
    copying.moved(&tc.draw(vecs(sampled_from(IN_TEXT.to_vec())).max_size(4)));
    let selected = |copying: &Copying| copying.grid.selected().unwrap().unwrap_or_default();
    let before = selected(&copying);
    copying.resize(size(tc.draw(side()), 5)).unwrap();
    assert_eq!(selected(&copying), before);
}
