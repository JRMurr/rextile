//! A pane's first paint: Rex's Ghostty snapshot turned into VT for the local terminal.

mod images;

use std::io::Read;

use anyhow::{Context, Result};
use ghostty_vt::{
    Error, Terminal,
    fmt::{Format, Formatter, FormatterOptions},
    screen::{CellContentTag, Screen},
    snapshot::{self, Decoder},
    style::RgbColor,
    terminal::{Mode, ModeKind, Options, Point, PointCoordinate},
};

const ENTER_ALT_SCREEN: &[u8] = b"\x1b[?1049h";
const LEAVE_ALT_SCREEN: &[u8] = b"\x1b[?1049l";
const SAVE_CURSOR: &[u8] = b"\x1b7";

const DEFAULT_BACKGROUND: &str = "\x1b[49m";

/// Modes that change how cells print, and the value each keeps while the cells are painted.
const CELL_MODES: &[(Mode, bool)] = &[(Mode::WRAPAROUND, true), (Mode::INSERT, false)];
const RESTORE_CURSOR: &[u8] = b"\x1b8";
/// Also puts the cursor at the top left of the scroll margins.
const ENTER_ORIGIN_MODE: &[u8] = b"\x1b[?6h";

const POP_KITTY_FLAGS: &[u8] = b"\x1b[<u";

/// Entries in Ghostty's Kitty keyboard flags stack; pushes past it wrap around.
const KITTY_STACK_LEN: usize = 8;

/// Blank every cell, scrollback included, so a paint carries state without content. Plain style
/// first, so erased cells take no background color.
const ERASE_ALL: &[u8] = b"\x1b[0m\x1b[2J\x1b[3J";

/// Defaults the formatter assumes before it writes what differs from them: plain style, no
/// protection, no open hyperlink, full-screen margins, ASCII in G0 to G3 with G0 invoked.
/// Full left and right margins need [`Mode::LEFT_RIGHT_MARGIN`], which this leaves set.
const RESET_ASSUMED_DEFAULTS: &[u8] =
    b"\x1b[0m\x1b[0\"q\x1b]8;;\x1b\\\x1b[r\x1b[?69h\x1b[s\x1b(B\x1b)B\x1b*B\x1b+B\x0f";

/// Modes that can be set and reset without side effects such as switching screens,
/// saving the cursor or resizing.
const PLAIN_MODES: &[Mode] = &[
    Mode::KAM,
    Mode::INSERT,
    Mode::SRM,
    Mode::LINEFEED,
    Mode::DECCKM,
    Mode::SLOW_SCROLL,
    Mode::REVERSE_COLORS,
    Mode::ORIGIN,
    Mode::WRAPAROUND,
    Mode::AUTOREPEAT,
    Mode::X10_MOUSE,
    Mode::CURSOR_BLINKING,
    Mode::CURSOR_VISIBLE,
    Mode::ENABLE_MODE3,
    Mode::REVERSE_WRAP,
    Mode::KEYPAD_KEYS,
    Mode::BACKARROW_KEY_MODE,
    Mode::LEFT_RIGHT_MARGIN,
    Mode::NORMAL_MOUSE,
    Mode::BUTTON_MOUSE,
    Mode::ANY_MOUSE,
    Mode::FOCUS_EVENT,
    Mode::UTF8_MOUSE,
    Mode::SGR_MOUSE,
    Mode::ALT_SCROLL,
    Mode::URXVT_MOUSE,
    Mode::SGR_PIXELS_MOUSE,
    Mode::NUMLOCK_KEYPAD,
    Mode::ALT_ESC_PREFIX,
    Mode::ALT_SENDS_ESC,
    Mode::REVERSE_WRAP_EXT,
    Mode::BRACKETED_PASTE,
    Mode::SYNC_OUTPUT,
    Mode::GRAPHEME_CLUSTER,
    Mode::COLOR_SCHEME_REPORT,
    Mode::VISIBILITY_REPORT,
    Mode::IN_BAND_RESIZE,
    Mode::PASTE_EVENTS,
];

/// A decoded snapshot and how many stream bytes it took.
pub struct Painted {
    /// VT that brings a blank terminal of the same size to the snapshot's state.
    pub vt: Vec<u8>,
    /// Bytes of the stream the snapshot occupied; live output follows.
    pub len: usize,
}

