//! The local terminal that a prompt draws in.

use std::io::Write;

use anyhow::Result;

/// Back to the main screen, in plain style, with the cursor visible and pastes unmarked.
const RESTORE: &[u8] = b"\x1b[?1049l\x1b[0m\x1b[?25h\x1b[?2004l\r\n";

/// Raw mode for as long as this lives, including through a panic.
pub struct RawMode;

impl RawMode {
    pub fn enable() -> Result<Self> {
        crossterm::terminal::enable_raw_mode()?;

        let report = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            let _ = crossterm::terminal::disable_raw_mode();
            report(info);
        }));
        Ok(Self)
    }
}

impl Drop for RawMode {
    fn drop(&mut self) {
        let mut stdout = std::io::stdout();
        let _ = stdout.write_all(RESTORE);
        let _ = stdout.flush();
        let _ = crossterm::terminal::disable_raw_mode();
    }
}

/// Columns and rows.
pub fn size() -> Result<(u16, u16)> {
    Ok(crossterm::terminal::size()?)
}
