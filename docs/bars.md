# Bars and launchers

## DUX shell

`share/rextile/dms` in the package is a [DUX shell](https://github.com/duxlabs-dev/dux-shell)
(2.1, formerly DankMaterialShell) bar widget. It shows the current tab, and these icons with
a count, each hidden while its count is zero:

| Icon | Counts |
| --- | --- |
| `!` | Tabs that need you |
| `×` | Tabs that failed |
| `●` | Tabs that are working |
| `✓` | Tabs that finished, but you haven't looked at yet |
| `▁` | Minimized panes |

Its popout lists every session, those that need you first; click a row to show it, right-click to
rename or close it, open a tab, or open a port its programs listen on here (forwarded first from
another host). Minimized panes are listed under their tab; click one to bring it back. Right-click a
server's name to make a session on it. Below the sessions it lists the daemon's forwards, to open or
stop, and the hosts, to add or remove.

With its home-manager module:

```nix
programs.dank-material-shell = {
  plugins.rextile.src = "${config.services.rextile.package}/share/rextile/dms";
  managePluginSettings = true; # enables it
  # Optional: a folder of <app>.png, such as claude-code.png. Without one, a generic icon.
  plugins.rextile.settings.icons = "/path/to/icons";
  # And in a bar of settings.barConfigs:
  #   leftWidgets = [ { id = "rextile"; } ];
  #   hoverPopouts = true; # open the popout on hover, not only on a click
};
```

`dms ipc call widget toggle rextile` opens or closes the popout, to bind to a key. To pick a tab
when the last one is gone, bind `rextile toggle || dms ipc call widget toggle rextile`.

It also adds a launcher mode: type `rx` in DUX shell's launcher, or bind
`dms ipc call spotlight openQuery "rx "`. It lists `rextile actions`, tabs to show first; words
filter, and text after a `:` is the input, as in `rx new session : notes` or
`rx add host : studio studio.tail1234.ts.net`. What ends programs asks first: Enter again.

To send another program's window to a tab from it, in place of rofi, bind
`dms ipc call spotlight openQuery "rx send "`. In the popout, right-click the tab.

## Other bars and shells

[ipc.md](ipc.md) describes the state, the actions and the events in full.

`rextile watch` prints a JSON line at each change. Its `overview` is ready to draw:

| Field | Holds |
| --- | --- |
| `current` | The shown tab: `session`, `tab`, `target`; or null |
| `counts` | Tabs per level: `needs_user`, `error`, `working`, `done`; and `minimized` panes |
| `rows` | The list: `kind` (`host`, `session`, `tab`, `minimized`), `name`, `host`, `target`, `shown`, `away`, `notice`, `app`, `message` |

A `notice` has a `text` and a `level` to colour it by: one of the above, or `quiet`. Clicking a row
runs `rextile show <target>`; headers have none. `away` rows are on a disconnected server. `app` is
the program reporting, such as `claude-code`, and `message` what it says it is doing.