/// Decode the snapshot at the start of `stream` and render it as VT.
///
/// Besides what is on screen, a terminal holds state that output brings back later, and the paint
/// carries that too:
/// - A program on the alternate screen hides the primary one, which returns when it exits.
/// - Each screen's saved cursor (DECSC, and on entering the alternate screen), which DECRC and
///   leaving the alternate screen restore. Not the active screen's while its cursor waits to wrap
///   at the last column: the formatter saves and restores the cursor to recreate that. Nor in
///   origin mode with images on screen, which are placed the same way.
/// - Each screen's Kitty keyboard flags stack, which pops bring back, including the hidden
///   alternate screen's, which returns when it is entered again.
/// - The hidden alternate screen's background color, which entering it again erases with.
///
/// Not carried, for lack of a way to read or write them: per-cell protection (DECSCA), a pending
/// single shift, modes saved with XTSAVE, the character REP repeats, origin mode with the cursor
/// outside the scroll margins or waiting to wrap in them. A cursor waiting to wrap over a blank
/// cell loses the cell's background: the formatter recreates the wait by printing a space there
/// and erasing it. A broken soft wrap, such as a continuation erased or its head scrolled away by
/// a scroll region, or the last cell before the wrap emptied, comes out differently: rows are
/// written joined, for the local terminal to wrap again. A continuation that starts with erased cells loses them and
/// what follows on its row, which lands on the row before: the formatter writes erased cells as
/// cursor movement, which doesn't wrap. When that wrap scrolls, the new row's blank cells take the
/// background of the character that wrapped, which differs if it was recolored later. An image
/// whose top has scrolled off the screen is left out, as is one that isn't placed.
///
/// `None` while `stream` ends before the snapshot does.
pub fn paint(stream: &[u8]) -> Result<Option<Painted>> {
    let Some((terminal, len)) = decode(stream)? else {
        return Ok(None);
    };
    let mut painter = Painter {
        stream,
        vt: Vec::new(),
        last: None,
    };

    if terminal.active_screen()? == Screen::Primary {
        painter.vt.extend_from_slice(ENTER_ALT_SCREEN);
        painter.saved_cursor(ENTER_ALT_SCREEN)?;
        painter.kitty_stack(ENTER_ALT_SCREEN)?;
        painter.erase_background(ENTER_ALT_SCREEN)?;
        painter.vt.extend_from_slice(LEAVE_ALT_SCREEN);
        painter.screen(b"", terminal)?;
    } else {
        let primary = painter.whole(LEAVE_ALT_SCREEN)?;
        painter.screen(LEAVE_ALT_SCREEN, primary)?;
        painter.vt.extend_from_slice(ENTER_ALT_SCREEN);
        painter.screen(b"", terminal)?;
    }

    Ok(Some(Painted {
        vt: painter.vt,
        len,
    }))
}

/// Writes VT for successive terminal states, each over what the one before left behind.
struct Painter<'a> {
    stream: &'a [u8],
    vt: Vec<u8>,
    last: Option<Terminal>,
}

