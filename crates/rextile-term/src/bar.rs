//! The line over a window that takes the keyboard: a search, or a question.

use gpui::Keystroke;
use rextile_vt::{copying::Direction, search::Step};

#[derive(Debug, PartialEq, Eq)]
pub enum Bar {
    /// What to find.
    Find(String),
    /// What to go to in copy mode, and which way.
    Search(Direction, String),
    /// Whether to paste this.
    Paste(String),
}

/// What a key in a bar does.
#[derive(Debug, PartialEq, Eq)]
pub enum Act {
    Nothing,
    Close,
    /// Find what the bar has now.
    Find,
    Step(Step),
    /// Go to what the bar has.
    Search,
    Paste,
}

impl Bar {
    pub fn key(&mut self, key: &Keystroke) -> Act {
        if key.key == "escape" {
            return Act::Close;
        }
        match self {
            Self::Find(needle) => find(needle, key),
            Self::Search(..) if key.key == "enter" => Act::Search,
            Self::Search(_, needle) => {
                find(needle, key);
                Act::Nothing
            }
            Self::Paste(_) if key.key == "enter" => Act::Paste,
            Self::Paste(_) => Act::Nothing,
        }
    }
}

fn find(needle: &mut String, key: &Keystroke) -> Act {
    let held = key.modifiers;
    match key.key.as_str() {
        "enter" if held.shift => return Act::Step(Step::Newer),
        "enter" | "up" => return Act::Step(Step::Older),
        "down" => return Act::Step(Step::Newer),
        "backspace" => {
            needle.pop();
            return Act::Find;
        }
        _ => {}
    }
    if held.control || held.alt || held.platform {
        return Act::Nothing;
    }
    insert(needle, key.key_char.as_deref().unwrap_or_default())
}

/// Add typed or pasted text to a search. Matches never go over lines.
pub fn insert(needle: &mut String, text: &str) -> Act {
    let before = needle.len();
    needle.extend(text.chars().filter(|char| !char.is_control()));
    if needle.len() == before {
        Act::Nothing
    } else {
        Act::Find
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn press(bar: &mut Bar, keys: &'static str) -> Act {
        let mut key = Keystroke::parse(keys).unwrap();
        if key.key.chars().count() == 1 {
            key.key_char = Some(key.key.clone());
        }
        bar.key(&key)
    }

    #[test]
    fn a_search_grows_and_shrinks_as_typed() {
        let mut bar = Bar::Find(String::new());
        assert_eq!(press(&mut bar, "o"), Act::Find);
        assert_eq!(press(&mut bar, "é"), Act::Find);
        assert_eq!(bar, Bar::Find("oé".into()));
        assert_eq!(press(&mut bar, "backspace"), Act::Find);
        assert_eq!(bar, Bar::Find("o".into()));

        // Not text.
        assert_eq!(press(&mut bar, "ctrl-a"), Act::Nothing);
        assert_eq!(bar, Bar::Find("o".into()));
    }

    #[test]
    fn a_search_steps_and_closes() {
        let mut bar = Bar::Find("o".into());
        assert_eq!(press(&mut bar, "enter"), Act::Step(Step::Older));
        assert_eq!(press(&mut bar, "shift-enter"), Act::Step(Step::Newer));
        assert_eq!(press(&mut bar, "escape"), Act::Close);
    }

    #[test]
    fn a_search_in_copy_mode_waits_for_enter() {
        let mut bar = Bar::Search(Direction::Backward, String::new());
        assert_eq!(press(&mut bar, "o"), Act::Nothing);
        assert_eq!(press(&mut bar, "up"), Act::Nothing);
        assert_eq!(bar, Bar::Search(Direction::Backward, "o".into()));
        assert_eq!(press(&mut bar, "enter"), Act::Search);
        assert_eq!(press(&mut bar, "escape"), Act::Close);
    }

    #[test]
    fn pasted_lines_are_joined_in_a_search() {
        let mut needle = "a".to_string();
        assert_eq!(insert(&mut needle, "b\nc"), Act::Find);
        assert_eq!(needle, "abc");
        assert_eq!(insert(&mut needle, "\n"), Act::Nothing);
    }

    #[test]
    fn only_enter_pastes() {
        let mut bar = Bar::Paste("a\nb".into());
        for keys in ["y", "space", "ctrl-c"] {
            assert_eq!(press(&mut bar, keys), Act::Nothing);
        }
        assert_eq!(press(&mut bar, "escape"), Act::Close);
        assert_eq!(press(&mut bar, "enter"), Act::Paste);
    }
}
