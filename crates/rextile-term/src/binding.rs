//! What the user's keys do, by the `keybind` lines of their Ghostty config.

use anyhow::{Context, Result, bail, ensure};
use gpui::{Keystroke, Modifiers};
use rextile_vt::theme::Setting;

use crate::keys::{Shortcut, shortcut};

const SETTING: &str = "keybind";
/// Drops every binding, Ghostty's own included.
const CLEAR: &str = "clear";
const ESCAPE: char = '\x1b';
/// Symbols that gpui gives without Shift, after the keys they are typed with on a US keyboard.
const SHIFTED: [&str; 21] = [
    "`~", "1!", "2@", "3#", "4$", "5%", "6^", "7&", "8*", "9(", "0)", "-_", "=+", "[{", "]}",
    "\\|", ";:", "'\"", ",<", ".>", "/?",
];

/// What a key does in place of going to the program.
#[derive(Clone, Debug, PartialEq)]
pub enum Does {
    Act(Shortcut),
    Type(String),
    Nothing,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Trigger {
    held: Modifiers,
    key: String,
}

#[derive(Debug, PartialEq)]
enum Usual {
    Kept,
    Dropped,
}

/// The user's keys over the usual ones.
#[derive(Debug)]
pub struct Bindings {
    usual: Usual,
    /// `None` for a key that goes to the program. Later ones win.
    set: Vec<(Trigger, Option<Does>)>,
}

impl Bindings {
    /// From Ghostty's settings, and what of them can't be done here.
    pub fn new(settings: &[Setting]) -> (Self, Vec<String>) {
        let mut bindings = Self {
            usual: Usual::Kept,
            set: Vec::new(),
        };
        let mut problems = Vec::new();
        for (_, value) in settings.iter().filter(|(key, _)| key == SETTING) {
            match value.as_str() {
                // Blank brings the usual ones back.
                "" => (bindings.usual, bindings.set) = (Usual::Kept, Vec::new()),
                CLEAR => (bindings.usual, bindings.set) = (Usual::Dropped, Vec::new()),
                _ => match parse(value).with_context(|| format!("{SETTING} = {value}")) {
                    Ok(binding) => bindings.set.push(binding),
                    Err(err) => problems.push(format!("{err:#}")),
                },
            }
        }
        (bindings, problems)
    }

    /// `None` if the key is the program's.
    pub fn find(&self, key: &Keystroke) -> Option<Does> {
        let set = self.set.iter().rfind(|(trigger, _)| trigger.is(key));
        match set {
            Some((_, does)) => does.clone(),
            None if self.usual == Usual::Kept => shortcut(key).map(Does::Act),
            None => None,
        }
    }
}

/// `trigger=action`. The key can be `=` itself.
fn parse(binding: &str) -> Result<(Trigger, Option<Does>)> {
    let splits = binding.match_indices('=');
    let parts = splits.map(|(at, _)| (&binding[..at], &binding[at + 1..]));
    let mut first = None;
    for (trigger, action) in parts {
        match Trigger::parse(trigger) {
            Ok(trigger) => return Ok((trigger, does(action)?)),
            Err(err) => first = first.or(Some(err)),
        }
    }
    Err(first.context("no action")?)
}

impl Trigger {
    fn parse(trigger: &str) -> Result<Self> {
        let (held, key) = split(trigger)?;
        Ok(Self::new(held, name(key)?))
    }

    /// `key` is gpui's name for what it types without Shift.
    pub fn new(mut held: Modifiers, mut key: String) -> Self {
        if held.shift && is_symbol(&key) {
            let typed = SHIFTED.iter().find(|pair| pair.starts_with(&key));
            if let Some(typed) = typed {
                key = typed[key.len()..].into();
            }
            held.shift = false;
        }
        Self { held, key }
    }

