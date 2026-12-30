//! A block's terminal as a window draws it: each row as words to shape, over fills and rules.

use std::{
    cell::{Ref, RefCell, RefMut},
    ops::Range,
    rc::Rc,
    time::{Duration, Instant},
};

use anyhow::Result;
use ghostty_vt::{
    RenderState, Terminal, focus, paste,
    render::{CellIteration, CellIterator, CursorVisualStyle, Dirty, RowIterator, Snapshot},
    screen::CellWide,
    selection::FormatOptions,
    style::{Palette, Style, StyleColor},
    terminal::{Event, Mode},
};
pub use ghostty_vt::{
    style::Underline,
    terminal::{ClipboardLocation, ScrollViewport},
};

use crate::{
    copying::At,
    hyperlink::Link,
    mouse::{self, Motion, Mouse, Spot, Told},
    picture::{self, Album, Picture, Pixels},
    screen::decode,
    search::{Finder, Found, Mark, Place, Step},
    theme::{Paint, Pair, RgbColor, Theme},
};

/// Until the first resize.
const UNKNOWN_CELL: (u32, u32) = (1, 1);
/// The media type of the copies that count.
const PLAIN: &str = "text/plain";
/// What ends a paste that a program asked to be marked: text with it could go on as typing.
const PASTE_END: &str = "\x1b[201~";
/// Room for a report of the focus, in bytes.
const LONGEST_REPORT: usize = 8;
/// How long a program may take to redraw before what it has done is shown, as in Ghostty.
const LONGEST_REDRAW: Duration = Duration::from_secs(1);
/// Of a sequence whose end hasn't come yet, in bytes: a copy of the terminal needs its start.
const LONGEST_SEQUENCE: usize = 64 << 10;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Size {
    pub columns: u16,
    pub rows: u16,
    /// Of one cell, in pixels.
    pub cell: (u32, u32),
}

/// Whether the window has the keyboard.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Focus {
    Here,
    Elsewhere,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Strength {
    Full,
    Faint,
}

/// How a word is drawn.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Look {
    pub color: RgbColor,
    pub strength: Strength,
    pub bold: bool,
    pub italic: bool,
}

/// Text to shape in one piece, so that its ligatures form.
#[derive(Clone, Debug, PartialEq)]
pub struct Word {
    pub text: String,
    pub look: Look,
    /// Where each cell's text starts in `text`, and its columns: two for a wide character.
    cells: Vec<(usize, Range<u16>)>,
}

impl Word {
    /// The columns of the cell that the byte at `index` is in.
    pub fn columns(&self, index: usize) -> Range<u16> {
        let after = self.cells.partition_point(|&(start, _)| start <= index);
        self.cells[after.saturating_sub(1)].1.clone()
    }

