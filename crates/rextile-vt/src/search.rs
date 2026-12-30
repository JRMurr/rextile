//! Finding text in a terminal and its scrollback.

use std::ops::Range;

use anyhow::Result;
use ghostty_vt::{
    Terminal,
    screen::GridRef,
    search::Search,
    selection::Selection,
    terminal::{PointCoordinate, PointSpace},
};

use crate::{copying::At, grid::Size};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    Older,
    Newer,
}

/// How a search goes: which place it is at, 1 being the newest, and of how many.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Found {
    pub at: usize,
    pub of: usize,
}

/// Whether the search is at a place it found.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Place {
    Other,
    Current,
}

/// What was found on a visible row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Mark {
    pub row: u16,
    pub columns: Range<u16>,
    pub place: Place,
}

pub(crate) struct Finder(Search);

impl Finder {
    pub fn new(terminal: &Terminal) -> Result<Self> {
        Ok(Self(Search::new(terminal)?))
    }

    pub fn seek(&mut self, terminal: &Terminal, needle: &str) -> Result<()> {
        self.0.set_needle(terminal, Some(needle))?;
        self.0.run(terminal)?;
        Ok(())
    }

    /// Where each match starts, from the top.
    pub fn places(&mut self, terminal: &Terminal) -> Result<Vec<At>> {
        self.0.run(terminal)?;
        let mut places = Vec::new();
        for found in self.0.matches(terminal)? {
            let start = terminal.point_from_grid_ref(&found.start(), PointSpace::Screen)?;
            places.extend(start.map(At::from));
        }
        places.sort();
        Ok(places)
    }

    pub fn step(&mut self, terminal: &Terminal, step: Step) -> Result<()> {
        self.0.run(terminal)?;
        match step {
            Step::Older => self.0.select_next(terminal)?,
            Step::Newer => self.0.select_prev(terminal)?,
        };
        Ok(())
    }

    pub fn found(&self) -> Result<Found> {
        Ok(Found {
            at: self.0.selected_index()?.map_or(0, |index| index + 1),
            of: self.0.total_matches()?,
        })
    }

    /// What to mark on screen, as the terminal is now.
    pub fn marks(&mut self, terminal: &Terminal, size: Size) -> Result<Vec<Mark>> {
        self.0.run(terminal)?;
        let current = self.0.selected_match(terminal)?;
        let mut marks = Vec::new();
        for found in self.0.viewport_matches(terminal)? {
            let place = match &current {
                Some(current) if current.equals(terminal, &found)? => Place::Current,
                _ => Place::Other,
            };
            pieces(terminal, size, &found, place, &mut marks)?;
        }
        Ok(marks)
    }
}

/// A match goes on over rows where it wraps, and can be partly out of view.
fn pieces(
    terminal: &Terminal,
    size: Size,
    found: &Selection,
    place: Place,
    marks: &mut Vec<Mark>,
) -> Result<()> {
    let at = |cell: GridRef, space| -> Result<Option<PointCoordinate>> {
        Ok(terminal.point_from_grid_ref(&cell, space)?)
    };
    let top = terminal.scrollbar()?.offset;
    let (Some(start), Some(end)) = (
        at(found.start(), PointSpace::Screen)?,
        at(found.end(), PointSpace::Screen)?,
    ) else {
        return Ok(());
    };
    let columns = size.columns;
    for y in start.y..=end.y {
        let row = u64::from(y).checked_sub(top);
        let Some(row) = row.filter(|&row| row < size.rows.into()) else {
            continue;
        };
        let first = if y == start.y { start.x } else { 0 };
        let last = if y == end.y { end.x + 1 } else { columns };
        marks.push(Mark {
            row: row as u16,
            columns: first..last,
            place,
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests;
