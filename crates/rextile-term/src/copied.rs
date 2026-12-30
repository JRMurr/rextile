//! What gpui doesn't see on Wayland: files copied in a file manager, and text selected while the
//! pointer is elsewhere.

use std::{io::Read, path::PathBuf};

use anyhow::Result;
use rextile_pane::drag;
use wl_clipboard_rs::paste::{ClipboardType, MimeType, Seat, get_contents, get_mime_types};

const FILE_LIST: &str = "text/uri-list";

/// Whether the clipboard has files, or perhaps other links. Only asks the compositor.
pub fn is_there() -> bool {
    // Fails on an empty clipboard, and where the compositor tells no one of it.
    get_mime_types(ClipboardType::Regular, Seat::Unspecified)
        .is_ok_and(|types| types.contains(FILE_LIST))
}

/// Waits for the app they were copied in.
pub fn files() -> Result<Vec<PathBuf>> {
    let list = MimeType::Specific(FILE_LIST);
    let (mut sent, _) = get_contents(ClipboardType::Regular, Seat::Unspecified, list)?;
    let mut text = String::new();
    sent.read_to_string(&mut text)?;
    Ok(listed(&text))
}

/// The text selected last. Waits for the app it is in, which may be this one: not for the main
/// thread. Fails where the compositor tells no one of it.
pub fn selection() -> Result<String> {
    let (mut sent, _) = get_contents(ClipboardType::Primary, Seat::Unspecified, MimeType::Text)?;
    let mut text = String::new();
    sent.read_to_string(&mut text)?;
    // As gpui does.
    Ok(text.replace("\r\n", "\n"))
}

/// Those of this machine.
fn listed(list: &str) -> Vec<PathBuf> {
    // Comments and other links have no path.
    list.lines().filter_map(drag::path).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links_and_comments_are_no_files() {
        let list =
            "# copied\r\nfile:///home/ann/a%20b.txt\r\nhttps://rex.example/\r\nfile:///tmp/c\r\n";
        assert_eq!(
            listed(list),
            [PathBuf::from("/home/ann/a b.txt"), "/tmp/c".into()]
        );
    }
}