    /// The first of them.
    pub fn column(&self, index: usize) -> u16 {
        self.columns(index).start
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Rule {
    Under(Underline),
    Through,
    Over,
}

/// A line drawn along cells.
#[derive(Clone, Debug, PartialEq)]
pub struct Ruled {
    pub rule: Rule,
    pub columns: Range<u16>,
    pub color: RgbColor,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Fill {
    pub columns: Range<u16>,
    pub color: RgbColor,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Row {
    /// Backgrounds that differ from the terminal's own.
    pub fills: Vec<Fill>,
    pub words: Vec<Word>,
    pub rules: Vec<Ruled>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shape {
    Block,
    Hollow,
    Bar,
    Underline,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Cursor {
    pub row: u16,
    pub columns: Range<u16>,
    pub shape: Shape,
    pub color: RgbColor,
}

/// Where copy mode's cursor is on screen.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Caret {
    pub row: u16,
    pub columns: Range<u16>,
}

/// What to draw.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Frame {
    pub background: RgbColor,
    pub rows: Vec<Row>,
    pub cursor: Option<Cursor>,
    /// Whether the cursor goes away and comes back, by [`Grid::beat`].
    pub blinks: bool,
    /// In the order to draw them.
    pub pictures: Vec<Picture>,
}

/// Where a blinking cursor is at.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Beat {
    On,
    Off,
}

/// What a program does besides drawing.
#[derive(Clone, Debug, PartialEq)]
pub enum Did {
    Copied(Copy),
    /// It wants the user's attention.
    Rang,
}

/// What a program copied.
#[derive(Clone, Debug, PartialEq)]
pub struct Copy {
    pub to: ClipboardLocation,
    pub text: String,
}

/// One block's terminal.
pub struct Grid {
    terminal: Terminal,
    size: Size,
    mouse: Mouse,
    canvas: Rc<RefCell<Canvas>>,
    /// `None` until known.
    focus: Option<Focus>,
}

/// Where the terminal is drawn. Shared with the terminal, which has a frame drawn when a program
/// begins to redraw: that one is shown until it is done.
struct Canvas {
    size: Size,
    theme: Theme,
    focus: Focus,
    beat: Beat,
    finder: Option<Finder>,
    /// Goes in place of the program's cursor.
    caret: Option<Caret>,
    state: RenderState,
    rows: RowIterator,
    cells: CellIterator,
    album: Album,
    /// As last drawn: rows that didn't change are kept.
    frame: Frame,
    /// The row that was drawn around the cursor.
    split: Option<u16>,
    /// When the program last began to redraw.
    redrawing: Option<Instant>,
}

impl Grid {
    /// From the snapshot at the start of `stream`, and how many bytes it took. `None` until the
    /// snapshot is whole.
    pub fn open(stream: &[u8], theme: Theme) -> Result<Option<(Self, usize)>> {
        let Some((terminal, len)) = decode(stream)? else {
            return Ok(None);
        };
        Ok(Some((Self::new(terminal, theme)?, len)))
    }

    pub(crate) fn new(mut terminal: Terminal, theme: Theme) -> Result<Self> {
        put_on(&mut terminal, &theme)?;
        picture::allow(&mut terminal)?;
        terminal.set_continuation_max_bytes(LONGEST_SEQUENCE)?;
        let size = Size {
            columns: terminal.cols()?,
            rows: terminal.rows()?,
            cell: UNKNOWN_CELL,
        };
        let canvas = Rc::new(RefCell::new(Canvas::new(size, theme)?));
        let drawn = Rc::downgrade(&canvas);
        terminal.set_render_hold(Some(Box::new(move |terminal, held| {
            if let Some(canvas) = drawn.upgrade() {
                canvas.borrow_mut().hold(terminal, held);
            }
        })));
        Ok(Self {
            terminal,
            size,
            mouse: Mouse::new()?,
            canvas,
            focus: None,
        })
    }

    pub fn terminal(&self) -> &Terminal {
        &self.terminal
    }

    pub(crate) fn size(&self) -> Size {
        self.size
    }

    pub(crate) fn theme(&self) -> Theme {
        self.canvas().theme.clone()
    }

    /// Show copy mode's cursor.
    pub(crate) fn caret(&mut self, caret: Caret) {
        self.canvas().caret = Some(caret);
    }

    /// Not to be kept while the terminal is written to, which may draw.
    fn canvas(&self) -> RefMut<'_, Canvas> {
        self.canvas.borrow_mut()
    }

    /// Take on other colors.
    pub fn recolor(&mut self, theme: Theme) -> Result<()> {
        put_on(&mut self.terminal, &theme)?;
        let mut canvas = self.canvas();
        canvas.theme = theme;
        canvas.frame.rows.clear();
        Ok(())
    }

    /// Whether `text` can be pasted without parts of it running at once: programs that ask for
    /// pastes to be marked wait for Enter.
    pub fn is_safe(&self, text: &str) -> Result<bool> {
        if self.terminal.mode(Mode::BRACKETED_PASTE)? {
            return Ok(!text.contains(PASTE_END));
        }
        Ok(paste::is_safe(text) && !text.contains('\r'))
    }

    /// Show where `needle` is, scrollback included, and go to the newest. Case doesn't matter.
    pub fn find(&mut self, needle: &str) -> Result<()> {
        self.seek(needle)?;
        self.step(Step::Older)
    }

    /// Show where `needle` is, without going there.
    pub(crate) fn seek(&mut self, needle: &str) -> Result<()> {
        let mut canvas = self.canvas();
        let finder = match &mut canvas.finder {
            Some(finder) => finder,
            none => none.insert(Finder::new(&self.terminal)?),
        };
        finder.seek(&self.terminal, needle)
    }

    /// Where each place found starts, from the top.
    pub(crate) fn places(&self) -> Result<Vec<At>> {
        match &mut self.canvas().finder {
            Some(finder) => finder.places(&self.terminal),
            None => Ok(Vec::new()),
        }
    }

    /// Go to the next place found.
    pub fn step(&mut self, step: Step) -> Result<()> {
        match &mut self.canvas().finder {
            Some(finder) => finder.step(&self.terminal, step),
            None => Ok(()),
        }
    }

    pub fn found(&self) -> Result<Found> {
        self.canvas()
            .finder
            .as_ref()
            .map_or(Ok(Found::default()), Finder::found)
    }

    pub fn stop_finding(&mut self) {
        let mut canvas = self.canvas();
        canvas.finder = None;
        // Drawn anew, without the marks.
        canvas.frame.rows.clear();
    }

    /// Whether the cursor blinks where the program doesn't say.
    pub fn blink(&mut self, blinks: bool) -> Result<()> {
        self.terminal.set_default_cursor_blink(Some(blinks))?;
        Ok(())
    }

    /// Draw a blinking cursor from now on as it is at `beat`.
    pub fn beat(&mut self, beat: Beat) {
        self.canvas().beat = beat;
    }

    /// Show a program's output. Gives what else it did.
    pub fn write(&mut self, output: &[u8]) -> Vec<Did> {
        self.terminal.vt_write(output);
        // Answers to what programs ask are Rex's to give.
        self.terminal.events().filter_map(did).collect()
    }

    pub fn resize(&mut self, size: Size) -> Result<()> {
        let (width, height) = size.cell;
        self.terminal
            .resize(size.columns, size.rows, width, height)?;
        self.terminal.events();
        self.size = size;
        self.canvas().size = size;
        Ok(())
    }

    /// `time` is since any fixed moment: it tells double clicks.
    pub fn mouse(&mut self, motion: Motion, spot: Spot, time: Duration) -> Result<Told> {
        self.mouse
            .moved(&self.terminal, self.size, motion, spot, time)
    }

    /// The link at `spot` that a click there opens: one with Ctrl held, and Shift too where the
    /// program takes the mouse.
    pub fn link(&self, spot: Spot) -> Result<Option<Link>> {
        mouse::link(&self.terminal, self.size, spot)
    }

    /// Turn the wheel by `lines`, up if positive.
    pub fn wheel(&mut self, lines: f64, spot: Spot) -> Result<Told> {
        self.mouse.wheel(&mut self.terminal, self.size, lines, spot)
    }

    /// Whether a selection is being dragged past the top or bottom, to [`Grid::tick`] on.
    pub fn dragging_past(&self) -> Result<bool> {
        self.mouse.dragging_past(&self.terminal)
    }

    /// Scroll a line on, and select up to there.
    pub fn tick(&mut self, spot: Spot) -> Result<()> {
        self.mouse.tick(&self.terminal, self.size, spot)
    }

    pub fn scroll(&mut self, to: ScrollViewport) {
        self.terminal.scroll_viewport(to);
    }

    /// The selected text, with wrapped lines as one.
    pub fn selected(&self) -> Result<Option<String>> {
        let options = FormatOptions::new().with_unwrap(true).with_trim(true);
        let text = self.terminal.format_selection_alloc(options)?;
        Ok(text.map(|text| String::from_utf8_lossy(&text).into_owned()))
    }

    pub fn deselect(&mut self) -> Result<()> {
        self.terminal.set_selection(None)?;
        Ok(())
    }

    /// The focus is now `focus`. Gives what to tell the program, if it asks to hear of changes.
    pub fn turn(&mut self, focus: Focus) -> Result<Option<String>> {
        let changed = self.focus.replace(focus) != Some(focus);
        if !changed || !self.terminal.mode(Mode::FOCUS_EVENT)? {
            return Ok(None);
        }

        let event = match focus {
            Focus::Here => focus::Event::Gained,
            Focus::Elsewhere => focus::Event::Lost,
        };
        let mut report = [0; LONGEST_REPORT];
        let len = event.encode(&mut report)?;
        Ok(Some(String::from_utf8(report[..len].to_vec())?))
    }

    /// The pixels of one of the frame's pictures.
    pub fn pixels(&self, picture: &Picture) -> Result<Option<Pixels>> {
        picture::pixels(&self.terminal, picture)
    }

    /// Move animated pictures on to where they are at `time`, since any fixed moment. Gives when
    /// they next change.
    pub fn play(&mut self, time: Duration) -> Result<Option<Duration>> {
        let now = u64::try_from(time.as_millis())?;
        let due = self.terminal.tick_kitty_animations(now)?;
        Ok(due.map(Duration::from_millis))
    }

    pub fn frame(&mut self, focus: Focus) -> Result<Ref<'_, Frame>> {
        let held = self.held()?.is_some();
        let mut canvas = self.canvas();
        canvas.focus = focus;
        if !held || canvas.frame.rows.is_empty() {
            canvas.draw(&self.terminal)?;
        }
        drop(canvas);
        Ok(Ref::map(self.canvas.borrow(), |canvas| &canvas.frame))
    }

    /// Whether the last frame's cursor blinks.
    pub fn blinks(&self) -> bool {
        self.canvas.borrow().frame.blinks
    }

    /// How long the frame may stay as it is while the program redraws; `None` if it doesn't.
    pub fn held(&self) -> Result<Option<Duration>> {
        if !self.terminal.mode(Mode::SYNC_OUTPUT)? {
            return Ok(None);
        }
        let since = self.canvas().redrawing;
        let left = since.and_then(|since| LONGEST_REDRAW.checked_sub(since.elapsed()));
        Ok(left.filter(|left| !left.is_zero()))
    }
}

impl Canvas {
    fn new(size: Size, theme: Theme) -> Result<Self> {
        Ok(Self {
            size,
            theme,
            focus: Focus::Elsewhere,
            beat: Beat::On,
            finder: None,
            caret: None,
            state: RenderState::new()?,
            rows: RowIterator::new()?,
            cells: CellIterator::new()?,
            album: Album::new()?,
            frame: Frame::default(),
            split: None,
            redrawing: None,
        })
    }

