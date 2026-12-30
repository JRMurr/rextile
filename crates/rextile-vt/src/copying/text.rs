//! A terminal's text, scrollback included, as copy mode moves over it.

use std::cell::Cell;
use std::collections::BTreeSet;

use anyhow::Result;
use ghostty_vt::{
    Terminal,
    screen::CellWide,
    terminal::{Point, PointCoordinate},
};

const BRACKETS: [(char, char); 3] = [('(', ')'), ('[', ']'), ('{', '}')];

/// A cell, counted from the top of the scrollback.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct At {
    pub y: u32,
    pub x: u16,
}

impl From<At> for Point {
    fn from(at: At) -> Self {
        Self::Screen(PointCoordinate { x: at.x, y: at.y })
    }
}

impl From<PointCoordinate> for At {
    fn from(point: PointCoordinate) -> Self {
        Self {
            y: point.y,
            x: point.x,
        }
    }
}

/// What ends a word: a blank, or for small ones also a sign.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Size {
    Small,
    Big,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Class {
    Blank,
    Word,
    Sign,
    /// All there is of an empty line, which counts as a word.
    Empty,
}

fn class(char: Option<char>, size: Size) -> Class {
    match char {
        None => Class::Empty,
        Some(char) if char.is_whitespace() => Class::Blank,
        Some(char) if size == Size::Big || char.is_alphanumeric() || char == '_' => Class::Word,
        Some(_) => Class::Sign,
    }
}

/// One character, or an empty line.
#[derive(Clone, Copy, Debug)]
pub(super) struct Unit {
    pub at: At,
    /// `None` for an empty line.
    pub char: Option<char>,
    /// Whether it is its line's first, however the line wraps.
    first: bool,
}

pub(super) struct Row {
    /// `None` for the cells that only make room for a wide character.
    cells: Vec<Option<char>>,
    /// Those with the first half of a wide character.
    wide: BTreeSet<u16>,
    /// Up to its last character, or all of it if its line goes on.
    len: u16,
    wraps: bool,
    pub continues: bool,
}

impl Row {
    pub fn is_blank(&self) -> bool {
        self.cells.iter().flatten().all(|char| char.is_whitespace())
    }

    /// The last column with text.
    pub fn last(&self) -> u16 {
        self.len.saturating_sub(1)
    }

    /// The columns of the character at or before `x`.
    pub fn character(&self, x: u16) -> std::ops::Range<u16> {
        let is_text = |x: &u16| self.cells[usize::from(*x)].is_some();
        let last = self.cells.len() as u16 - 1;
        let start = (0..=x.min(last)).rev().find(is_text).unwrap_or(0);
        start..start + if self.wide.contains(&start) { 2 } else { 1 }
    }
}

pub(super) struct Text<'t> {
    terminal: &'t Terminal,
    columns: u16,
    rows: u32,
    /// Once known.
    end: Cell<Option<u32>>,
}

impl<'t> Text<'t> {
    pub fn new(terminal: &'t Terminal) -> Result<Self> {
        Ok(Self {
            terminal,
            columns: terminal.cols()?,
            rows: terminal.total_rows()? as u32,
            end: Cell::new(None),
        })
    }

    pub fn bottom(&self) -> u32 {
        self.rows.saturating_sub(1)
    }

    pub fn row(&self, y: u32) -> Result<Row> {
        let mut cells = Vec::with_capacity(self.columns.into());
        let mut wide = BTreeSet::new();
        for x in 0..self.columns {
            let cell = self.terminal.grid_ref(At { y, x }.into())?.cell()?;
            let width = cell.wide()?;
            if width == CellWide::Wide {
                wide.insert(x);
            }
            let spacer = matches!(width, CellWide::SpacerTail | CellWide::SpacerHead);
            let char = char::from_u32(cell.codepoint()?).filter(|&char| char != '\0');
            cells.push((!spacer).then(|| char.unwrap_or(' ')));
        }

        let row = self.terminal.grid_ref(At { y, x: 0 }.into())?.row()?;
        let wraps = row.is_wrapped()? && y < self.bottom();
        let text = |cell: &Option<char>| cell.is_none_or(|char| !char.is_whitespace());
        let len = match cells.iter().rposition(text) {
            _ if wraps => self.columns,
            Some(last) => last as u16 + 1,
            None => 0,
        };
        Ok(Row {
            cells,
            wide,
            len,
            wraps,
            continues: row.is_wrap_continuation()? && y > 0,
        })
    }

    fn units(&self, y: u32) -> Result<Vec<Unit>> {
        let row = self.row(y)?;
        let text = row.cells[..row.len.into()].iter().enumerate();
        let mut units: Vec<Unit> = text
            .filter_map(|(x, char)| {
                Some(Unit {
                    at: At { y, x: x as u16 },
                    char: Some((*char)?),
                    first: false,
                })
            })
            .collect();
        if units.is_empty() && !row.continues {
            units.push(Unit {
                at: At { y, x: 0 },
                char: None,
                first: false,
            });
        }
        if let Some(first) = units.first_mut() {
            first.first = !row.continues;
        }
        Ok(units)
    }

    /// The rows of the line that `y` is in.
    pub fn line(&self, y: u32) -> Result<std::ops::RangeInclusive<u32>> {
        let (mut start, mut end) = (y, y);
        while start > 0 && self.row(start)?.continues {
            start -= 1;
        }
        while self.row(end)?.wraps {
            end += 1;
        }
        Ok(start..=end)
    }

