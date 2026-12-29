//! Rex's key bindings, for the keys that follow a leader key.

use gpui::{Keystroke, Modifiers};
use rextile_pane::leader::{Binding, Chosen};
use serde_json::{Value, json};
use tokio::sync::oneshot;

use crate::binding::{Trigger, name, split};

const LABEL: &str = "Rex key";
const ESCAPE: &str = "escape";
/// Rex's name for it.
const ESC: &str = "esc";
/// What Rex calls keys whose name here isn't their name there.
const CODES: [(&str, &str); 17] = [
    ("`", "backquote"),
    ("-", "minus"),
    ("=", "equal"),
    ("[", "bracket_left"),
    ("]", "bracket_right"),
    ("\\", "backslash"),
    (";", "semicolon"),
    ("'", "quote"),
    (",", "comma"),
    (".", "period"),
    ("/", "slash"),
    ("up", "arrow_up"),
    ("down", "arrow_down"),
    ("left", "arrow_left"),
    ("right", "arrow_right"),
    ("pageup", "page_up"),
    ("pagedown", "page_down"),
];

/// The window takes the next keys for Rex's bindings.
pub struct Leader {
    keys: Keys,
    /// Dropped to cancel.
    choose: oneshot::Sender<Chosen>,
}

/// What is left to do after a key.
#[derive(Debug, PartialEq)]
enum Next {
    Wait,
    Run(Chosen),
    Cancel,
}

/// The bindings that the keys pressed so far leave, in the order to try them.
struct Keys {
    left: Vec<Bound>,
    pressed: usize,
}

struct Bound {
    triggers: Vec<Trigger>,
    binding: Binding,
}

impl Leader {
    pub fn new(bindings: Vec<Binding>) -> (Self, oneshot::Receiver<Chosen>) {
        let (choose, chosen) = oneshot::channel();
        let keys = Keys::new(bindings);
        (Self { keys, choose }, chosen)
    }

    /// Give it back if it takes another key.
    pub fn press(mut self, key: &Keystroke) -> Option<Self> {
        match self.keys.press(key) {
            Next::Wait => Some(self),
            Next::Run(chosen) => {
                // Fails if it was ended meanwhile.
                let _ = self.choose.send(chosen);
                None
            }
            Next::Cancel => None,
        }
    }

    /// Whether nobody waits for what is chosen anymore.
    pub fn has_ended(&self) -> bool {
        self.choose.is_closed()
    }

    pub fn label(&self) -> String {
        let pressed = self.keys.spelled().join(" ");
        format!("{LABEL}: {pressed}▏")
    }
}

impl Keys {
    /// Those with a key not known here are left out.
    fn new(bindings: Vec<Binding>) -> Self {
        let bound = |binding: Binding| {
            let triggers = binding.keys.iter().map(|key| trigger(key));
            Some(Bound {
                triggers: triggers.collect::<Option<_>>()?,
                binding,
            })
        };
        Self {
            left: bindings.into_iter().filter_map(bound).collect(),
            pressed: 0,
        }
    }

    fn press(&mut self, key: &Keystroke) -> Next {
        if key.key == ESCAPE && !key.modifiers.modified() {
            return Next::Cancel;
        }
        let at = self.pressed;
        self.left
            .retain(|bound| bound.triggers.get(at).is_some_and(|t| t.is(key)));
        self.pressed += 1;

        // It hides those after it that go on.
        let Some(first) = self.left.first() else {
            return Next::Cancel;
        };
        let binding = &first.binding;
        let Some((last, before)) = binding.keys.split_last() else {
            return Next::Cancel;
        };
        if before.len() > at {
            return Next::Wait;
        }
        Next::Run(Chosen {
            action: binding.action.clone(),
            args: binding.args.clone(),
            key: event(last, key),
            prefix: before.to_vec(),
        })
    }

    /// The keys pressed so far, as Rex writes them.
    fn spelled(&self) -> &[String] {
        let first = self.left.first();
        first.map_or(&[], |bound| &bound.binding.keys[..self.pressed])
    }
}

/// The key that Rex writes so. A place on the keyboard, such as `[KeyD]`, is taken for what a US
/// one has there: gpui doesn't tell places.
fn trigger(key: &str) -> Option<Trigger> {
    let (held, name) = parts(key)?;
    Some(Trigger::new(held, name))
}