    /// The program begins to redraw, or is done.
    fn hold(&mut self, terminal: &Terminal, held: bool) {
        self.redrawing = held.then(Instant::now);
        if !held {
            return;
        }
        if let Err(err) = self.draw(terminal) {
            eprintln!("rextile: drawing a terminal: {err:#}");
        }
    }

    fn draw(&mut self, terminal: &Terminal) -> Result<()> {
        let marks = match &mut self.finder {
            Some(finder) => finder.marks(terminal, self.size)?,
            None => Vec::new(),
        };
        let snapshot = self.state.update(terminal)?;
        let colors = snapshot.colors()?;
        let palette = Palette(colors.palette);
        // Programs can change these.
        let inks = Inks {
            theme: &self.theme,
            text: colors.foreground,
            background: colors.background,
            palette: &palette,
            under_cursor: match self.caret {
                Some(_) => self.theme.current.text,
                None => self.theme.under_cursor,
            },
        };
        let blinks = snapshot.cursor()?.blinking && self.focus == Focus::Here;
        let cursor = match &self.caret {
            Some(caret) => Some(inks.caret(caret, self.focus)),
            None => cursor(&snapshot, self.focus, colors.cursor.unwrap_or(inks.text))?,
        };
        let blinks = blinks && cursor.is_some() && self.caret.is_none();
        let cursor = cursor.filter(|_| !blinks || self.beat == Beat::On);
        // Only a block hides the text under it, which is then drawn again on top.
        let split = cursor
            .as_ref()
            .filter(|cursor| cursor.shape == Shape::Block)
            .map(|cursor| (cursor.row, cursor.columns.start));

        // Marks move without their rows changing.
        let all =
            snapshot.dirty()? == Dirty::Full || self.finder.is_some() || self.frame.rows.is_empty();
        self.frame
            .rows
            .resize_with(snapshot.rows()?.into(), Row::default);

        let mut rows = self.rows.update(&snapshot)?;
        let mut at = 0;
        while let Some(row) = rows.next() {
            let y = at;
            at += 1;
            let under = split.filter(|&(row, _)| row == y).map(|(_, column)| column);
            let kept = !all && !row.dirty()? && under.is_none() && self.split != Some(y);
            if kept {
                continue;
            }

            let selected = row.selection()?.map(|range| range.start_x..range.end_x + 1);
            let marks = marks.iter().filter(|mark| mark.row == y).collect();
            let mut painter = Painter::new(inks, under, selected, marks);
            let mut cells = self.cells.update(row)?;
            let mut column = 0;
            while let Some(cell) = cells.next() {
                painter.cell(cell, column)?;
                column += 1;
            }
            self.frame.rows[usize::from(y)] = painter.row;
        }
        self.frame.pictures = self.album.pictures(&snapshot)?;
        snapshot.clean()?;

        self.split = split.map(|(row, _)| row);
        self.frame.background = inks.background;
        self.frame.cursor = cursor;
        self.frame.blinks = blinks;
        Ok(())
    }
}

fn did(event: Event) -> Option<Did> {
    let write = match event {
        Event::Bell => return Some(Did::Rang),
        Event::ClipboardWrite(write) => write,
        _ => return None,
    };
    let mut contents = write.contents.into_iter();
    let plain = contents.find(|content| content.mime.starts_with(PLAIN))?;
    Some(Did::Copied(Copy {
        to: write.location,
        text: String::from_utf8(plain.data).ok()?,
    }))
}

fn cursor(snapshot: &Snapshot, focus: Focus, color: RgbColor) -> Result<Option<Cursor>> {
    let cursor = snapshot.cursor()?;
    let Some(at) = cursor.viewport.filter(|_| cursor.visible) else {
        return Ok(None);
    };
    let shape = match (focus, cursor.visual_style) {
        (Focus::Elsewhere, _) | (_, CursorVisualStyle::BlockHollow) => Shape::Hollow,
        (_, CursorVisualStyle::Bar) => Shape::Bar,
        (_, CursorVisualStyle::Underline) => Shape::Underline,
        (_, _) => Shape::Block,
    };
    let columns = if at.at_wide_tail {
        at.x.saturating_sub(1)..at.x + 1
    } else {
        at.x..at.x + 1
    };
    Ok(Some(Cursor {
        row: at.y,
        columns,
        shape,
        color,
    }))
}

/// Have cells that set no colors show in the theme's.
fn put_on(terminal: &mut Terminal, theme: &Theme) -> Result<()> {
    terminal
        .set_default_fg_color(Some(theme.text))?
        .set_default_bg_color(Some(theme.background))?
        .set_default_cursor_color(theme.cursor)?
        .set_default_color_palette(Some(theme.full_palette()))?;
    Ok(())
}

/// The colors to draw in.
#[derive(Clone, Copy)]
struct Inks<'a> {
    theme: &'a Theme,
    text: RgbColor,
    background: RgbColor,
    palette: &'a Palette,
    under_cursor: Paint,
}

