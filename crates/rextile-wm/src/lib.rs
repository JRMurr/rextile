//! Rex sessions as windows, and the window managers that lay them out.

pub mod changes;
pub mod hypr;
pub mod model;
pub mod sway;
#[cfg(any(test, feature = "testing"))]
pub mod testing;
pub mod title;
pub mod wm;