impl Painter<'_> {
    /// Paint the screen the snapshot shows after `output`, with its saved cursor and images.
    /// `shown` is the whole terminal then.
    fn screen(&mut self, output: &[u8], shown: Terminal) -> Result<()> {
        self.saved_cursor(output)?;
        self.state(shown)?;
        if let Some(shown) = &self.last {
            images::write(shown, &mut self.vt)?;
        }
        self.kitty_stack(output)
    }

    /// Save the cursor that DECRC restores on the screen the snapshot shows after `output`.
    fn saved_cursor(&mut self, output: &[u8]) -> Result<()> {
        let saved = [output, ERASE_ALL, RESTORE_CURSOR].concat();
        self.state(self.visible(&saved)?)?;
        self.vt.extend_from_slice(SAVE_CURSOR);
        Ok(())
    }

    /// Push the Kitty keyboard flags stack of the screen the snapshot shows after `output`,
    /// bottom first. The formatter writes only the top.
    fn kitty_stack(&mut self, output: &[u8]) -> Result<()> {
        let mut terminal = self.visible(output)?;
        let mut stack = Vec::with_capacity(KITTY_STACK_LEN);
        for _ in 0..KITTY_STACK_LEN {
            stack.push(terminal.kitty_keyboard_flags()?);
            terminal.vt_write(POP_KITTY_FLAGS);
        }

        if stack.iter().all(|flags| flags.is_empty()) {
            return Ok(());
        }

        for flags in stack.iter().rev() {
            self.vt
                .extend_from_slice(format!("\x1b[>{}u", flags.bits()).as_bytes());
        }
        Ok(())
    }

    /// Set the background color that the screen the snapshot shows after `output` erased with,
    /// as seen in its first cell.
    fn erase_background(&mut self, output: &[u8]) -> Result<()> {
        let terminal = self.visible(output)?;
        let cell = terminal
            .grid_ref(Point::Active(PointCoordinate { x: 0, y: 0 }))?
            .cell()?;
        let sgr = match cell.content_tag()? {
            CellContentTag::BgColorPalette => format!("\x1b[48;5;{}m", cell.bg_color_palette()?.0),
            CellContentTag::BgColorRgb => {
                let RgbColor { r, g, b } = cell.bg_color_rgb()?;
                format!("\x1b[48;2;{r};{g};{b}m")
            }
            CellContentTag::Codepoint | CellContentTag::CodepointGrapheme => {
                DEFAULT_BACKGROUND.to_string()
            }
        };
        self.vt.extend_from_slice(sgr.as_bytes());
        Ok(())
    }

    /// The snapshot's terminal after `output`.
    fn whole(&self, output: &[u8]) -> Result<Terminal> {
        let (mut terminal, _) = decode(self.stream)?.context("snapshot cut short")?;
        terminal.vt_write(output);
        Ok(terminal)
    }

    /// The same without scrollback and images, which take most of the time to decode.
    fn visible(&self, output: &[u8]) -> Result<Terminal> {
        let mut decoder = Decoder::from_slice(self.stream);
        decoder.ready().context("decoding snapshot")?;
        let mut terminal = decoder
            .into_terminal()
            .context("decoder kept no terminal")?;
        terminal.vt_write(output);
        Ok(terminal)
    }

    /// The formatter writes only state that differs from a blank terminal's, so first put back
    /// those defaults wherever the last state left something else.
    ///
    /// Modes are written here, not by the formatter, which would write them before the cells: with
    /// autowrap off the joined rows of a soft wrap would not wrap again, insert mode would shift
    /// them, and on the alternate screen its `?1049h` would save the cursor again.
    fn state(&mut self, mut terminal: Terminal) -> Result<()> {
        let blank;
        let from = match &self.last {
            Some(last) => last,
            None => {
                let size = Options {
                    cols: terminal.cols()?,
                    rows: terminal.rows()?,
                    ..Options::default()
                };
                blank = Terminal::new(size)?;
                &blank
            }
        };

        self.vt.extend_from_slice(RESET_ASSUMED_DEFAULTS);
        write_changed_modes(from, &terminal, &mut self.vt)?;
        format_vt(&terminal, &mut self.vt)?;
        for &(mode, painting) in CELL_MODES {
            let value = terminal.mode(mode)?;
            if value != painting {
                write_mode(mode, value, &mut self.vt);
            }
        }
        if counts_from_margins(&terminal)? {
            enter_origin_mode(&mut terminal, &mut self.vt)?;
        }

        self.last = Some(terminal);
        Ok(())
    }
}

/// Whether the formatter's cursor position, which counts from the screen's top left, would be
/// taken as one from the margins. While the cursor waits to wrap, the mode has to come first:
/// moving the cursor ends the wait.
fn counts_from_margins(terminal: &Terminal) -> Result<bool> {
    Ok(terminal.mode(Mode::ORIGIN)? && !terminal.is_cursor_pending_wrap()?)
}

