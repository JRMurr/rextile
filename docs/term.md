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
takes one. Files dropped on a pane go the same way, and those dropped on Rex's file browser are
copied to its folder; pasting files copied in a file manager does the same.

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
the panes run on in Rex meanwhile. After an update, new windows get a new process.

## Files of other machines

To drag files out of another machine's folders, install [`rextile-mount`](mount.md).