impl Inks<'_> {
    /// In the color of the match a search is at, to tell it from a program's.
    fn caret(&self, caret: &Caret, focus: Focus) -> Cursor {
        let paint = self.theme.current.background;
        Cursor {
            row: caret.row,
            columns: caret.columns.clone(),
            shape: match focus {
                Focus::Here => Shape::Block,
                Focus::Elsewhere => Shape::Hollow,
            },
            color: paint.on(self.text, self.background),
        }
    }
}

/// Gathers a row's cells, left to right.
struct Painter<'a> {
    inks: Inks<'a>,
    /// The column of a block cursor on this row.
    under: Option<u16>,
    selected: Option<Range<u16>>,
    marks: Vec<&'a Mark>,
    row: Row,
    /// Whether the last cell's word may go on.
    open: bool,
}

impl<'a> Painter<'a> {
    fn new(
        inks: Inks<'a>,
        under: Option<u16>,
        selected: Option<Range<u16>>,
        marks: Vec<&'a Mark>,
    ) -> Self {
        Self {
            inks,
            under,
            selected,
            marks,
            row: Row::default(),
            open: false,
        }
    }

    /// The colors a selected or found cell gets in place of its own.
    fn over(&self, column: u16) -> Option<Pair> {
        let theme = self.inks.theme;
        let mark = self
            .marks
            .iter()
            .filter(|mark| mark.columns.contains(&column));
        let place = mark.map(|mark| mark.place).max();
        let selected = self.selected.as_ref();
        match place {
            Some(Place::Current) => Some(theme.current),
            _ if selected.is_some_and(|columns| columns.contains(&column)) => Some(theme.selection),
            Some(Place::Other) => Some(theme.found),
            None => None,
        }
    }

