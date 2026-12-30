# Config

`~/.config/rextile/config.toml`. Only `server` is required, and `--server` or `REX_SERVER` can set
it instead. The Nix modules write this file from `settings` and `term`.

| Setting | Type | Default | What it is |
| --- | --- | --- | --- |
| `server` | string | none | Your Rex server's [address](install.md) |
| `term` | string | `rextile-term` | The [`rextile-term`](term.md) command that opens panes, options and all; other terminals don't work |
| `menu` | string | `rofi -dmenu -i -p "$REXTILE_PROMPT"` | A dmenu-style picker, run through `sh -c`; its prompt is in `$REXTILE_PROMPT` |
| `rex` | string | `rex` | The `rex` command, which forwards ports and copies files for `rex open` |
| `hook` | string | none | Run through `sh -c` at each [event](ipc.md#events): its JSON on stdin, its name in `$REXTILE_EVENT` |
| `spawn_timeout_secs` | whole number | `10` | How many seconds a window may take to open before it is tried again |
| `programs` | table of strings | none | [Your own program](#programs-for-a-type-of-pane) for a type of pane, run through `sh -c` |

For example:

```toml
#:schema https://jrmurr.github.io/rextile/config.schema.json
server = "unix:///run/user/<user id>/rex/server.sock"
term = "rextile-term --theme Nord"
hook = '~/.local/bin/rextile-hook'

# By the flavor `rex block types` lists.
[programs]
"com.superlogical.fs.browser" = 'foot --app-id "$REXTILE_CLASS" my-file-browser'
```

The `#:schema` line is optional. Editors that use [Taplo](https://taplo.tamasfe.dev/) complete and
check the settings with it.

The daemon reads this file when it starts, and `rextile menu` uses the running daemon's `menu`.

## Programs for a type of pane

A program's window must take `$REXTILE_CLASS` as its Wayland app ID: that is how rextile places it.
`$REX_SERVER`, `$REX_SESSION` and `$REX_BLOCK` name its pane, so `rex` commands act on it and
`rextile pane "$REX_SESSION" "$REX_BLOCK"` draws it. On a host with several addresses,
`$REX_SERVER` is the first.

Quitting a program leaves its pane in Rex; it runs again when the tab is next shown. To close the
pane as well, end with `rex block close "$REX_BLOCK"`.

For example, Rex's file browser in [kitty](https://sw.kovidgoyal.net/kitty/), which can also drag
files in and out of it:

```toml
[programs]
"com.superlogical.fs.browser" = 'kitty --class "$REXTILE_CLASS" rextile pane "$REX_SESSION" "$REX_BLOCK"'
```
