//! Copy mode in a window: the keys it goes by, and what it does besides moving.

use gpui::{ClipboardItem, Context, Keystroke};
use rextile_vt::{
    copying::{Again, Copying, Direction, Done, Find, Kind, Move, Operation, To},
    keys::Mods,
};

use super::{Notice, View, report};
use crate::{bar::Bar, binding::Does, keys::Shortcut};

const LABEL: &str = "Copy";

impl View {
    /// Do what a key or another program asks. Outside the mode, only some do anything.
    pub(super) fn operate(&mut self, operation: Operation, cx: &mut Context<Self>) {
        let Some(copying) = &mut self.copying else {
            match operation {
                Operation::Enter => self.start_copying(),
                Operation::Copy => self.act(Shortcut::Copy, cx),
                _ => {}
            }
            cx.notify();
            return;
        };

        // The last search's, if it was left open.
        self.bar = None;
        match copying.perform(operation) {
            Ok(Done::Stays) => {}
            Ok(Done::Leaves) => self.copying = None,
            Ok(Done::Copies(text)) => {
                self.copying = None;
                cx.write_to_clipboard(ClipboardItem::new_string(text));
            }
            Ok(Done::Asks(direction)) => self.bar = Some(Bar::Search(direction, String::new())),
            Err(err) => self.fail_copying(&err),
        }
        cx.notify();
    }

    fn start_copying(&mut self) {
        let Some(grid) = &self.grid else {
            return;
        };
        match Copying::new(grid) {
            Ok(copying) => {
                self.close();
                self.copying = Some(copying);
            }
            Err(err) => self.fail_copying(&err),
        }
    }

    fn fail_copying(&mut self, err: &anyhow::Error) {
        self.copying = None;
        self.notice = Some(Notice::Failed(format!("Can't go on in copy mode: {err:#}")));
    }

    /// No key reaches the program.
    pub(super) fn copy_key(&mut self, key: &Keystroke, cx: &mut Context<Self>) {
        let Some(copying) = &mut self.copying else {
            return;
        };
        cx.notify();
        if copying.awaits() {
            match typed(key) {
                Some(char) => report("copy mode", copying.typed(char)),
                None => copying.cancel(),
            }
            return;
        }

        if let Some(operation) = operation(key, copying.count()) {
            self.operate(operation, cx);
            return;
        }
        if let Some(Does::Act(shortcut)) = self.bindings.find(key) {
            match shortcut {
                Shortcut::Copy => self.operate(Operation::Copy, cx),
                Shortcut::Find | Shortcut::Resize(_) | Shortcut::UsualSize => {
                    self.act(shortcut, cx);
                }
                _ => {}
            }
        }
    }

    pub(super) fn search_copy(&mut self, direction: Direction, needle: &str) {
        if let Some(copying) = &mut self.copying {
            report("searching", copying.search(direction, needle));
        }
    }

    /// Shift keeps the mouse from the program, which copy mode does too.
    pub(super) fn mouse_mods(&self, held: Mods) -> Mods {
        match self.copying {
            Some(_) => held | Mods::SHIFT,
            None => held,
        }
    }

    /// What tells that the mode is on.
    pub(super) fn copy_label(&self) -> Option<String> {
        let copying = self.copying.as_ref()?;
        if let Ok(Some(needle)) = copying.missed() {
            return Some(format!("{LABEL}: no {needle}"));
        }
        Some(match copying.count() {
            Some(count) => format!("{LABEL} {count}"),
            None => LABEL.into(),
        })
    }
}

fn typed(key: &Keystroke) -> Option<char> {
    let char = key.key_char.as_ref()?.chars().next()?;
    (!char.is_control()).then_some(char)
}

