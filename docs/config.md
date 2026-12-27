# Config

`~/.config/rextile/config.toml`. Only `server` is required, and `--server` or `REX_SERVER` can set
it instead. The Nix modules write this file from `settings`, `terminal` and `term`.

```toml
server = "unix:///run/user/<user id>/rex/server.sock"
term = "rextile-term"  # the command that opens panes, options and all; without it, `terminal` does
terminal = "ghostty"  # or a path to it; other terminals don't work
# dmenu-style picker run through sh -c; the prompt is in $REXTILE_PROMPT.
menu = 'rofi -dmenu -i -p "$REXTILE_PROMPT"'
rex = "rex"  # forwards ports and copies files for `rex open`
# Run through sh -c at each event: its JSON on stdin, its name in $REXTILE_EVENT.
hook = '~/.local/bin/rextile-hook'
spawn_timeout_secs = 10  # how long a window may take to open before it is tried again

# Your own program for a type of pane, by the flavor `rex block types` lists. Run through sh -c.
[programs]
"com.superlogical.fs.browser" = 'foot --app-id "$REXTILE_CLASS" my-file-browser'
```

The values above are the defaults, except `server`, `term`, `hook` and `programs`, which have none.
The daemon reads this file when it starts, and `rextile menu` uses the running daemon's `menu`.

## Programs for a type of pane

A program's window must take `$REXTILE_CLASS` as its Wayland app ID: that is how rextile places it.
`$REX_SERVER`, `$REX_SESSION` and `$REX_BLOCK` name its pane, so `rex` commands act on it and
`rextile pane "$REX_SESSION" "$REX_BLOCK"` draws it. On a host with several addresses,
`$REX_SERVER` is the first.

Quitting a program leaves its pane in Rex; it runs again when the tab is next shown. To close the
pane as well, end with `rex block close "$REX_BLOCK"`.

Files can't be dragged in and out of Rex's file browser in Ghostty yet. They can in
[`rextile-term`](term.md) and in [kitty](https://sw.kovidgoyal.net/kitty/). Kitty garbles
side-by-side splits in Neovim and tmux, so use it only for the browser:

```toml
[programs]
"com.superlogical.fs.browser" = 'kitty --class "$REXTILE_CLASS" rextile pane "$REX_SESSION" "$REX_BLOCK"'
```
