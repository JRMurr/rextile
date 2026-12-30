//! `rextile prompt`: asks the user what a Rex action wants to know. The daemon opens it in a
//! window of its own, and lets it go once the answer is no longer wanted.

use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::io::Write as _;

use anyhow::Result;
use crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use serde::{Deserialize, Serialize};
#[cfg(test)]
use serde_json::Value;
use tokio::io::AsyncWriteExt;
use tokio::sync::mpsc;

use crate::tty::{self, RawMode};
use rex_client::prompt::{Answer, Item, Kind, Pick, Prompt};
use rextile_ipc::{self as ipc, Request};

/// Titled; the main screen left alone, long lines cut rather than wrapped, pastes told from typing.
const SETUP: &str = "\x1b]2;Rex\x07\x1b[?1049h\x1b[?7l\x1b[?2004h";
const REWRAP: &str = "\x1b[?7h";

const CLEAR: &str = "\x1b[H\x1b[2J";
const NEXT_LINE: &str = "\r\n";
const BOLD: &str = "\x1b[1m";
const DIM: &str = "\x1b[2m";
const PLAIN: &str = "\x1b[0m";
const SAVE_CURSOR: &str = "\x1b7";
const RESTORE_CURSOR: &str = "\x1b8";
const HIGHLIGHT: &str = "❯ ";
const NO_HIGHLIGHT: &str = "  ";
const TICKED: &str = "[x] ";
const UNTICKED: &str = "[ ] ";
const CONFIRM: &str = "confirm";

/// Lines around the rows: the title, the text, a blank one, and the keys below.
const FRAME: usize = 4;
/// The most rows a window opens with room for.
const MOST_ROWS: usize = 16;
/// How far Page Up and Page Down go.
const PAGE: usize = 10;

/// What an action asks, as the daemon hands it to a window.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Question {
    /// The action's name.
    pub action: String,
    pub prompt: Prompt,
}

impl Question {
    /// How many lines show it whole, or as much as a window should.
    pub fn height(&self) -> usize {
        let rows = match &self.prompt.kind {
            Kind::Input => 0,
            // One more for text of the user's own.
            Kind::Pick(pick) => items(pick).len() + usize::from(pick.allow_other),
        };
        FRAME + rows.clamp(1, MOST_ROWS)
    }
}

/// Ask the question the daemon holds under `key`.
pub async fn run(key: String) -> Result<()> {
    let (mut lines, mut daemon) = ipc::open(&Request::Prompt(key)).await?;
    let question: Question = serde_json::from_value(ipc::answer(&mut lines).await?)?;
    let mut form = Form::new(question);

    let _raw = RawMode::enable()?;
    let mut screen = std::io::stdout();
    write!(screen, "{SETUP}")?;
    let mut events = events();
    let answer = loop {
        let (width, height) = tty::size()?;
        write!(screen, "{}", form.draw(width, height))?;
        screen.flush()?;

        let event = tokio::select! {
            event = events.recv() => event,
            // It says nothing more: this is it letting go.
            _ = lines.next_line() => None,
        };
        let step = match event {
            None => Step::Cancel,
            Some(Event::Key(key)) if key.kind != KeyEventKind::Release => form.key(key),
            Some(Event::Paste(text)) => {
                form.paste(&text);
                Step::On
            }
            Some(_) => Step::On,
        };
        match step {
            Step::On => {}
            Step::Cancel => break None,
            Step::Answer(answer) => break Some(answer),
        }
    };
    write!(screen, "{REWRAP}")?;

    // Leaving without one cancels.
    if let Some(answer) = answer {
        let line = serde_json::to_string(&answer)? + "\n";
        daemon.write_all(line.as_bytes()).await?;
    }
    Ok(())
}

/// What the terminal tells, read on a thread of its own: reading blocks.
fn events() -> mpsc::UnboundedReceiver<Event> {
    let (told, events) = mpsc::unbounded_channel();
    std::thread::spawn(move || {
        while let Ok(event) = event::read() {
            if told.send(event).is_err() {
                return;
            }
        }
    });
    events
}

/// What a key leads to.
#[derive(Debug, PartialEq)]
enum Step {
    On,
    Cancel,
    Answer(Answer),
}

/// A row to pick.
#[derive(Clone, Copy)]
enum Row<'a> {
    Item(usize, &'a Item),
    /// The text typed, in place of an item.
    Other,
}