    /// The characters of the line that `y` is in.
    pub fn characters(&self, y: u32) -> Result<Vec<Unit>> {
        let mut line = Vec::new();
        for y in self.line(y)? {
            line.extend(self.units(y)?);
        }
        Ok(line)
    }

    /// The next row up or down from `y` without text, past those next to it; else the first or
    /// last one with text.
    pub fn blank(&self, y: u32, way: Way) -> Result<u32> {
        let mut at = y;
        let mut left = false;
        while let Some(next) = self.beside(at, way)? {
            at = next;
            let blank = self.row(at)?.is_blank();
            if blank && left {
                break;
            }
            left |= !blank;
        }
        Ok(at)
    }

    /// Not below all text.
    fn beside(&self, y: u32, way: Way) -> Result<Option<u32>> {
        Ok(match way {
            Way::On => (y < self.end()?).then(|| y + 1),
            Way::Back => y.checked_sub(1),
        })
    }

    /// The last row with text.
    pub fn end(&self) -> Result<u32> {
        if let Some(end) = self.end.get() {
            return Ok(end);
        }
        let mut y = self.bottom();
        while y > 0 && self.row(y)?.is_blank() {
            y -= 1;
        }
        self.end.set(Some(y));
        Ok(y)
    }

    pub fn word(&self, from: At, size: Size) -> Result<At> {
        let mut walk = Walk::new(self, from)?;
        let mut last = class(walk.unit().char, size);
        while walk.step(Way::On)? {
            let unit = walk.unit();
            let class = class(unit.char, size);
            if class != Class::Blank && (unit.first || class != last) {
                break;
            }
            last = class;
        }
        Ok(walk.unit().at)
    }

    pub fn word_end(&self, from: At, size: Size) -> Result<At> {
        let mut walk = Walk::new(self, from)?;
        while walk.step(Way::On)? {
            let class = class(walk.unit().char, size);
            if !matches!(class, Class::Blank | Class::Empty) {
                return walk.edge(Way::On, size);
            }
        }
        Ok(walk.unit().at)
    }

    pub fn word_back(&self, from: At, size: Size) -> Result<At> {
        let mut walk = Walk::new(self, from)?;
        while walk.step(Way::Back)? {
            if class(walk.unit().char, size) != Class::Blank {
                return walk.edge(Way::Back, size);
            }
        }
        Ok(walk.unit().at)
    }

    /// The partner of the first bracket from `from` on in its line.
    pub fn bracket(&self, from: At) -> Result<Option<At>> {
        let line = self.characters(from.y)?;
        let pair = |unit: &Unit| {
            let char = unit.char?;
            let pair = BRACKETS.into_iter();
            let mut pair = pair.filter(|&(open, close)| char == open || char == close);
            pair.next().map(|pair| (unit.at, char, pair))
        };
        let after = line.iter().filter(|unit| unit.at >= from);
        let Some((start, char, (open, close))) = after.filter_map(pair).next() else {
            return Ok(None);
        };

        let (way, other) = if char == open {
            (Way::On, close)
        } else {
            (Way::Back, open)
        };
        let mut walk = Walk::new(self, start)?;
        let mut depth = 1;
        while walk.step(way)? {
            let unit = walk.unit();
            if unit.char == Some(char) {
                depth += 1;
            } else if unit.char == Some(other) {
                depth -= 1;
            }
            if depth == 0 {
                return Ok(Some(unit.at));
            }
        }
        Ok(None)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Way {
    On,
    Back,
}

/// Goes over characters in reading order.
struct Walk<'a> {
    text: &'a Text<'a>,
    y: u32,
    units: Vec<Unit>,
    index: usize,
}

impl<'a> Walk<'a> {
    fn new(text: &'a Text<'a>, from: At) -> Result<Self> {
        let mut y = from.y;
        let mut units = text.units(y)?;
        // A line can go on with an empty row.
        while units.is_empty() {
            y -= 1;
            units = text.units(y)?;
        }
        let after = units.partition_point(|unit| unit.at <= from);
        Ok(Self {
            text,
            y,
            units,
            index: after.saturating_sub(1),
        })
    }

    fn unit(&self) -> Unit {
        self.units[self.index]
    }

    /// Whether there was one more.
    fn step(&mut self, way: Way) -> Result<bool> {
        let next = match way {
            Way::On => Some(self.index + 1).filter(|&next| next < self.units.len()),
            Way::Back => self.index.checked_sub(1),
        };
        if let Some(next) = next {
            self.index = next;
            return Ok(true);
        }

        let mut y = self.y;
        while let Some(next) = self.text.beside(y, way)? {
            y = next;
            let units = self.text.units(y)?;
            if units.is_empty() {
                continue;
            }
            self.index = match way {
                Way::On => 0,
                Way::Back => units.len() - 1,
            };
            (self.y, self.units) = (y, units);
            return Ok(true);
        }
        Ok(false)
    }

    /// The last character this way of the word it is on.
    fn edge(&mut self, way: Way, size: Size) -> Result<At> {
        let mut last = self.unit();
        let word = class(last.char, size);
        loop {
            if way == Way::Back && last.first || !self.step(way)? {
                return Ok(last.at);
            }
            let unit = self.unit();
            if way == Way::On && unit.first || class(unit.char, size) != word {
                return Ok(last.at);
            }
            last = unit;
        }
    }
}
