//! Copy mode: moving over a terminal and its scrollback, and selecting text there, by keyboard.
//! It works on a copy of the terminal, as it was: output that comes meanwhile moves nothing.

mod operation;
mod text;

use std::time::Duration;

use anyhow::{Context, Result};
use ghostty_vt::{
    screen::{CellWide, TrackedGridRef},
    selection::Selection,
    snapshot,
    terminal::{Point, PointSpace},
};

pub use operation::{Again, Direction, Find, Kind, Move, Operation, To};
pub(crate) use text::At;
use text::{Size as Word, Text, Unit, Way};

use crate::{
    grid::{Caret, Grid, ScrollViewport, Size},
    mouse::{Button, Motion, Spot, Told},
};

/// How many lines of the last page stay in view, as in vi.
const OVERLAP: u32 = 2;
/// The column to keep to after going to a line's end.
const END: u16 = u16::MAX;

/// What is left for the window to do.
#[derive(Clone, Debug, PartialEq)]
pub enum Done {
    Stays,
    Leaves,
    /// Copy this and leave.
    Copies(String),
    /// Ask what to search, then [`Copying::search`].
    Asks(Direction),
}

pub struct Copying {
    grid: Grid,
    cursor: TrackedGridRef,
    /// The selection's other end.
    anchor: Option<(Kind, TrackedGridRef)>,
    /// The column that going up and down keeps to.
    column: u16,
    count: Option<u32>,
    /// Awaits the character to find.
    awaited: Option<(Find, u32)>,
    found: Option<(Find, char)>,
    searched: Option<(Direction, String)>,
    /// What the wheel turned beyond whole lines.
    turned: f64,
}

impl Copying {
    /// Start where the program's cursor is, or at the bottom if that is out of view.
    pub fn new(live: &Grid) -> Result<Self> {
        let terminal = live.terminal();
        let stream = snapshot::encode(terminal).context("copying the terminal")?;
        let (mut grid, _) = Grid::open(&stream, live.theme())?.context("half a copy")?;
        grid.resize(live.size())?;
        let top = terminal.scrollbar()?.offset;
        grid.scroll(ScrollViewport::Row(top as usize));

        let at = At {
            y: (terminal.total_rows()? as u32).saturating_sub(terminal.rows()?.into())
                + u32::from(terminal.cursor_y()?),
            x: terminal.cursor_x()?,
        };
        let cursor = grid.terminal().track_grid_ref(at.into())?;
        let mut copying = Self {
            grid,
            cursor,
            anchor: None,
            column: at.x,
            count: None,
            awaited: None,
            found: None,
            searched: None,
            turned: 0.,
        };
        let view = copying.view()?;
        let y = if view.contains(&at.y) {
            at.y
        } else {
            view.end - 1
        };
        copying.put(copying.on_row(y)?)?;
        copying.mark()?;
        Ok(copying)
    }

    /// The copy, to draw and to use the mouse on.
    pub fn grid(&self) -> &Grid {
        &self.grid
    }

    pub fn grid_mut(&mut self) -> &mut Grid {
        &mut self.grid
    }

    /// The count typed so far.
    pub fn count(&self) -> Option<u32> {
        self.count
    }

    /// Whether the next character typed is for [`Copying::typed`].
    pub fn awaits(&self) -> bool {
        self.awaited.is_some()
    }

    /// Await no character anymore.
    pub fn cancel(&mut self) {
        self.awaited = None;
    }