/// A question being answered.
struct Form {
    question: Question,
    /// The answer to an input; what filters a pick's items.
    text: Vec<char>,
    /// How many characters of the text are before the cursor.
    cursor: usize,
    /// The highlighted one among the rows.
    at: usize,
    /// Items picked, where several may be.
    ticked: BTreeSet<usize>,
}

impl Form {
    fn new(question: Question) -> Self {
        let text: Vec<char> = question.prompt.value.chars().collect();
        let ticked = match &question.prompt.kind {
            Kind::Pick(pick) if pick.multiple => {
                let items = items(pick).iter().enumerate();
                items.filter(|(_, i)| i.selected).map(|(n, _)| n).collect()
            }
            _ => BTreeSet::new(),
        };
        Self {
            question,
            cursor: text.len(),
            text,
            at: 0,
            ticked,
        }
    }

    fn key(&mut self, key: KeyEvent) -> Step {
        let control = key.modifiers.contains(KeyModifiers::CONTROL);
        match key.code {
            KeyCode::Esc => return Step::Cancel,
            KeyCode::Char('c') if control => return Step::Cancel,
            KeyCode::Enter => return self.submit(),
            KeyCode::Tab => self.tick(),

            KeyCode::Up => self.at = self.at.saturating_sub(1),
            KeyCode::Char('p') if control => self.at = self.at.saturating_sub(1),
            KeyCode::PageUp => self.at = self.at.saturating_sub(PAGE),
            KeyCode::Down => self.down(1),
            KeyCode::Char('n') if control => self.down(1),
            KeyCode::PageDown => self.down(PAGE),

            KeyCode::Left => self.cursor = self.cursor.saturating_sub(1),
            KeyCode::Right => self.cursor = (self.cursor + 1).min(self.text.len()),
            KeyCode::Home => self.cursor = 0,
            KeyCode::End => self.cursor = self.text.len(),
            KeyCode::Char('u') if control => self.erase(0),
            KeyCode::Char('w') if control => self.erase(self.word_start()),
            KeyCode::Backspace => self.erase(self.cursor.saturating_sub(1)),
            KeyCode::Delete if self.cursor < self.text.len() => {
                self.text.remove(self.cursor);
                self.at = 0;
            }
            KeyCode::Char(c) if !control => self.insert([c]),
            _ => {}
        }
        Step::On
    }

    fn paste(&mut self, text: &str) {
        self.insert(plain(text).chars());
    }

    fn insert(&mut self, typed: impl IntoIterator<Item = char>) {
        let before = self.text.len();
        self.text.splice(self.cursor..self.cursor, typed);
        self.cursor += self.text.len() - before;
        self.at = 0;
    }

    /// Erase from `start` to the cursor.
    fn erase(&mut self, start: usize) {
        self.text.drain(start..self.cursor);
        self.cursor = start;
        self.at = 0;
    }

    /// Where the word before the cursor starts.
    fn word_start(&self) -> usize {
        let before = &self.text[..self.cursor];
        let end = before.iter().rposition(|c| !c.is_whitespace());
        let word = &before[..end.map_or(0, |end| end + 1)];
        let space = word.iter().rposition(|c| c.is_whitespace());
        space.map_or(0, |space| space + 1)
    }

    fn down(&mut self, by: usize) {
        self.at = (self.at + by).min(self.rows().len().saturating_sub(1));
    }

    fn tick(&mut self) {
        let Kind::Pick(Pick { multiple: true, .. }) = self.question.prompt.kind else {
            return;
        };
        let Some(Row::Item(n, _)) = self.rows().get(self.at).copied() else {
            return;
        };
        if !self.ticked.remove(&n) {
            self.ticked.insert(n);
        }
    }

    fn submit(&self) -> Step {
        let Kind::Pick(pick) = &self.question.prompt.kind else {
            return Step::Answer(Answer::Text(self.typed()));
        };
        if pick.multiple {
            let ticked = self.ticked.iter().map(|n| items(pick)[*n].id.clone());
            return Step::Answer(Answer::Ids(ticked.collect()));
        }
        match self.rows().get(self.at) {
            None => Step::On,
            Some(Row::Item(_, item)) => Step::Answer(Answer::Ids(vec![item.id.clone()])),
            Some(Row::Other) => Step::Answer(Answer::Text(self.typed())),
        }
    }

    fn typed(&self) -> String {
        self.text.iter().collect()
    }

