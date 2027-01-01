//! Placement by a Lua layout: `arrange.lua` places each window where its block sits in Rex's
//! split tree, and reports moves made in Hyprland as `custom>>rextile>>...` events.

use std::path::PathBuf;

use anyhow::{Context, Result};

use super::lua_string;
use crate::model::{Direction, Half, Intent, Tree, block_class, class_block};

/// The layout, loaded into Hyprland with `hyprctl eval`.
const SCRIPT: &str = include_str!("arrange.lua");
const SCRIPT_FILE: &str = "rextile-layout.lua";
const EVENT_PREFIX: &str = "rextile>>";
const MARK: &str = "mark";

/// Read a `custom` event's data; `None` if it isn't ours.
pub fn parse(data: &str) -> Option<Intent> {
    let words: Vec<&str> = data.strip_prefix(EVENT_PREFIX)?.split(' ').collect();
    let intent = match words[..] {
        ["swap", block, other] => Intent::Swap {
            block: class_block(block)?,
            other: class_block(other)?,
        },
        ["resize", direction, before, after, ratio] => Intent::Resize {
            direction: parse_direction(direction)?,
            before: class_block(before)?,
            after: class_block(after)?,
            ratio: ratio.parse().ok().filter(|r| *r > 0.0 && *r < 1.0)?,
        },
        ["move", block, anchor, direction, half] => Intent::Move {
            block: class_block(block)?,
            anchor: class_block(anchor)?,
            direction: parse_direction(direction)?,
            half: match half {
                "before" => Half::Before,
                "after" => Half::After,
                _ => return None,
            },
            ratio: None,
        },
        _ => return None,
    };
    Some(intent)
}

/// What a `custom` event of ours tells other than a change for Rex.
#[derive(Debug, PartialEq)]
pub enum Told {
    /// The user drags the window of this block.
    Held(String),
    /// Let go of it where Rex can't have it, or where it was.
    Dropped(String),
    /// Let go of its floating window.
    FloatDropped(String),
    /// A window of ours went to another workspace, and the user doesn't hold it.
    Moved(String),
    /// The daemon's own mark.
    Marked(u64),
}

/// The data of the event that a mark comes back as.
pub fn mark(mark: u64) -> String {
    format!("{EVENT_PREFIX}{MARK} {mark}")
}

pub fn told(data: &str) -> Option<Told> {
    let words: Vec<&str> = data.strip_prefix(EVENT_PREFIX)?.split(' ').collect();
    match words[..] {
        ["hold", class] => class_block(class).map(Told::Held),
        ["drop", class] => class_block(class).map(Told::Dropped),
        ["float", class] => class_block(class).map(Told::FloatDropped),
        ["moved", address] => Some(Told::Moved(address.into())),
        [MARK, mark] => mark.parse().ok().map(Told::Marked),
        _ => None,
    }
}

fn parse_direction(word: &str) -> Option<Direction> {
    match word {
        "horizontal" => Some(Direction::Horizontal),
        "vertical" => Some(Direction::Vertical),
        _ => None,
    }
}

/// Write the script for Hyprland to load. Gives the Lua that loads it.
pub fn install() -> Result<String> {
    let path = path()?;
    std::fs::write(&path, SCRIPT).with_context(|| format!("writing {}", path.display()))?;
    Ok(load(&path.to_string_lossy()))
}

/// Where the daemon writes the script for Hyprland to load.
fn path() -> Result<PathBuf> {
    let runtime = std::env::var_os("XDG_RUNTIME_DIR").context("XDG_RUNTIME_DIR is not set")?;
    Ok(PathBuf::from(runtime).join(SCRIPT_FILE))
}

/// Lua that loads the script from `path`.
fn load(path: &str) -> String {
    format!("dofile({})", lua_string(path))
}

/// Lua that gives `workspace` its tree, or forgets it.
pub fn set(workspace: &str, tree: Option<&Tree>) -> String {
    let tree = tree.map_or_else(|| "nil".to_string(), literal);
    format!("rextile.set({}, {tree})", lua_string(workspace))
}

/// The tree as a Lua table, its leaves the window classes of their blocks.
fn literal(tree: &Tree) -> String {
    match tree {
        Tree::Leaf(block) => lua_string(&block_class(block)),
        Tree::Split(split) => {
            let dir = match split.direction {
                Direction::Horizontal => "h",
                Direction::Vertical => "v",
            };
            format!(
                "{{ dir = \"{dir}\", ratio = {}, before = {}, after = {} }}",
                split.ratio,
                literal(&split.before),
                literal(&split.after)
            )
        }
    }
}

#[cfg(test)]
mod tests;
