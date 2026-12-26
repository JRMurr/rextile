# rextile

[Rex](https://www.superlogical.com/rex) is a terminal multiplexer. rextile shows its panes as
normal windows in Hyprland or sway, so your window manager does the tiling and your usual keys work
on them.

Each pane is a window of `rextile-term` or Ghostty. Each Rex tab gets its own workspace: a special
one on Hyprland, a regular one on sway. Your programs run in the Rex server, so closing a window or
restarting rextile doesn't stop them.

It also has a bar widget that shows which tabs need you, and a launcher mode, both for
DankMaterialShell. Other bars can read the same data as JSON.


https://github.com/user-attachments/assets/aee0ae9a-03fe-4fee-954e-8ed42abda5cf


## Install

You need:

- A Rex server. See Rex's [Linux install guide](https://www.superlogical.com/rex/docs/linux/installation).
- [Ghostty](https://ghostty.org). Other terminals don't work. The home-manager module installs it.
- Hyprland 0.57 with a Lua config, or sway (tested with 1.12).

rextile needs the address of your Rex server, which depends on how you run it:

| How you run Rex | Address |
| --- | --- |
| `rex server install` | `unix:///run/user/<user id>/rex/server.sock` |
| home-manager's `services.rex` | `unix:///run/user/<user id>/rex/server.sock` |
| NixOS's `services.rex` | `unix:///run/rex/server.sock` |
| `systemctl enable rex.service` (shared server) | `unix:///run/rex/server.sock` |
| Login server | `unix:///run/user/<user id>/rex/server.sock` |

`id -u` prints your user ID. To use the server at `/run/rex`, you must be in the `rex` group. To check
an address, list its sessions:

```sh
rex -S unix:///run/user/$(id -u)/rex/server.sock ls
```

### NixOS and home-manager

Add the flake input:

```nix
inputs.rextile.url = "github:JRMurr/rextile";
```

Then import the module in your home-manager config, with your server's address:

```nix
{
  imports = [ inputs.rextile.homeManagerModules.default ];

  services.rextile = {
    enable = true;
    settings.server = "unix:///run/user/<user id>/rex/server.sock"; # your address from above
    # target = "sway-session.target"; # on sway
  };
}
```

This installs rextile and starts its daemon with your session. The daemon starts from
`hyprland-session.target`, which home-manager's Hyprland module provides. If you start Hyprland
another way, set `target` to a systemd user target that your session reaches.

### Other distros

There are no packages for other distros. rextile has only been tested on NixOS, but should work on
others.

Build it from source. You need git, a C compiler, [rustup](https://rustup.rs) and
[Zig](https://ziglang.org/download/) 0.17, which compiles the Ghostty library rextile uses. The
build takes a few minutes.

```sh
git clone https://github.com/JRMurr/rextile
cd rextile
cargo build --release
install -Dm755 target/release/rextile share/rex-or -t ~/.local/bin
install -Dm644 share/binds.lua -t ~/.local/share/rextile
cp -r share/dms ~/.local/share/rextile/ # only for DankMaterialShell
```

Put your server's address in `~/.config/rextile/config.toml`:

```toml
server = "unix:///run/user/<user id>/rex/server.sock"
```

Then start the daemon with your session. `rextile`, `rex` and `ghostty` must be on its `PATH`.

```lua
-- hyprland.lua
hl.on("hyprland.start", function()
    hl.exec_cmd("rextile daemon")
end)
```

```
# sway config
exec rextile daemon
```

## Key bindings

rextile sets no keys itself. With these, a key acts on Rex when a Rex pane has focus, and does what
it did before everywhere else.

### Hyprland

`binds.lua` has the helpers. If you built rextile yourself, it is in `~/.local/share/rextile/`, and
`dofile` needs the full path. In a Nix config, it is
`${config.services.rextile.package}/share/rextile/binds.lua`.

```lua
local rex = dofile("/path/to/share/rextile/binds.lua")

hl.bind("SUPER + RETURN", rex.either(rex.split("right"), hl.dsp.exec_cmd("kitty")))
hl.bind("SUPER + SHIFT + RETURN", rex.either(rex.split("down"), hl.dsp.exec_cmd("kitty")))
hl.bind("SUPER + SHIFT + Q", rex.either(rex.close(), hl.dsp.window.close()))
hl.bind("SUPER + SHIFT + B", rex.back())
hl.bind("SUPER + SHIFT + Z", rex.undo_close())
hl.bind("SUPER + T", rex.send())
hl.bind("SUPER + F", rex.either(rex.float(), hl.dsp.window.float({ action = "toggle" })))
hl.bind("SUPER + Z", rex.either(rex.zoom(), hl.dsp.window.fullscreen({ mode = "maximized" })))
hl.bind("SUPER + M", rex.minimize())
hl.bind("SUPER + SHIFT + M", rex.restore())
hl.bind("SUPER + R", hl.dsp.exec_cmd("rextile menu"))
hl.bind("SUPER + grave", hl.dsp.exec_cmd("rextile toggle"))

for key, side in pairs({ left = "l", right = "r", up = "u", down = "d" }) do
    hl.bind("SUPER + SHIFT + " .. key, rex.either(rex.move(side), hl.dsp.window.move({ direction = side })))
end
-- Beside Hyprland's own drag and resize. A tiled pane goes where you drop it: by an edge of
-- another, or in its middle to swap the two.
hl.bind("SUPER + mouse:272", hl.dsp.window.drag(), { mouse = true })
hl.bind("SUPER + mouse:272", rex.drag_end, { release = true })
hl.bind("SUPER + mouse:273", hl.dsp.window.resize(), { mouse = true })
hl.bind("SUPER + mouse:273", rex.drag_start)
hl.bind("SUPER + mouse:273", rex.drag_end, { release = true })
```

### Sway

Sway's config can't tell what has focus, so `rex-or` checks. It runs the part before `--` when a Rex
pane has focus, and the part after it otherwise.

```
bindsym $mod+Return exec rex-or split right -- exec foot
bindsym $mod+Shift+Return exec rex-or split down -- exec foot
bindsym $mod+Shift+q exec rex-or close -- kill
bindsym $mod+Shift+b exec rextile back
bindsym $mod+Shift+z exec rextile undo-close
bindsym $mod+t exec rextile send
bindsym $mod+f exec rex-or float -- floating toggle
bindsym $mod+m exec rextile minimize
bindsym $mod+Shift+m exec rextile restore
bindsym $mod+r exec rextile menu
bindsym $mod+grave exec rextile toggle
```

## First steps

With the bindings above:

1. Run `rextile new notes`. It makes a session called `notes` with one shell, and shows it.
2. `SUPER + RETURN` opens a shell to the right. `SUPER + SHIFT + RETURN` opens one below.
3. `SUPER + grave` hides the tab. Press it again to bring it back.
4. `SUPER + SHIFT + Q` closes a pane. `SUPER + SHIFT + Z` brings it back, for up to 5 minutes.
5. Move a pane to another workspace with your usual key. `SUPER + SHIFT + B` returns it to its tab.
6. `SUPER + T` on another program's window, such as a file manager, picks a tab to put it in. The same
   key takes it out again.
7. `SUPER + R` lists your sessions and tabs. It uses rofi unless you set another `menu`.

If you already have Rex sessions, `rextile ls` lists them and `rextile show <session>` opens one.

If nothing opens, run `rextile daemon` in a terminal to see its errors, or
`journalctl --user -u rextile` if home-manager starts it.

## Bars, other machines and more

- [Bars and launchers](docs/bars.md): the DankMaterialShell widget and launcher mode, and the JSON
  for other bars
- [Other hosts](docs/hosts.md): sessions on other machines, and `rex open`
- [Layout](docs/layout.md): how splits map to Hyprland and sway, and the limits on sway
- [IPC](docs/ipc.md): the daemon's state, actions and events in full

## Commands

| Command | Does |
| --- | --- |
| `rextile daemon` | Keeps the windows in step with Rex; the other commands talk to it |
| `rextile ls [--json]` | Lists sessions and tabs |
| `rextile watch` | Prints what `ls --json` gives, now and at each change, a line each |
| `rextile events` | Prints each change, such as a tab coming to need you, a JSON line each |
| `rextile actions [--json]` | Lists what can be done, and to what, as `rextile` commands |
| `rextile show/hide/toggle <target>` | A session (its active tab), or a tab by ID; `show` also brings back a minimized pane by its layer's ID |
| `rextile toggle` | Toggles the tab shown last, also after a reboot; fails if it is gone |
| `rextile new [label] [--host H]` | Creates a session with one shell, on host `H` if given, and shows it |
| `rextile new-tab <session>` | Opens a tab with one shell, and shows it |
| `rextile kill <session>` | Destroys a session |
| `rextile close-tab <tab>` | Closes a tab by ID, ending its programs |
| `rextile move-tab <tab> [--before <tab>] [--to <session>]` | Moves a tab by ID before another, by default to the end, or to another session on its server |
| `rextile rename <target> [label]` | Renames a session, or a tab by ID; without a label, back to Rex's own |
| `rextile split [left\|right\|up\|down]` | Opens a shell beside the focused pane, right by default |
| `rextile back` | Returns the focused pane to its tab, if its window was moved elsewhere, and shows the tab |
| `rextile send [target]` | Moves the focused window of another program into a tab, and shows it there; without a target, picks the tab in rofi, or takes the window back out |
| `rextile undo-close` | Brings back the pane `rextile close` closed last, up to 5 minutes later |
| `rextile float` | Floats the focused pane over its tab, or puts it back in the layout |
| `rextile zoom` | Has the focused pane fill its tab, or puts it back; on Hyprland only |
| `rextile minimize` | Hides the focused floating pane; its program runs on |
| `rextile restore` | Brings back the pane minimized last in the focused tab, or in the one shown last |
| `rextile run <action> [--host H]` | Runs an action that Rex's config defines with `rex.action`, on the focused pane if there is one |
| `rextile menu` | Picks a session or tab in rofi, or one of `rextile actions` |

`rextile --help` lists the rest, such as `close`, `ports` and `add-host`.

A session is named by ID, label or `label @ host`; a label several share is refused.

## Custom actions

Actions you define with [`rex.action`](https://www.superlogical.com/rex/docs/customize/actions) in
Rex's config are in `rextile menu` and the DankMaterialShell launcher. When one
[asks you something](https://www.superlogical.com/rex/docs/customize/custom-ui), rextile opens a
floating window: type to answer or filter, Enter to confirm, Tab to tick one of several, Escape to
cancel. Item icons aren't shown, and `rex.server` finds no other servers.

rextile doesn't run keys bound with `rex.bind`. Bind `rextile run <action>` in your window manager
instead.

## Config

`~/.config/rextile/config.toml`. Only `server` is required, and `--server` or `REX_SERVER` can set
it instead. The Nix modules write this file from `settings`, `terminal` and `term`.

```toml
server = "unix:///run/user/<user id>/rex/server.sock"
terminal = "ghostty"  # or a path to it; other terminals don't work
term = "rextile-term"  # opens panes in place of `terminal`; see below
# dmenu-style picker run through sh -c; the prompt is in $REXTILE_PROMPT.
menu = 'rofi -dmenu -i -p "$REXTILE_PROMPT"'
rex = "rex"  # forwards ports and copies files for `rex open`
# Run through sh -c at each event: its JSON on stdin, its name in $REXTILE_EVENT.
hook = '~/.local/bin/rextile-hook'

# Your own program for a type of pane, by the flavor `rex block types` lists. Run through sh -c.
[programs]
"com.superlogical.fs.browser" = 'foot --app-id "$REXTILE_CLASS" my-file-browser'
```

The daemon reads this file when it starts, and `rextile menu` uses the running daemon's `menu`.

Files can't be dragged in and out of Rex's file browser in Ghostty yet. They can in `rextile-term`,
below, and in [kitty](https://sw.kovidgoyal.net/kitty/). Kitty garbles side-by-side splits in Neovim
and tmux, so use it only for the browser:

```toml
[programs]
"com.superlogical.fs.browser" = 'kitty --class "$REXTILE_CLASS" rextile pane "$REX_SESSION" "$REX_BLOCK"'
```

rextile has a terminal of its own, `rextile-term`, which will one day replace Ghostty. It shows every
type of pane, ligatures and pictures included, and the questions Rex's actions ask. The Nix modules
use it by default:

```nix
services.rextile.term = {
  enable = true; # `false` for Ghostty
  font = "Fira Code"; # as `fc-list : family` names it; by default the system's monospace font
  theme = "Nord"; # as Ghostty's `theme` takes it; by default the colors of your Ghostty config
};
```

Its keys are Ghostty's: Ctrl+Shift+C and Ctrl+Shift+V copy and paste, Shift+PageUp and
Shift+PageDown scroll, and Shift with the mouse selects in a program that takes the mouse. Selected
text pastes with the middle button. Ctrl with a click opens a link, with Shift too in a program that
takes the mouse; it goes the way of `rex open`, so another machine's `localhost` pages work. Pasting
an image puts it on the pane's machine and types its path, which is how Claude Code there takes one.
Files dropped on a pane go the same way, and those dropped on Rex's file browser are copied to its
folder; pasting files copied in a file manager does the same.

Ctrl+Shift+F finds text, scrollback included: Enter goes to older matches, Shift+Enter to newer ones,
and Escape ends it. Ctrl with +, - or 0 changes the font's size in one window. A paste that could run
at once, such as several lines in a program that doesn't expect pastes, waits for Enter.

Themes are Ghostty's own: its built-in ones, those in `~/.config/ghostty/themes`, a file's path, or
`light:one,dark:another` to follow the desktop. Rex is told the colors, for programs that ask. A
changed config shows in new windows.

From your Ghostty config it also takes `cursor-style-blink`, the `title` and `system` of
`bell-features`, and `keybind`, for these actions: `copy_to_clipboard`, `paste_from_clipboard`,
`paste_from_selection`, `scroll_page_up`, `scroll_page_down`, `scroll_to_top`, `scroll_to_bottom`,
`start_search`, `increase_font_size`, `decrease_font_size`, `reset_font_size`, `text`, `csi`, `esc`,
`ignore` and `unbind`. Key sequences, key tables and prefixes such as `global:` don't work.

One process draws all its windows, which saves memory. If it crashes, they all close and open again;
the panes run on in Rex meanwhile. After an update, new windows get a new process.

Elsewhere, build it with `cargo build --release -p rextile-term`, which needs the development packages
of Wayland, xkbcommon, Fontconfig and FreeType, and set `term` to it.

To drag files out of another machine's folders, you also need `rextile-mount`, the flake's `mount`
package, on your `PATH`. It shows them in a folder here, and copies them once an app reads them;
`rextile-term` shows how far that is. A file that takes over a second to copy loses its mode and
time. In the Nix modules, set `services.rextile.mount.enable = true`. It needs `fusermount3`: the
NixOS module installs it, and with home-manager on NixOS you set `programs.fuse.enable = true`
yourself, unless your desktop already does. `rex cp` works without any of this.

A program's window must take `$REXTILE_CLASS` as its Wayland app ID: that is how rextile places it.
`$REX_SERVER`, `$REX_SESSION` and `$REX_BLOCK` name its pane, so `rex` commands act on it and
`rextile pane "$REX_SESSION" "$REX_BLOCK"` draws it. On a host with several addresses,
`$REX_SERVER` is the first.

Quitting a program leaves its pane in Rex; it runs again when the tab is next shown. To close the
pane as well, end with
`rex block close "$REX_BLOCK"`.

## Development

`nix develop` has the `dev` command. `dev nest` builds rextile, then runs a nested Hyprland with the
daemon in the foreground, isolated from your session (own runtime dir, D-Bus and PID namespace). It
starts a throwaway Rex server unless `dev rex` is running. Ctrl-C, or closing the nest, ends all of
it. Binds use ALT; see `nix/nested/hyprland.lua`.

```sh
dev nest
dev nest run target/debug/rextile new scratch    # any command, in the nest
dev rex cli ls                                    # rex, against the throwaway server
```