    pub fn perform(&mut self, operation: Operation) -> Result<Done> {
        self.awaited = None;
        if let Operation::Count { digit } = operation {
            let count = self.count.unwrap_or(0).saturating_mul(10);
            self.count = Some(count.saturating_add(digit.min(9).into()));
            return Ok(Done::Stays);
        }

        let count = self.count.take();
        let times = count.unwrap_or(1).max(1);
        match operation {
            Operation::Enter | Operation::Count { .. } => {}
            Operation::Exit => return Ok(Done::Leaves),
            Operation::Copy | Operation::Yank => {
                let text = self.grid.selected()?.filter(|text| !text.is_empty());
                return Ok(text.map_or(Done::Leaves, Done::Copies));
            }
            Operation::CopyToLineEnd => {
                self.anchor = Some((Kind::Char, self.pin(self.at()?)?));
                self.put(self.line_end()?)?;
                self.mark()?;
                return self.perform(Operation::Yank);
            }
            Operation::Move(Move { to, count, select }) => {
                if select && self.anchor.is_none() {
                    self.anchor = Some((Kind::Char, self.pin(self.at()?)?));
                }
                self.go(to, count.map_or(times, |count| count.max(1)))?;
            }
            Operation::Select { mode } => self.select(mode)?,
            Operation::SwapEnds => self.swap()?,
            Operation::Search { direction } => return Ok(Done::Asks(direction)),
            Operation::SearchAgain { direction } => {
                if let Some((last, _)) = &self.searched {
                    self.seek(direction.of(*last), times)?;
                }
            }
            Operation::Find(find) => self.awaited = Some((find, times)),
            Operation::FindAgain { direction } => {
                if let Some((last, char)) = self.found {
                    let direction = direction.of(last.direction);
                    self.find(Find { direction, ..last }, char, times)?;
                }
            }
        }
        self.mark()?;
        Ok(Done::Stays)
    }

    /// Go to the awaited character.
    pub fn typed(&mut self, char: char) -> Result<()> {
        let Some((find, times)) = self.awaited.take() else {
            return Ok(());
        };
        self.found = Some((find, char));
        self.find(find, char, times)?;
        self.mark()
    }

    /// Go to the next place with `needle`, by default the last one searched, around the ends too.
    /// Case doesn't matter.
    pub fn search(&mut self, direction: Direction, needle: &str) -> Result<()> {
        let last = self.searched.take().map(|(_, needle)| needle);
        let needle = Some(needle).filter(|needle| !needle.is_empty());
        let Some(needle) = needle.map(Into::into).or(last) else {
            return Ok(());
        };
        self.grid.seek(&needle)?;
        self.searched = Some((direction, needle));
        self.seek(direction, 1)?;
        self.mark()
    }

    /// What was searched and isn't there.
    pub fn missed(&self) -> Result<Option<&str>> {
        let Some((_, needle)) = &self.searched else {
            return Ok(None);
        };
        Ok((self.grid.found()?.of == 0).then_some(needle))
    }

    pub fn resize(&mut self, size: Size) -> Result<()> {
        self.grid.resize(size)?;
        self.jump(self.at()?)?;
        self.mark()
    }

    /// Turn the wheel by `lines`, up if positive.
    pub fn wheel(&mut self, lines: f64) -> Result<()> {
        self.turned += lines;
        let whole = self.turned.trunc();
        self.turned -= whole;
        self.scroll(-whole as i64)?;
        self.mark()
    }

    /// See [`Grid::mouse`]. What it selects goes on by keyboard.
    pub fn mouse(&mut self, motion: Motion, spot: Spot, time: Duration) -> Result<Told> {
        if motion == Motion::Press(Button::Left) {
            self.anchor = None;
        }
        let told = self.grid.mouse(motion, spot, time)?;
        if told == Told::Selected {
            self.adopt()?;
        }
        Ok(told)
    }

    /// See [`Grid::tick`].
    pub fn tick(&mut self, spot: Spot) -> Result<()> {
        self.grid.tick(spot)?;
        self.scroll(0)?;
        self.mark()
    }

    /// Take on what the mouse selected.
    fn adopt(&mut self) -> Result<()> {
        let terminal = self.grid.terminal();
        let Some(selection) = terminal.selection()? else {
            return Ok(());
        };
        let at = |cell| terminal.point_from_grid_ref(&cell, PointSpace::Screen);
        let (Some(start), Some(end)) = (at(selection.start())?, at(selection.end())?) else {
            return Ok(());
        };
        let kind = if selection.is_rectangle() {
            Kind::Block
        } else {
            Kind::Char
        };

        self.anchor = Some((kind, self.pin(start.into())?));
        let x = self.text()?.row(end.y)?.character(end.x).start;
        self.jump(At { y: end.y, x })?;
        self.mark()
    }

