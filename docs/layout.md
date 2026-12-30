# Layout

## Focus

Focusing a pane's window focuses its block in Rex. When Rex's focus moves, as a Neovim navigator
plugin or another client does it, the window focus follows only if you are on the pane it moved
from: your focus is never taken from another tab or program.

A tab that `rextile` shows, or that opens for the first time, has the focus on the pane Rex has
focused in it. Shown again by the window manager's own keys, it has it where it was last.

## Floating panes

A pane floated in Rex (`session.float_block`, `session.new_layer`) floats here too, at the same
place in its tab. Minimizing it moves its window to a workspace that is never shown,
`rex-minimized`; restoring it brings the window back. One that was already minimized when its tab
opened gets its window once restored.

`rextile float` floats the focused pane in Rex, or tiles it beside the neighbour it had. A tab with
no tiled pane left has nothing to put it beside. `rextile minimize` and `rextile restore` hide a
floating pane and bring back the one hidden last. The menu (`Restore pane`) and the bar widget list
them all.

On Hyprland, a floating pane moved or resized with the mouse goes to Rex when the button is
released, if `rextile.drag_end()` is bound to that (see the README). Rex keeps panes inside the tab,
so one left partly outside comes back in. The panes of a split float move together.

A tiled pane dragged with the mouse goes where it is dropped: within a quarter of another pane's
edge, on that side of it, and further in, the two swap. That works across monitors, between tabs of
one session: Rex can't move a pane to another session. Dropped anywhere else, it goes back. While
you drag, the other panes leave a gap where it would go, except for a swap between tabs.

What the window manager's own keys do to a floating pane stays here until Rex moves it, and on sway
what the mouse does too.

## Windows of other programs

`rextile send` puts the focused window in a tab, beside its panes, and takes it out again. Rex isn't
told, so other Rex clients don't see it. If the tab goes to another session, the window goes along;
if the tab closes, the window comes back to your own workspace.

On Hyprland these windows share a column on the right, and an app started while a tab is shown opens
there too. On sway they go where sway puts them, and your own keys move them.

## Hyprland

A pane zoomed in Rex (`session.zoom_block`) is maximized here, and one you maximize is zoomed in
Rex. `rextile zoom` does both. Focusing another pane of the tab ends it. Fullscreen, which covers
the bar too, stays yours: Rex isn't told.

The daemon loads a Lua layout into Hyprland (0.57, Lua config) and gives it each tab's split
tree; windows go where Rex puts their blocks. Changes made in Hyprland go to Rex, which sends the
new tree back:

| In Hyprland | In Rex |
| --- | --- |
| `hl.dsp.layout("resize <l\|r\|u\|d> [share]")` | grows the focused pane toward that side |
| `hl.dsp.layout("swap <side>")`, or Hyprland's own swap | swaps it with the neighbour on that side |
| `hl.dsp.layout("move <side>")` | moves it beside that neighbour |
| `rextile.drag_start()` / `rextile.drag_end()` | drags the border nearest the cursor |
| `hl.dsp.window.drag()` / `.resize()` on a floating pane, then `rextile.drag_end()` | moves or resizes it |
| `hl.dsp.window.drag()` on a tiled pane, then `rextile.drag_end()` | moves it beside the pane it is dropped on, or swaps the two |

Hyprland's own resize and move by key do nothing to a Rex tab's tiled panes: Lua layouts don't see
them.

## Sway

Tried with sway 1.12. The daemon nests and sizes a tab's containers as Rex splits it. Your own
`resize`, `move`, `swap` and `layout toggle split` binds, and dragging a border, change Rex's
splits too. A few limits:

- Sway makes no pane smaller than 100x60 px by command, so narrower Rex splits show wider.
- Sway can't maximize a window, so Rex's zoom does nothing.
- Tabbed and stacked containers stay in sway: Rex has none. The next change in Rex undoes them.
- `swaymsg swap` from a script, not a bind, goes unseen if both panes have the same size.
