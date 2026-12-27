# rextile

[Rex](https://www.superlogical.com/rex) is a terminal multiplexer. rextile shows its panes as
normal windows in Hyprland or sway, so your window manager does the tiling and your usual keys work
on them.

Each pane is a window of `rextile-term` or Ghostty. Each Rex tab gets its own workspace: a special
one on Hyprland, a regular one on sway. Your programs run in the Rex server, so closing a window or
restarting rextile doesn't stop them.

It also has a bar widget that shows which tabs need you, and a launcher mode, both for
DankMaterialShell. Other bars can read the same data as JSON.

Start with [Install](install.md). The source is [on GitHub](https://github.com/JRMurr/rextile).