/// The modifiers and the key's name here.
fn parts(key: &str) -> Option<(Modifiers, String)> {
    let (held, key) = split(key).ok()?;
    let place = key.strip_prefix('[').and_then(|key| key.strip_suffix(']'));
    let key = match place.unwrap_or(key) {
        ESC => ESCAPE,
        key => key,
    };
    Some((held, name(key).ok()?))
}

/// The key bound as `bound`, for `client.key`. By that and not by what was typed, so that Rex
/// finds the binding again.
fn event(bound: &str, typed: &Keystroke) -> Value {
    let (held, name) = parts(bound).unwrap_or_default();
    let mods = [
        (held.shift, "shift"),
        (held.control, "ctrl"),
        (held.alt, "alt"),
        (held.platform, "super"),
    ];
    let mods: Vec<&str> = mods.iter().filter(|m| m.0).map(|m| m.1).collect();
    let text = typed.key_char.clone().unwrap_or_default();
    let consumed = if held.shift && !text.is_empty() {
        "shift"
    } else {
        ""
    };
    json!({
        "key": code(&name),
        "mods": mods.join("+"),
        "consumed_mods": consumed,
        "text": text,
        "unshifted_codepoint": codepoint(&name),
        "composing": false,
        "action": "press",
    })
}

fn code(name: &str) -> String {
    let mut chars = name.chars();
    match (chars.next(), chars.next()) {
        (Some('a'..='z'), None) => return format!("key_{name}"),
        (Some('0'..='9'), None) => return format!("digit_{name}"),
        _ => {}
    }
    match CODES.iter().find(|(here, _)| *here == name) {
        Some((_, there)) => (*there).into(),
        None if name.is_ascii() && name.len() > 1 => name.into(),
        None => "unidentified".into(),
    }
}

/// Of the character the key is named for, or 0.
fn codepoint(name: &str) -> u32 {
    let mut chars = name.chars();
    match (chars.next(), chars.next()) {
        (Some(char), None) => char.into(),
        _ if name == "space" => ' '.into(),
        _ => 0,
    }
}

#[cfg(test)]
mod tests {
    use hegel::generators::{booleans, integers, sampled_from, vecs};

    use super::*;

    fn bind(keys: &[&str], action: &str) -> Binding {
        Binding {
            keys: keys.iter().map(|key| (*key).into()).collect(),
            action: action.into(),
            args: Value::Null,
            mode: None,
        }
    }

    fn typed(key: &'static str) -> Keystroke {
        Keystroke::parse(key).unwrap()
    }

    /// Whether a key, as gpui writes it, runs what is bound to `bound`.
    fn runs(bound: &str, key: &'static str) -> bool {
        let mut keys = Keys::new(vec![bind(&[bound], "zoom")]);
        matches!(keys.press(&typed(key)), Next::Run(_))
    }

    #[test]
    fn keys_go_by_rex_s_names() {
        for (bound, key) in [
            ("cmd+t", "cmd-t"),
            ("shift+cmd+d", "cmd-shift-d"),
            ("ctrl+alt+left", "ctrl-alt-left"),
            ("pageup", "pageup"),
            ("ctrl+[", "ctrl-["),
            ("ctrl+esc", "ctrl-escape"),
            ("ctrl+[KeyD]", "ctrl-d"),
            ("ctrl+[ArrowLeft]", "ctrl-left"),
            ("ctrl+[Backquote]", "ctrl-`"),
            // gpui gives the sign, and no Shift.
            ("shift+5", "%"),
            ("cmd+shift+=", "cmd-+"),
            ("ctrl+shift+'", "ctrl-\""),
            ("ctrl+shift+[Slash]", "ctrl-?"),
            // Where a keyboard has it without.
            ("ctrl++", "ctrl-+"),
        ] {
            assert!(runs(bound, key), "{bound}");
        }
        assert!(!runs("cmd+t", "t"));
        assert!(!runs("t", "cmd-t"));
        assert!(!runs("5", "%"));
        // Not known here.
        assert!(!runs("ctrl+[Numpad1]", "ctrl-1"));
    }

    #[test]
    fn escape_cancels_though_bound() {
        assert!(!runs("esc", "escape"));
        let mut keys = Keys::new(vec![bind(&["ctrl+b", "esc"], "zoom")]);
        assert_eq!(keys.press(&typed("ctrl-b")), Next::Wait);
        assert_eq!(keys.press(&typed("escape")), Next::Cancel);
    }