    /// The items that hold every word typed, and the text itself where that may be the answer.
    fn rows(&self) -> Vec<Row<'_>> {
        let Kind::Pick(pick) = &self.question.prompt.kind else {
            return Vec::new();
        };
        let typed = self.typed().to_lowercase();
        let words: Vec<&str> = typed.split_whitespace().collect();
        let matches = |item: &Item| {
            let text = [&item.title, &item.subtitle, &item.detail].map(|t| t.to_lowercase());
            words.iter().all(|w| text.iter().any(|t| t.contains(w)))
        };

        let found = items(pick).iter().enumerate().filter(|(_, i)| matches(i));
        let mut rows: Vec<Row> = found.map(|(n, item)| Row::Item(n, item)).collect();
        if pick.allow_other && !pick.multiple && !self.text.is_empty() {
            rows.push(Row::Other);
        }
        rows
    }

    /// The whole screen, with the cursor in the text.
    fn draw(&self, width: u16, height: u16) -> String {
        let Question { action, prompt } = &self.question;
        let mut out = CLEAR.to_string();
        let title = plain(&prompt.title);
        let _ = write!(out, "{BOLD}{title}{PLAIN}");
        at_end(&mut out, &plain(action), width);
        out.push_str(NEXT_LINE);
        self.draw_text(&mut out, width);

        let rows = self.rows();
        let room = usize::from(height).saturating_sub(FRAME).max(1);
        let first = (self.at + 1).saturating_sub(room);
        for (n, row) in rows.iter().enumerate().skip(first).take(room) {
            out.push_str(NEXT_LINE);
            self.draw_row(&mut out, n, *row, width);
        }

        let _ = write!(out, "\x1b[{height};1H{DIM}{}{PLAIN}", self.keys());
        out.push_str(RESTORE_CURSOR);
        out
    }

    /// The text's line, from where the cursor is in sight, and the blank one below.
    fn draw_text(&self, out: &mut String, width: u16) {
        let room = usize::from(width).saturating_sub(HIGHLIGHT.chars().count() + 1);
        let start = self.cursor.saturating_sub(room);
        let before: String = self.text[start..self.cursor].iter().collect();
        let after: String = self.text[self.cursor..].iter().collect();
        let _ = write!(out, "{HIGHLIGHT}{}{SAVE_CURSOR}", plain(&before));
        if self.text.is_empty() {
            let hint = plain(&self.question.prompt.placeholder);
            let _ = write!(out, "{DIM}{hint}{PLAIN}");
        } else {
            out.push_str(&plain(&after));
        }
        out.push_str(NEXT_LINE);
    }

    fn draw_row(&self, out: &mut String, n: usize, row: Row, width: u16) {
        let (mark, weight) = if n == self.at {
            (HIGHLIGHT, BOLD)
        } else {
            (NO_HIGHLIGHT, PLAIN)
        };
        let _ = write!(out, "{weight}{mark}");

        let (index, item) = match row {
            Row::Item(index, item) => (index, item),
            Row::Other => {
                let _ = write!(out, "Use “{}”{PLAIN}", plain(&self.typed()));
                return;
            }
        };
        if let Kind::Pick(Pick { multiple: true, .. }) = self.question.prompt.kind {
            let ticked = self.ticked.contains(&index);
            out.push_str(if ticked { TICKED } else { UNTICKED });
        }
        let (title, subtitle) = (plain(&item.title), plain(&item.subtitle));
        let _ = write!(out, "{title}{PLAIN}  {DIM}{subtitle}{PLAIN}");
        at_end(out, &plain(&item.detail), width);
    }

    /// The keys that do something, in words.
    fn keys(&self) -> String {
        let prompt = &self.question.prompt;
        let confirm = plain(prompt.confirm.as_deref().unwrap_or(CONFIRM));
        let tick = match &prompt.kind {
            Kind::Pick(pick) if pick.multiple => {
                format!(" · Tab tick · {} ticked", self.ticked.len())
            }
            _ => String::new(),
        };
        format!("Enter {confirm}{tick} · Esc cancel")
    }
}

fn items(pick: &Pick) -> &[Item] {
    pick.items.as_deref().unwrap_or_default()
}

/// `text` at the far end of the line, over what is there.
fn at_end(out: &mut String, text: &str, width: u16) {
    if text.is_empty() {
        return;
    }
    let column = usize::from(width)
        .saturating_sub(text.chars().count())
        .max(1);
    let _ = write!(out, "\x1b[{column}G\x1b[K {DIM}{text}{PLAIN}");
}

/// Without what drives a terminal: the text can come from another machine.
fn plain(text: &str) -> String {
    text.replace(char::is_control, " ")
}

#[cfg(test)]
mod tests;