    fn text(&self) -> Result<Text<'_>> {
        Text::new(self.grid.terminal())
    }

    fn pin(&self, at: At) -> Result<TrackedGridRef> {
        Ok(self.grid.terminal().track_grid_ref(at.into())?)
    }

    /// The rows in view.
    fn view(&self) -> Result<std::ops::Range<u32>> {
        let terminal = self.grid.terminal();
        let top = terminal.scrollbar()?.offset as u32;
        Ok(top..top + u32::from(terminal.rows()?))
    }

    /// Where the cursor is. What it was on may be gone, as when the window shrinks.
    fn at(&self) -> Result<At> {
        let gone = At {
            y: self.view()?.end - 1,
            x: 0,
        };
        Ok(self.now(&self.cursor)?.unwrap_or(gone))
    }

    fn now(&self, pin: &TrackedGridRef) -> Result<Option<At>> {
        let Some(at) = pin.point(PointSpace::Screen)?.map(At::from) else {
            return Ok(None);
        };
        let cell = self.grid.terminal().grid_ref(at.into())?.cell()?;
        Ok(Some(match cell.wide()? {
            // A resize that wraps a wide character leaves the pin where it had no room.
            CellWide::SpacerHead => At { y: at.y + 1, x: 0 },
            // One that cuts text off can leave it on a wide character's second half.
            CellWide::SpacerTail => At { x: at.x - 1, ..at },
            _ => at,
        }))
    }

    fn selects(&self, kind: Kind) -> bool {
        self.anchor.as_ref().is_some_and(|(own, _)| *own == kind)
    }

    /// The kept column on a row, or the nearest one with text.
    fn on_row(&self, y: u32) -> Result<At> {
        let row = self.text()?.row(y)?;
        // A block's corner can be past the text.
        let last = if self.selects(Kind::Block) {
            self.grid.size().columns.saturating_sub(1)
        } else {
            row.last()
        };
        let x = row.character(self.column.min(last)).start;
        Ok(At { y, x })
    }

    fn put(&mut self, at: At) -> Result<()> {
        self.cursor = self.pin(at)?;
        let view = self.view()?;
        let top = if at.y < view.start {
            at.y
        } else if at.y >= view.end {
            at.y + 1 - (view.end - view.start)
        } else {
            return Ok(());
        };
        self.grid.scroll(ScrollViewport::Row(top as usize));
        Ok(())
    }

    /// Go to a place, and keep to its column from there.
    fn jump(&mut self, at: At) -> Result<()> {
        self.column = at.x;
        self.put(at)
    }

    fn go(&mut self, to: To, times: u32) -> Result<()> {
        let at = self.at()?;
        let view = self.view()?;
        let height = view.end - view.start;
        let page = height.saturating_sub(OVERLAP).max(1);
        let far = |lines: u32| i64::from(lines) * i64::from(times);

        match to {
            To::Left => self.sideways(-far(1)),
            To::Right => self.sideways(far(1)),
            To::Up => self.vertically(-far(1)),
            To::Down => self.vertically(far(1)),
            To::PageUp => self.page(-far(page)),
            To::PageDown => self.page(far(page)),
            To::HalfPageUp => self.page(-far((height / 2).max(1))),
            To::HalfPageDown => self.page(far((height / 2).max(1))),
            To::ScrollUp => self.scroll(-far(1)),
            To::ScrollDown => self.scroll(far(1)),

            To::LineStart => {
                let y = *self.text()?.line(at.y)?.start();
                self.jump(At { y, x: 0 })
            }
            To::LineFirstNonBlank => self.jump(self.first(at.y)?),
            To::LineEnd => {
                self.jump(self.line_end()?)?;
                if !self.selects(Kind::Block) {
                    self.column = END;
                }
                Ok(())
            }
            To::ScreenTop => self.jump(self.indent(view.start)?),
            To::ScreenMiddle => self.jump(self.indent(view.start + (height - 1) / 2)?),
            To::ScreenBottom => self.jump(self.indent(view.end - 1)?),
            To::HistoryTop => self.jump(self.indent(0)?),
            To::HistoryBottom => {
                let y = self.text()?.end()?;
                self.jump(self.indent(y)?)
            }

            To::WordForward => self.repeat(times, |text, at| text.word(at, Word::Small)),
            To::WordBackward => self.repeat(times, |text, at| text.word_back(at, Word::Small)),
            To::WordEnd => self.repeat(times, |text, at| text.word_end(at, Word::Small)),
            To::BigWordForward => self.repeat(times, |text, at| text.word(at, Word::Big)),
            To::BigWordBackward => self.repeat(times, |text, at| text.word_back(at, Word::Big)),
            To::BigWordEnd => self.repeat(times, |text, at| text.word_end(at, Word::Big)),
            To::ParagraphBackward => self.repeat(times, |text, at| {
                let y = text.blank(at.y, Way::Back)?;
                Ok(At { y, x: 0 })
            }),
            To::ParagraphForward => self.repeat(times, |text, at| {
                let y = text.blank(at.y, Way::On)?;
                Ok(At { y, x: 0 })
            }),
            To::MatchingBracket => match self.text()?.bracket(at)? {
                Some(at) => self.jump(at),
                None => Ok(()),
            },
        }
    }

    /// Until it leads nowhere.
    fn repeat(&mut self, times: u32, step: impl Fn(&Text, At) -> Result<At>) -> Result<()> {
        let mut at = self.at()?;
        let text = self.text()?;
        for _ in 0..times {
            let next = step(&text, at)?;
            if next == at {
                break;
            }
            at = next;
        }
        self.jump(at)
    }

    /// In the cursor's line, however it wraps; a block's corner in its row.
    fn sideways(&mut self, by: i64) -> Result<()> {
        let at = self.at()?;
        if self.selects(Kind::Block) {
            let row = self.text()?.row(at.y)?;
            let last = i64::from(self.grid.size().columns) - 1;
            // Over the whole of a wide character.
            let from = if by > 0 {
                row.character(at.x).end - 1
            } else {
                at.x
            };
            let x = (i64::from(from) + by).clamp(0, last) as u16;
            let x = row.character(x).start;
            return self.jump(At { y: at.y, x });
        }

        let line = self.text()?.characters(at.y)?;
        let to = index(&line, at) as i64 + by;
        self.jump(line[to.clamp(0, line.len() as i64 - 1) as usize].at)
    }

    fn vertically(&mut self, by: i64) -> Result<()> {
        let y = self.beside(self.at()?.y, by)?;
        self.put(self.on_row(y)?)
    }

    fn beside(&self, y: u32, by: i64) -> Result<u32> {
        let bottom = self.text()?.bottom();
        Ok((i64::from(y) + by).clamp(0, bottom.into()) as u32)
    }

    /// Move the view, and the cursor with it.
    fn page(&mut self, by: i64) -> Result<()> {
        self.grid.scroll(ScrollViewport::Delta(by as isize));
        self.vertically(by)
    }

    /// Move the view, and the cursor only to stay in it.
    fn scroll(&mut self, by: i64) -> Result<()> {
        self.grid.scroll(ScrollViewport::Delta(by as isize));
        let view = self.view()?;
        let y = self.at()?.y;
        if view.contains(&y) {
            return Ok(());
        }
        self.put(self.on_row(y.clamp(view.start, view.end - 1))?)
    }

    fn line_end(&self) -> Result<At> {
        let at = self.at()?;
        let line = self.text()?.characters(at.y)?;
        Ok(line.last().map_or(at, |unit| unit.at))
    }

    /// The first character of the line that `y` is in.
    fn first(&self, y: u32) -> Result<At> {
        let line = self.text()?.characters(y)?;
        let is_text = |unit: &&Unit| unit.char.is_some_and(|char| !char.is_whitespace());
        let first = line.iter().find(is_text).or(line.first());
        Ok(first.map_or(At { y, x: 0 }, |unit| unit.at))
    }

    /// The first character of a row, or its start.
    fn indent(&self, y: u32) -> Result<At> {
        let line = self.text()?.characters(y)?;
        let is_text = |unit: &&Unit| unit.char.is_some_and(|char| !char.is_whitespace());
        let mut row = line.iter().filter(|unit| unit.at.y == y);
        Ok(row.find(is_text).map_or(At { y, x: 0 }, |unit| unit.at))
    }

    fn find(&mut self, find: Find, char: char, times: u32) -> Result<()> {
        let at = self.at()?;
        let line = self.text()?.characters(at.y)?;
        let from = index(&line, at);
        // One it already stopped short of doesn't count.
        let skipped = 1 + usize::from(find.till);
        let is_it = |index: &usize| line[*index].char == Some(char);
        let nth = times as usize - 1;
        let found = match find.direction {
            Direction::Forward => (from + skipped..line.len()).filter(is_it).nth(nth),
            Direction::Backward => {
                let before = (from + 1).saturating_sub(skipped);
                (0..before).rev().filter(is_it).nth(nth)
            }
        };
        let Some(found) = found else {
            return Ok(());
        };

        let to = match find.direction {
            _ if !find.till => found,
            Direction::Forward => found - 1,
            Direction::Backward => found + 1,
        };
        self.jump(line[to].at)
    }

    fn seek(&mut self, direction: Direction, times: u32) -> Result<()> {
        let at = self.at()?;
        let places = self.grid.places()?;
        if places.is_empty() {
            return Ok(());
        }

        let (count, times) = (places.len() as i64, i64::from(times));
        let to = match direction {
            Direction::Forward => places.partition_point(|&place| place <= at) as i64 + times - 1,
            Direction::Backward => places.partition_point(|&place| place < at) as i64 - times,
        };
        self.jump(places[to.rem_euclid(count) as usize])
    }

    fn select(&mut self, kind: Kind) -> Result<()> {
        self.anchor = match self.anchor.take() {
            Some((own, _)) if own == kind => None,
            Some((_, anchor)) => Some((kind, anchor)),
            None => Some((kind, self.pin(self.at()?)?)),
        };
        if self.anchor.is_none() {
            self.grid.deselect()?;
        }
        // It may have been past the text, in a block.
        self.put(self.on_row(self.at()?.y)?)
    }

    fn swap(&mut self) -> Result<()> {
        let at = self.at()?;
        let Some((kind, anchor)) = &self.anchor else {
            return Ok(());
        };
        let Some(other) = self.now(anchor)? else {
            return Ok(());
        };
        self.anchor = Some((*kind, self.pin(at)?));
        self.jump(other)
    }

    /// Show the cursor, and what is selected up to it.
    fn mark(&mut self) -> Result<()> {
        let at = self.at()?;
        let columns = self.text()?.row(at.y)?.character(at.x);
        let top = self.view()?.start;
        self.grid.caret(Caret {
            row: at.y.saturating_sub(top) as u16,
            columns,
        });

        let Some((kind, anchor)) = &self.anchor else {
            return Ok(());
        };
        let Some(anchor) = self.now(anchor)? else {
            self.anchor = None;
            return self.grid.deselect();
        };
        let (start, end) = self.selected(*kind, anchor, at)?;
        let terminal = self.grid.terminal();
        let cell = |at: At| terminal.grid_ref(Point::from(at));
        let selection = Selection::new(cell(start)?, cell(end)?, *kind == Kind::Block);
        terminal.set_selection(Some(&selection))?;
        Ok(())
    }

    /// The first and last cell from one place to another, whole characters or lines.
    fn selected(&self, kind: Kind, one: At, other: At) -> Result<(At, At)> {
        let text = self.text()?;
        let (start, end) = (one.min(other), one.max(other));
        let last = |at: At| Ok::<_, anyhow::Error>(text.row(at.y)?.character(at.x).end - 1);
        Ok(match kind {
            Kind::Char => {
                let x = last(end)?;
                (start, At { x, ..end })
            }
            Kind::Line => {
                let (first, y) = (*text.line(start.y)?.start(), *text.line(end.y)?.end());
                let x = self.grid.size().columns.saturating_sub(1);
                (At { y: first, x: 0 }, At { y, x })
            }
            Kind::Block => {
                let (left, right) = (start.x.min(end.x), last(start)?.max(last(end)?));
                (At { x: left, ..start }, At { x: right, ..end })
            }
        })
    }
}

/// Of the character at a place in its line, or the one before.
fn index(line: &[Unit], at: At) -> usize {
    let after = line.partition_point(|unit| unit.at <= at);
    after.saturating_sub(1)
}

#[cfg(test)]
mod tests;