    #[test]
    fn a_sequence_tells_its_keys() {
        let mut keys = Keys::new(vec![bind(&["ctrl+b", "shift+5"], "split")]);
        assert_eq!(keys.press(&typed("ctrl-b")), Next::Wait);
        assert_eq!(keys.spelled(), ["ctrl+b"]);
        let mut percent = typed("%");
        percent.key_char = Some("%".into());
        let Next::Run(chosen) = keys.press(&percent) else {
            panic!("it is bound");
        };
        assert_eq!(chosen.prefix, ["ctrl+b"]);
        let key = json!({
            "key": "digit_5", "mods": "shift", "consumed_mods": "shift", "text": "%",
            "unshifted_codepoint": u32::from('5'), "composing": false, "action": "press",
        });
        assert_eq!(chosen.key, key);
    }

    #[test]
    fn a_window_s_choice_is_told_once() {
        let (leader, mut chosen) = Leader::new(vec![bind(&["u"], "zoom")]);
        assert!(!leader.has_ended());
        assert!(leader.press(&typed("u")).is_none());
        assert_eq!(chosen.try_recv().unwrap().action, "zoom");

        let (leader, chosen) = Leader::new(Vec::new());
        drop(chosen);
        assert!(leader.has_ended());
    }

    /// At each key, the first binding that goes with all pressed so far decides.
    #[hegel::test]
    fn the_first_binding_decides(tc: hegel::TestCase) {
        const KEYS: [&str; 3] = ["a", "b", "c"];
        let key = || sampled_from(KEYS.to_vec());
        let bound: Vec<Vec<&str>> = tc.draw(vecs(vecs(key()).min_size(1).max_size(3)).max_size(6));
        let named = bound.iter().enumerate();
        let bindings = named.map(|(n, keys)| bind(keys, &n.to_string()));
        let mut keys = Keys::new(bindings.collect());

        let pressed: Vec<&'static str> = tc.draw(vecs(key()).min_size(1).max_size(4));
        for count in 1..=pressed.len() {
            let so_far = &pressed[..count];
            let first = bound.iter().position(|keys| keys.starts_with(so_far));
            let next = keys.press(&typed(so_far[count - 1]));
            match (first, next) {
                (None, Next::Cancel) => return,
                (Some(n), Next::Run(chosen)) if bound[n].len() == count => {
                    assert_eq!(chosen.action, n.to_string());
                    assert_eq!(chosen.prefix, so_far[..count - 1]);
                    return;
                }
                (Some(n), Next::Wait) if bound[n].len() > count => {
                    assert_eq!(keys.spelled(), so_far);
                }
                (first, next) => panic!("{first:?} of {bound:?}, but {next:?}"),
            }
        }
    }

    /// What a US keyboard types with some keys held runs what Rex has bound to them, by the
    /// character or the place, and Rex is told the same key.
    #[hegel::test]
    fn what_is_typed_is_what_is_bound(tc: hegel::TestCase) {
        const PLACES: [(char, char, &str); 6] = [
            ('d', 'd', "KeyD"),
            ('5', '%', "Digit5"),
            ('=', '+', "Equal"),
            ('[', '{', "BracketLeft"),
            ('\'', '"', "Quote"),
            (',', '<', "Comma"),
        ];
        let (plain, shifted, place) = tc.draw(sampled_from(PLACES.to_vec()));
        let held = Modifiers {
            control: tc.draw(booleans()),
            alt: tc.draw(booleans()),
            platform: tc.draw(booleans()),
            shift: tc.draw(booleans()),
            function: false,
        };
        let names = [
            (held.control, "ctrl+"),
            (held.alt, "alt+"),
            (held.shift, "shift+"),
            (held.platform, "cmd+"),
        ];
        let turned = tc.draw(integers::<usize>().max_value(3));
        let names = names.iter().cycle().skip(turned).take(4);
        let held_names: String = names.filter(|n| n.0).map(|n| n.1).collect();
        let bound = match tc.draw(booleans()) {
            true => format!("{held_names}{plain}"),
            false => format!("{held_names}[{place}]"),
        };

        let sign = held.shift && plain != shifted;
        let key = Keystroke {
            modifiers: Modifiers {
                shift: held.shift && !sign,
                ..held
            },
            key: if sign { shifted } else { plain }.into(),
            key_char: None,
        };
        let mut keys = Keys::new(vec![bind(&[&bound], "zoom")]);
        let Next::Run(chosen) = keys.press(&key) else {
            panic!("{bound} doesn't take {key:?}");
        };
        assert_eq!(chosen.key["unshifted_codepoint"], u32::from(plain));
        let shift = chosen.key["mods"].as_str().unwrap().contains("shift");
        assert_eq!(shift, held.shift);
    }
}