    fn cell(&mut self, cell: &CellIteration, column: u16) -> Result<()> {
        let wide = cell.raw_cell()?.wide()?;
        let style = cell.style()?;
        let text = cell.fg_color()?.unwrap_or(self.inks.text);
        let own = cell.bg_color()?;
        let (text, fill) = if style.inverse {
            (own.unwrap_or(self.inks.background), Some(text))
        } else {
            (text, own)
        };
        let behind = fill.unwrap_or(self.inks.background);
        let (text, fill) = match self.over(column) {
            Some(pair) => (
                pair.text.on(text, behind),
                Some(pair.background.on(text, behind)),
            ),
            None => (text, fill),
        };

        if let Some(color) = fill {
            self.fill(column, color);
        }
        self.rules(column, &style, text);

        // The rest of the character before.
        if wide == CellWide::SpacerTail {
            return Ok(());
        }
        let cursor = self.under == Some(column);
        let color = if cursor {
            self.inks.under_cursor.on(text, behind)
        } else {
            text
        };
        let end = column + if wide == CellWide::Wide { 2 } else { 1 };
        self.text(cell, column..end, look(&style, color), style.invisible)?;
        if cursor {
            self.open = false;
        }
        Ok(())
    }

    fn fill(&mut self, column: u16, color: RgbColor) {
        match self.row.fills.last_mut() {
            Some(last) if last.color == color && last.columns.end == column => {
                last.columns.end += 1;
            }
            _ => self.row.fills.push(Fill {
                columns: column..column + 1,
                color,
            }),
        }
    }

