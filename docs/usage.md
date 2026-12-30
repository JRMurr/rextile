# First steps

With the [key bindings](keys.md) set:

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

## Notifications

What a program shows with OSC 9 or OSC 777 becomes a desktop notification, also from a tab you
haven't opened or another host. Click it to go to its pane. A pane can show one a second, and the
same one every 5 seconds. Ghostty's `desktop-notifications` setting doesn't apply; mute `rextile` in
your notification server instead.

## Custom actions

Actions you define with [`rex.action`](https://www.superlogical.com/rex/docs/customize/actions) in
Rex's config are in `rextile menu` and the DUX shell launcher. When one
[asks you something](https://www.superlogical.com/rex/docs/customize/custom-ui), rextile opens a
floating window: type to answer or filter, Enter to confirm, Tab to tick one of several, Escape to
cancel. Item icons aren't shown.

Those of the configured server work in panes of [other hosts](hosts.md) too, and `rex.server` finds
the hosts that rextile is connected to. Those of another host work in its own panes only.

An action can have rextile do these with `rex.client.queue`, and `session.select` with
`rex.client.perform` too. Others are skipped.

| Client action | What it does |
| --- | --- |
| `session.select` | Shows a session, or its tab `window_id` |
| `session.undo_close` | Brings back the pane closed last |
| `pane.split`, `pane.split.right` and so on | Opens a shell beside the action's pane. There is no `auto` |
| `pane.close`, `pane.zoom`, `pane.float` | Closes, zooms or floats the action's pane |
| `pane.copy`, `pane.copy_mode.enter` and so on | Copies the selection in the action's pane, or does a step of its [copy mode](term.md#copy-mode); in rextile-term only |

The action's pane is the one that had the focus when the action started.

To run one by key, bind `rextile run <action>` in your window manager. Keys bound with `rex.bind`
work too, but only [after a leader key](keys.md#rexs-own-keys), in rextile-term.
