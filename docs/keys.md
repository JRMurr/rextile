# Key bindings

rextile sets no keys itself. With these, a key acts on Rex when a Rex pane has focus, and does what
it did before everywhere else.

## Hyprland

`binds.lua` has the helpers. Without Nix, it is where you put it when you installed rextile,
and `dofile` needs the full path. In a Nix config, it is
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
hl.bind("SUPER + SHIFT + C", rex.copy_mode())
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

## Sway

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
bindsym $mod+Shift+c exec rex-or copy-mode -- reload
bindsym $mod+r exec rextile menu
bindsym $mod+grave exec rextile toggle
```