/// Enter origin mode with the cursor where `terminal` has it.
fn enter_origin_mode(terminal: &mut Terminal, out: &mut Vec<u8>) -> Result<()> {
    let (x, y) = (terminal.cursor_x()?, terminal.cursor_y()?);
    // The margins can't be read, but the cursor goes to their top left.
    terminal.vt_write(ENTER_ORIGIN_MODE);
    let (left, top) = (terminal.cursor_x()?, terminal.cursor_y()?);
    // One outside the margins can't be reached.
    let (column, row) = (x.saturating_sub(left) + 1, y.saturating_sub(top) + 1);
    let back = format!("\x1b[{row};{column}H");
    terminal.vt_write(back.as_bytes());

    out.extend_from_slice(ENTER_ORIGIN_MODE);
    out.extend_from_slice(back.as_bytes());
    Ok(())
}

/// Set each mode that differs between `from`, after [`RESET_ASSUMED_DEFAULTS`], and `to` to its
/// value in `to`, except [`CELL_MODES`], which get the value they keep for painting cells, and
/// origin mode where it [has to wait](counts_from_margins).
fn write_changed_modes(from: &Terminal, to: &Terminal, out: &mut Vec<u8>) -> Result<()> {
    let origin_waits = counts_from_margins(to)?;
    for &mode in PLAIN_MODES {
        let painting = CELL_MODES.iter().find(|(cell_mode, _)| *cell_mode == mode);
        let value = match painting {
            Some(&(_, value)) => value,
            None if mode == Mode::ORIGIN && origin_waits => false,
            None => to.mode(mode)?,
        };
        let was = mode == Mode::LEFT_RIGHT_MARGIN || from.mode(mode)?;
        if was == value {
            continue;
        }

        write_mode(mode, value, out);
    }
    Ok(())
}

fn write_mode(mode: Mode, value: bool, out: &mut Vec<u8>) {
    let private = if matches!(mode.kind(), ModeKind::Dec) {
        "?"
    } else {
        ""
    };
    let action = if value { 'h' } else { 'l' };
    out.extend_from_slice(format!("\x1b[{private}{}{action}", mode.value()).as_bytes());
}

/// The snapshot of a terminal that nothing has been written to.
pub fn blank(columns: u16, rows: u16) -> Result<Vec<u8>> {
    let size = Options {
        cols: columns,
        rows,
        ..Options::default()
    };
    Ok(snapshot::encode(&Terminal::new(size)?)?.to_vec())
}

/// The snapshot at the start of `stream` and its length; `None` if `stream` ends before it does.
pub(crate) fn decode(stream: &[u8]) -> Result<Option<(Terminal, usize)>> {
    // The decoder calls a source that ends early as invalid as a damaged one, but reports one
    // that fails apart.
    let mut decoder = Decoder::new(Arriving(stream))?;
    match decoder.ready() {
        Err(Error::IoError) => return Ok(None),
        ready => ready.context("decoding snapshot")?,
    };
    loop {
        match decoder.next_page() {
            Ok(Some(_)) => {}
            Ok(None) => break,
            Err(Error::IoError) => return Ok(None),
            Err(err) => return Err(err).context("decoding snapshot history"),
        }
    }

    let len = decoder
        .source_offset()?
        .context("snapshot length unknown")?;
    let terminal = decoder
        .into_terminal()
        .context("decoder kept no terminal")?;
    Ok(Some((terminal, len)))
}

/// What has arrived of a stream: reading past it fails, as more may come.
struct Arriving<'a>(&'a [u8]);

impl Read for Arriving<'_> {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        if self.0.is_empty() && !buffer.is_empty() {
            return Err(std::io::ErrorKind::WouldBlock.into());
        }
        self.0.read(buffer)
    }
}

/// The active screen's cells and the state the formatter can write, but modes.
fn format_vt(terminal: &Terminal, out: &mut Vec<u8>) -> Result<()> {
    let opts = FormatterOptions::new()
        .with_format(Format::Vt)
        .with_cursor(true)
        .with_style(true)
        .with_kitty_keyboard(true)
        .with_unwrap(true)
        .with_scrolling_region(true)
        .with_tabstops(true)
        .with_charsets(true)
        .with_protection(true)
        .with_hyperlink(true)
        .with_keyboard(true)
        .with_palette(true)
        .with_pwd(true);
    Formatter::new(terminal, opts)?.format_to(out)?;
    Ok(())
}

#[cfg(test)]
mod tests;
