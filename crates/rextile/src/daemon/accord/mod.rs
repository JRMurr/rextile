//! What the windows, Rex and the user agree on: the focus, the zoom and the layout of each tab.
//! Either side changes them at any time, and tells of it late or not at all.
//!
//! For each, it knows what both sides last agreed on, what Rex told since, and what Rex was sent
//! and is yet to answer. What the user did applies at once, and isn't undone by older news from
//! Rex: that is followed only where the user has changed nothing since.
//!
//! Pure: the daemon tells it what happened, and does what it says.

mod focus;
mod landing;
mod layout;
mod unanswered;
mod view;
mod zoom;

pub(super) use focus::{Focusing, Follow};
pub(super) use landing::Land;
pub(super) use layout::{Lay, Trees};
pub(super) use unanswered::{Answered, Ask, Change};
pub(super) use view::{View, Zooms};
pub(super) use zoom::Zooming;

use std::collections::BTreeMap;

use focus::Focus;
use layout::Laid;
use unanswered::Unanswered;
use zoom::Zoomed;

#[derive(Default)]
pub(super) struct Accord {
    unanswered: Unanswered,
    focus: Focus,
    zoomed: Zoomed,
    /// The block whose window the user drags now.
    pub(super) dragged: Option<String>,
    /// By workspace.
    laid_out: BTreeMap<String, Laid>,
    /// The user changed a layout while the windows couldn't be compared with Rex.
    compare_later: bool,
}

impl Accord {
    /// The blocks whose window is to stay where it is: the user drags it, or dropped it where Rex
    /// is yet to have it.
    pub(super) fn staying(&self) -> Vec<String> {
        let dragged = self.dragged.iter();
        dragged.chain(self.unanswered.dropped()).cloned().collect()
    }
}

#[cfg(test)]
mod tests;
