//! What copy mode can be asked to do, as Rex names it in its `pane.copy_mode` actions.

use serde::{Deserialize, Serialize};

/// The first is Rex's `pane.copy`, and the others its `pane.copy_mode` actions.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(tag = "operation", content = "args", rename_all = "snake_case")]
pub enum Operation {
    /// Copy what is selected, in the mode or not.
    Copy,
    Enter,
    Exit,
    Move(Move),
    /// Start a selection, or end one of the same kind.
    Select {
        mode: Kind,
    },
    SwapEnds,
    /// Copy the selection and leave.
    Yank,
    /// Copy from the cursor to the end of its line and leave.
    CopyToLineEnd,
    /// Ask what to search.
    Search {
        direction: Direction,
    },
    SearchAgain {
        direction: Again,
    },
    /// Go to the character typed next, in the cursor's line.
    Find(Find),
    FindAgain {
        direction: Again,
    },
    /// Add a digit to the count of the next motion.
    Count {
        digit: u8,
    },
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
pub struct Move {
    pub to: To,
    /// By default the count typed before, or 1.
    #[serde(default)]
    pub count: Option<u32>,
    /// Whether to start a selection of characters if there is none.
    #[serde(default)]
    pub select: bool,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum To {
    Left,
    Right,
    Up,
    Down,
    WordForward,
    WordBackward,
    WordEnd,
    BigWordForward,
    BigWordBackward,
    BigWordEnd,
    LineStart,
    LineFirstNonBlank,
    LineEnd,
    ScreenTop,
    ScreenMiddle,
    ScreenBottom,
    HalfPageUp,
    HalfPageDown,
    PageUp,
    PageDown,
    ScrollUp,
    ScrollDown,
    HistoryTop,
    HistoryBottom,
    ParagraphBackward,
    ParagraphForward,
    MatchingBracket,
}

/// What a selection is made of.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Char,
    Line,
    Block,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
pub struct Find {
    pub direction: Direction,
    /// Whether to stop one character short.
    #[serde(default)]
    pub till: bool,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Direction {
    Forward,
    Backward,
}

/// Which way to repeat a search.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Again {
    Same,
    Opposite,
}

impl Again {
    /// The way of one that repeats `last`.
    pub fn of(self, last: Direction) -> Direction {
        match (self, last) {
            (Self::Same, _) => last,
            (Self::Opposite, Direction::Forward) => Direction::Backward,
            (Self::Opposite, Direction::Backward) => Direction::Forward,
        }
    }
}
