//! The local terminal the pane draws in.

use std::io::Write;

use anyhow::Result;

/// Puts back what a remote program may have left set: main screen, plain style, visible cursor,
/// no mouse reporting, no bracketed paste, normal cursor and keypad keys, no Kitty keyboard flags,
/// no drags.
const RESTORE: &[u8] = b"\x1b[?1049l\x1b[0m\x1b[?25h\x1b[?1000l\x1b[?1002l\x1b[?1003l\x1b[?1006l\
\x1b[?2004l\x1b[?1l\x1b>\x1b[<8u\x1b]72;t=o:x=2\x1b\\\x1b]72;t=A\x1b\\\r\n";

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

/// The width and height of a cell in pixels, if the terminal tells.
pub fn cell() -> Option<(u32, u32)> {
    let size = crossterm::terminal::window_size().ok()?;
    let cell = (
        size.width.checked_div(size.columns)?,
        size.height.checked_div(size.rows)?,
    );
    (cell.0 > 0 && cell.1 > 0).then(|| (cell.0.into(), cell.1.into()))
}