    fn rules(&mut self, column: u16, style: &Style, text: RgbColor) {
        if style.underline != Underline::None {
            let color = match style.underline_color {
                StyleColor::None => text,
                StyleColor::Rgb(color) => color,
                StyleColor::Palette(index) => self.inks.palette.get(index),
            };
            self.rule(Rule::Under(style.underline), column, color);
        }
        if style.strikethrough {
            self.rule(Rule::Through, column, text);
        }
        if style.overline {
            self.rule(Rule::Over, column, text);
        }
    }

    fn rule(&mut self, rule: Rule, column: u16, color: RgbColor) {
        // Not only the last: a cell can have several.
        let same = |ruled: &&mut Ruled| {
            ruled.rule == rule && ruled.color == color && ruled.columns.end == column
        };
        if let Some(ruled) = self.row.rules.iter_mut().rev().find(same) {
            ruled.columns.end += 1;
            return;
        }
        self.row.rules.push(Ruled {
            rule,
            columns: column..column + 1,
            color,
        });
    }

    fn text(
        &mut self,
        cell: &CellIteration,
        columns: Range<u16>,
        look: Look,
        invisible: bool,
    ) -> Result<()> {
        let mut text = String::new();
        cell.graphemes_utf8(&mut text)?;
        let blank = text.is_empty() || text == " " || text.starts_with(picture::PLACEHOLDER);
        if blank || invisible {
            self.open = false;
            return Ok(());
        }

        let joins = self.open && self.under != Some(columns.start);
        match self.row.words.last_mut() {
            Some(word) if joins && word.look == look => {
                word.cells.push((word.text.len(), columns));
                word.text.push_str(&text);
            }
            _ => self.row.words.push(Word {
                text,
                look,
                cells: vec![(0, columns)],
            }),
        }
        self.open = true;
        Ok(())
    }
}

fn look(style: &Style, color: RgbColor) -> Look {
    Look {
        color,
        strength: if style.faint {
            Strength::Faint
        } else {
            Strength::Full
        },
        bold: style.bold,
        italic: style.italic,
    }
}

#[cfg(test)]
mod tests;