    pub fn is(&self, key: &Keystroke) -> bool {
        self.held == key.modifiers && self.key == key.key
    }
}

/// What is held, and the key as written.
pub fn split(trigger: &str) -> Result<(Modifiers, &str)> {
    // The key can be `+` itself.
    let (held, key) = match trigger.strip_suffix("++") {
        Some(held) => (Some(held), "+"),
        None if trigger == "+" => (None, trigger),
        None => trigger
            .rsplit_once('+')
            .map_or((None, trigger), |(held, key)| (Some(held), key)),
    };

    let mut modifiers = Modifiers::default();
    for held in held.iter().flat_map(|held| held.split('+')) {
        *match held {
            "shift" => &mut modifiers.shift,
            "ctrl" | "control" => &mut modifiers.control,
            "alt" | "opt" | "option" => &mut modifiers.alt,
            "super" | "cmd" | "command" => &mut modifiers.platform,
            _ => bail!("{held:?} is no modifier known here"),
        } = true;
    }
    Ok((modifiers, key))
}

fn is_symbol(key: &str) -> bool {
    key.chars().count() == 1 && key.to_lowercase() == key.to_uppercase()
}

/// gpui's name for a key that Ghostty calls `key`: a character, or as the W3C does, in snake case
/// or not.
pub fn name(key: &str) -> Result<String> {
    if key.chars().count() == 1 {
        return Ok(key.to_lowercase());
    }

    let plain = key.replace('_', "").to_lowercase();
    if let Some(one) = ["key", "digit"].iter().find_map(|w| plain.strip_prefix(w))
        && one.len() == 1
    {
        return Ok(one.into());
    }
    let is_function = |key: &str| {
        let number = key.strip_prefix('f').and_then(|n| n.parse::<u8>().ok());
        number.is_some_and(|n| (1..=25).contains(&n))
    };
    let name = match plain.as_str() {
        "up" | "arrowup" => "up",
        "down" | "arrowdown" => "down",
        "left" | "arrowleft" => "left",
        "right" | "arrowright" => "right",
        "enter" | "return" => "enter",
        "home" | "end" | "insert" | "delete" | "pageup" | "pagedown" | "escape" | "tab"
        | "space" | "backspace" | "copy" | "paste" => &plain,
        "backquote" | "graveaccent" => "`",
        "minus" => "-",
        "equal" => "=",
        "plus" => "+",
        "bracketleft" | "leftbracket" => "[",
        "bracketright" | "rightbracket" => "]",
        "backslash" => "\\",
        "semicolon" => ";",
        "quote" | "apostrophe" => "'",
        "comma" => ",",
        "period" => ".",
        "slash" => "/",
        key if is_function(key) => key,
        _ => bail!("{key:?} is no key known here"),
    };
    Ok(name.into())
}

/// `None` for a key to leave to the program.
fn does(action: &str) -> Result<Option<Does>> {
    let (action, with) = match action.split_once(':') {
        Some((action, with)) => (action, Some(with)),
        None => (action, None),
    };
    let points = || -> Result<f32> {
        let points: f32 = with.context("by how much?")?.parse()?;
        ensure!(points.is_finite(), "by how much?");
        Ok(points)
    };
    let text = || with.context("which text?");

    let shortcut = match action {
        "unbind" => return Ok(None),
        "ignore" => return Ok(Some(Does::Nothing)),
        "text" => return Ok(Some(Does::Type(unescaped(text()?)?))),
        "csi" => return Ok(Some(Does::Type(format!("{ESCAPE}[{}", text()?)))),
        "esc" => return Ok(Some(Does::Type(format!("{ESCAPE}{}", text()?)))),
        "copy_to_clipboard" => Shortcut::Copy,
        "paste_from_clipboard" => Shortcut::Paste,
        "paste_from_selection" => Shortcut::PasteSelection,
        "scroll_page_up" => Shortcut::PageUp,
        "scroll_page_down" => Shortcut::PageDown,
        "scroll_to_top" => Shortcut::Top,
        "scroll_to_bottom" => Shortcut::Bottom,
        "start_search" => Shortcut::Find,
        "increase_font_size" => Shortcut::Resize(points()?),
        "decrease_font_size" => Shortcut::Resize(-points()?),
        "reset_font_size" => Shortcut::UsualSize,
        _ => bail!("{action} can't be done here"),
    };
    Ok(Some(Does::Act(shortcut)))
}

/// Text with Zig's escapes, as Ghostty takes it.
fn unescaped(text: &str) -> Result<String> {
    let mut bytes = Vec::new();
    let mut rest = text;
    while let Some((before, after)) = rest.split_once('\\') {
        bytes.extend(before.as_bytes());
        let kind = after.chars().next().context("a lone \\")?;
        rest = &after[kind.len_utf8()..];
        match kind {
            'n' => bytes.push(b'\n'),
            'r' => bytes.push(b'\r'),
            't' => bytes.push(b'\t'),
            '\\' | '\'' | '"' => bytes.push(kind as u8),
            'x' => {
                let (digits, after) = rest.split_at_checked(2).context("\\x takes two digits")?;
                bytes.push(u8::from_str_radix(digits, 16)?);
                rest = after;
            }
            'u' => {
                let inside = rest.strip_prefix('{').and_then(|rest| rest.split_once('}'));
                let (digits, after) = inside.context("\\u takes digits in braces")?;
                let char = char::from_u32(u32::from_str_radix(digits, 16)?);
                let char = char.context("no such character")?;
                bytes.extend(char.encode_utf8(&mut [0; 4]).as_bytes());
                rest = after;
            }
            _ => bail!("unknown escape \\{kind}"),
        }
    }
    bytes.extend(rest.as_bytes());
    Ok(String::from_utf8(bytes)?)
}

#[cfg(test)]
mod tests {
    use hegel::generators::text;
    use rextile_vt::theme::settings;