/// Rex's default keys. `count` is what was typed of one.
fn operation(key: &Keystroke, count: Option<u32>) -> Option<Operation> {
    use Direction::{Backward, Forward};

    let held = key.modifiers;
    let name = key.key.as_str();
    // Shift is part of a sign, and moves by an arrow key select.
    let (shift, ctrl) = (held.shift, held.control);
    let go = |to| {
        Some(Operation::Move(Move {
            to,
            count: None,
            select: false,
        }))
    };
    let select = |to| {
        Some(Operation::Move(Move {
            to,
            count: None,
            select: true,
        }))
    };
    let find = |direction, till| Some(Operation::Find(Find { direction, till }));

    match (ctrl, held.alt, held.platform) {
        (false, false, false) => {}
        (true, false, false) if !shift => {
            return match name {
                "u" => go(To::HalfPageUp),
                "d" => go(To::HalfPageDown),
                "b" => go(To::PageUp),
                "f" => go(To::PageDown),
                "y" => go(To::ScrollUp),
                "e" => go(To::ScrollDown),
                "v" => Some(Operation::Select { mode: Kind::Block }),
                _ => None,
            };
        }
        (false, true, false) if shift => {
            return match name {
                "left" => select(To::WordBackward),
                "right" => select(To::WordEnd),
                _ => None,
            };
        }
        (false, false, true) if shift => {
            return match name {
                "left" => select(To::LineStart),
                "right" => select(To::LineEnd),
                "up" => select(To::HistoryTop),
                "down" => select(To::HistoryBottom),
                _ => None,
            };
        }
        _ => return None,
    }

    match (name, shift) {
        ("0", _) if count.is_none() => return go(To::LineStart),
        ("^", _) => return go(To::LineFirstNonBlank),
        ("$", _) => return go(To::LineEnd),
        ("{", _) => return go(To::ParagraphBackward),
        ("}", _) => return go(To::ParagraphForward),
        ("%", _) => return go(To::MatchingBracket),
        ("/", _) => return Some(Operation::Search { direction: Forward }),
        ("?", _) => {
            return Some(Operation::Search {
                direction: Backward,
            });
        }
        (";", _) => {
            return Some(Operation::FindAgain {
                direction: Again::Same,
            });
        }
        (",", _) => {
            return Some(Operation::FindAgain {
                direction: Again::Opposite,
            });
        }
        _ => {}
    }
    if let Ok(digit) = name.parse() {
        return Some(Operation::Count { digit });
    }

    if shift {
        return match name {
            "left" => select(To::Left),
            "right" => select(To::Right),
            "up" => select(To::Up),
            "down" => select(To::Down),
            "home" => select(To::LineStart),
            "end" => select(To::LineEnd),
            "pageup" => select(To::PageUp),
            "pagedown" => select(To::PageDown),

            "w" => go(To::BigWordForward),
            "b" => go(To::BigWordBackward),
            "e" => go(To::BigWordEnd),
            "h" => go(To::ScreenTop),
            "m" => go(To::ScreenMiddle),
            "l" => go(To::ScreenBottom),
            "g" => go(To::HistoryBottom),
            "v" => Some(Operation::Select { mode: Kind::Line }),
            "d" => Some(Operation::CopyToLineEnd),
            "n" => Some(Operation::SearchAgain {
                direction: Again::Opposite,
            }),
            "f" => find(Backward, false),
            "t" => find(Backward, true),
            _ => None,
        };
    }
    match name {
        "h" | "left" => go(To::Left),
        "l" | "right" => go(To::Right),
        "k" | "up" => go(To::Up),
        "j" | "down" => go(To::Down),
        "w" => go(To::WordForward),
        "b" => go(To::WordBackward),
        "e" => go(To::WordEnd),
        "home" => go(To::LineStart),
        "end" => go(To::LineEnd),
        "pageup" => go(To::PageUp),
        "pagedown" => go(To::PageDown),
        "g" => go(To::HistoryTop),
        "v" => Some(Operation::Select { mode: Kind::Char }),
        "o" => Some(Operation::SwapEnds),
        "y" | "enter" => Some(Operation::Yank),
        "n" => Some(Operation::SearchAgain {
            direction: Again::Same,
        }),
        "f" => find(Forward, false),
        "t" => find(Forward, true),
        "escape" | "q" => Some(Operation::Exit),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pressed(keys: &'static str) -> Option<Operation> {
        operation(&Keystroke::parse(keys).unwrap(), None)
    }

    fn moved(keys: &'static str) -> (To, bool) {
        match pressed(keys) {
            Some(Operation::Move(Move { to, select, .. })) => (to, select),
            other => panic!("{keys}: {other:?}"),
        }
    }

    #[test]
    fn keys_are_rex_s() {
        assert_eq!(moved("h"), (To::Left, false));
        assert_eq!(moved("shift-h"), (To::ScreenTop, false));
        assert_eq!(moved("g"), (To::HistoryTop, false));
        assert_eq!(moved("shift-g"), (To::HistoryBottom, false));
        assert_eq!(moved("ctrl-u"), (To::HalfPageUp, false));
        assert_eq!(moved("$"), (To::LineEnd, false));
        assert_eq!(moved("shift-down"), (To::Down, true));
        assert_eq!(moved("alt-shift-left"), (To::WordBackward, true));
        assert_eq!(pressed("escape"), Some(Operation::Exit));
        assert_eq!(pressed("enter"), Some(Operation::Yank));
        let block = Operation::Select { mode: Kind::Block };
        assert_eq!(pressed("ctrl-v"), Some(block));
        // Not a digit.
        assert_eq!(pressed("f1"), None);
        assert_eq!(pressed("ctrl-shift-c"), None);
    }

    #[test]
    fn a_zero_goes_on_with_a_count() {
        assert_eq!(moved("0"), (To::LineStart, false));
        let zero = Keystroke::parse("0").unwrap();
        let on = Some(Operation::Count { digit: 0 });
        assert_eq!(operation(&zero, Some(1)), on);
    }
}
