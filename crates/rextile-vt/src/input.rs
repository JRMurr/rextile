//! What is typed or pasted, as programs take it.

use anyhow::Result;
use ghostty_vt::paste;

/// `text` as a paste, for a program that asks for pastes to be marked.
pub fn marked(text: &str) -> Result<Vec<u8>> {
    let mut data = text.as_bytes().to_vec();
    let mut out = vec![0; data.len() + MARKS];
    let len = paste::encode(&mut data, true, &mut out)?;
    out.truncate(len);
    Ok(out)
}

/// The length of what goes around a paste.
const MARKS: usize = "\x1b[200~\x1b[201~".len();