    use super::*;

    /// What a key, as gpui writes it, does with these `keybind`s.
    fn pressed(config: &str, key: &'static str) -> Option<Does> {
        let (bindings, problems) = Bindings::new(&settings(config));
        assert_eq!(problems, [""; 0]);
        bindings.find(&Keystroke::parse(key).unwrap())
    }

    fn act(shortcut: Shortcut) -> Option<Does> {
        Some(Does::Act(shortcut))
    }

    #[test]
    fn keys_go_by_ghostty_s_names() {
        for (trigger, key) in [
            ("ctrl+y", "ctrl-y"),
            ("control+shift+Y", "ctrl-shift-y"),
            ("alt+super+KeyA", "alt-cmd-a"),
            ("ctrl+digit_1", "ctrl-1"),
            ("shift+arrow_up", "shift-up"),
            ("ctrl+PageUp", "ctrl-pageup"),
            ("f5", "f5"),
            ("ctrl+equal", "ctrl-="),
            ("ctrl+=", "ctrl-="),
            ("ctrl++", "ctrl-+"),
            // gpui gives the symbol, and no Shift.
            ("ctrl+shift+comma", "ctrl-<"),
            ("ctrl+shift+plus", "ctrl-+"),
        ] {
            let config = format!("keybind = {trigger}=scroll_to_top");
            assert_eq!(pressed(&config, key), act(Shortcut::Top), "{trigger}");
        }
    }

    #[test]
    fn the_user_s_keys_go_over_the_usual_ones() {
        assert_eq!(pressed("", "ctrl-shift-c"), act(Shortcut::Copy));
        let config = "keybind = ctrl+shift+c=ignore\nkeybind = ctrl+shift+v=unbind";
        assert_eq!(pressed(config, "ctrl-shift-c"), Some(Does::Nothing));
        assert_eq!(pressed(config, "ctrl-shift-v"), None);
        assert_eq!(pressed(config, "ctrl-shift-f"), act(Shortcut::Find));

        let again = format!("{config}\nkeybind = ctrl+shift+v=start_search");
        assert_eq!(pressed(&again, "ctrl-shift-v"), act(Shortcut::Find));
        let back = format!("{config}\nkeybind =");
        assert_eq!(pressed(&back, "ctrl-shift-c"), act(Shortcut::Copy));
    }

    #[test]
    fn clear_drops_the_usual_keys() {
        let config = "keybind = clear\nkeybind = ctrl+y=copy_to_clipboard";
        assert_eq!(pressed(config, "ctrl-shift-c"), None);
        assert_eq!(pressed(config, "ctrl-y"), act(Shortcut::Copy));
    }

    #[test]
    fn actions_can_say_how_much_and_what() {
        let done = |action| pressed(&format!("keybind = f5={action}"), "f5");
        assert_eq!(done("increase_font_size:2.5"), act(Shortcut::Resize(2.5)));
        assert_eq!(done("decrease_font_size:1"), act(Shortcut::Resize(-1.)));
        assert_eq!(done("copy_to_clipboard:mixed"), act(Shortcut::Copy));
        assert_eq!(done("csi:17~"), Some(Does::Type("\x1b[17~".into())));
        assert_eq!(done("esc:b"), Some(Does::Type("\x1bb".into())));
        let text = r"text:a=b:\x1b\r\\\u{e9}";
        assert_eq!(done(text), Some(Does::Type("a=b:\x1b\r\\é".into())));
    }

    #[test]
    fn what_can_t_be_done_is_told_and_leaves_the_rest() {
        let config = "keybind = ctrl+a>n=new_tab\nkeybind = global:f1=ignore\n\
            keybind = f2=new_tab\nkeybind = f3\nkeybind = f4=text:\\q\nkeybind = f5=ignore";
        let (bindings, problems) = Bindings::new(&settings(config));
        assert_eq!(problems.len(), 5, "{problems:?}");
        let key = |key| bindings.find(&Keystroke::parse(key).unwrap());
        assert_eq!((key("f2"), key("f5")), (None, Some(Does::Nothing)));
    }

    /// Whatever a config has, reading it doesn't fail.
    #[hegel::test]
    fn any_binding_reads(tc: hegel::TestCase) {
        let action = if tc.draw(hegel::generators::booleans()) {
            "f1=text:\\"
        } else {
            ""
        };
        let value = format!("{action}{}", tc.draw(text()));
        Bindings::new(&[(SETTING.into(), value)]);
    }
}
