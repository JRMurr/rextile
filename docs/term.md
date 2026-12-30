# rextile-term

`rextile-term` is rextile's own terminal, which will one day replace Ghostty. It shows every
type of pane, ligatures and pictures included, and the questions Rex's actions ask. The Nix modules
use it by default:

```nix
services.rextile.term = {
  enable = true; # `false` for Ghostty
  font = "Fira Code"; # as `fc-list : family` names it; by default the system's monospace font
  theme = "Nord"; # as Ghostty's `theme` takes it; by default the colors of your Ghostty config
};
```

Elsewhere, [install it](install.md#other-distros) and set `term` in the [config](config.md), with
options if you like: `term = "rextile-term --font 'Fira Code' --theme Nord"`.

## Keys and mouse

Its keys are Ghostty's:

| Key | Does |
| --- | --- |
| `Ctrl+Shift+C` | Copies the selected text |
| `Ctrl+Shift+V` | Pastes |
| `Shift+Insert` | Pastes the text selected last |
| `Shift+PageUp` / `Shift+PageDown` | Scrolls a page |
| `Shift+Home` / `Shift+End` | Scrolls to the top or bottom |
| `Ctrl++` / `Ctrl+-` | Makes the font bigger or smaller, in this window only |
| `Ctrl+0` | Puts the font back to its usual size |
| `Ctrl+Shift+F` | Finds text, scrollback included |

While finding text:

| Key | Does |
| --- | --- |
| `Enter` or `Up` | Goes to the next older match |
| `Shift+Enter` or `Down` | Goes to the next newer match |
| `Escape` | Ends the search |

With the mouse:

| Mouse | Does |
| --- | --- |
| Middle click | Pastes the text selected last |
| `Ctrl` + click | Opens a link |
| `Shift` + drag | Selects text in a program that takes the mouse |
| `Ctrl+Shift` + click | Opens a link in a program that takes the mouse |

Links go the way of `rex open`, so another machine's `localhost` pages work.

A paste that could run at once, such as several lines in a program that doesn't expect pastes, waits
for `Enter`; `Escape` cancels it.

Pasting an image puts it on the pane's machine and types its path, which is how Claude Code there
takes one. Files dropped on a pane go the same way; pasting files copied in a file manager does the
same. Rex's file browser copies them to its folder. Any other block that takes files, such as Rex's
viewer or a plugin's, is given them, and those of another machine are sent, up to 100 MiB each.

## Copy mode

`rextile copy-mode` starts it in the focused pane; [bind a key](keys.md) to it. The pane then shows
its text as it was, scrollback included, until you copy or leave. Output isn't lost: it shows
afterwards.

The keys are those of Rex's own app:

| Key | Does |
| --- | --- |
| `h` `j` `k` `l`, arrows | Moves by a character or row |
| `w` `b` `e`, `W` `B` `E` | Moves by a word, or by what is between blanks |
| `0` `^` `$`, `Home` `End` | Goes to the line's start, first character or end |
| `H` `M` `L` | Goes to the top, middle or bottom of the screen |
| `g` `G` | Goes to the start or end of the scrollback |
| `Ctrl+U` / `Ctrl+D` | Moves half a page |
| `Ctrl+B` / `Ctrl+F`, `PageUp` / `PageDown` | Moves a page |
| `Ctrl+Y` / `Ctrl+E` | Scrolls a row |
| `{` `}` | Goes to the blank line before or after |
| `%` | Goes to the matching bracket |
| `f` `F` `t` `T`, then a character | Goes to it in the line, or right before it |
| `;` `,` | Repeats that, or goes back |
| `/` `?`, then text and `Enter` | Searches down or up |
| `n` `N` | Repeats that, or goes back |
| `1` to `9` | Begins a count for the next move |
| `v` `V` `Ctrl+V` | Selects characters, lines or a block; again to stop |
| `Shift` + arrows, `Home`, `End`, `PageUp`, `PageDown` | Moves and selects |
| `Alt+Shift+Left` / `Alt+Shift+Right` | Selects by a word |
| `o` | Goes to the selection's other end |
| `y`, `Enter`, `Ctrl+Shift+C` | Copies the selection and leaves |
| `D` | Copies to the end of the line and leaves |
| `Escape`, `q` | Leaves |

A line that wraps counts as one, except for `j` and `k`. What the mouse selects, the keys go on
from.

For scripts, `rextile copy-mode` also takes the name of one of Rex's `pane.copy_mode` actions and
its arguments: `rextile copy-mode move '{"to": "history_top"}'`.

## Themes and Ghostty's config

It runs without Ghostty, but takes its themes: the built-in ones if Ghostty is installed, those
in `~/.config/ghostty/themes`, a file's path, or `light:one,dark:another` to follow the desktop. Rex is told the colors, for programs that ask. A
changed config shows in new windows.

From your Ghostty config it also takes `cursor-style-blink`, the `title` and `system` of
`bell-features`, and `keybind`, for these actions: `copy_to_clipboard`, `paste_from_clipboard`,
`paste_from_selection`, `scroll_page_up`, `scroll_page_down`, `scroll_to_top`, `scroll_to_bottom`,
`start_search`, `increase_font_size`, `decrease_font_size`, `reset_font_size`, `text`, `csi`, `esc`,
`ignore` and `unbind`. Key sequences, key tables and prefixes such as `global:` don't work.

## One process

One process draws all its windows, which saves memory. If it crashes, they all close and open again;
the panes run on in Rex meanwhile. After an update of `rextile-term` they do the same, once the
daemon restarts, which the home-manager module sees to.

## Files of other machines

To drag files out of another machine's folders, install [`rextile-mount`](mount.md).
