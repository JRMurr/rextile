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

## Custom actions

Actions you define with [`rex.action`](https://www.superlogical.com/rex/docs/customize/actions) in
Rex's config are in `rextile menu` and the DankMaterialShell launcher. When one
[asks you something](https://www.superlogical.com/rex/docs/customize/custom-ui), rextile opens a
floating window: type to answer or filter, Enter to confirm, Tab to tick one of several, Escape to
cancel. Item icons aren't shown, and `rex.server` finds no other servers.

rextile doesn't run keys bound with `rex.bind`. Bind `rextile run <action>` in your window manager
instead.
