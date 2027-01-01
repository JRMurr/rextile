# Commands

| Command | Does |
| --- | --- |
| `rextile daemon` | Keeps the windows in step with Rex; the other commands talk to it |
| `rextile ls [--json]` | Lists sessions and tabs |
| `rextile watch` | Prints what `ls --json` gives, now and at each change, a line each |
| `rextile events` | Prints each change, such as a tab coming to need you, a JSON line each |
| `rextile settle [--timeout SECONDS]` | Waits until the daemon is at rest: it took in all that Rex and the window manager told before, and did what that takes. For scripts and tests |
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
| `rextile send [target]` | Moves the focused window of another program into a tab, and shows it there, or with `--out` back out; without a target, picks in rofi |
| `rextile close` | Closes the focused pane; its program ends 5 minutes later, unless `undo-close` brings it back |
| `rextile undo-close` | Brings back the pane `rextile close` closed last, up to 5 minutes later |
| `rextile float` | Floats the focused pane over its tab, or puts it back in the layout |
| `rextile zoom` | Has the focused pane fill its tab, or puts it back; on Hyprland only |
| `rextile minimize` | Hides the focused floating pane; its program runs on |
| `rextile restore` | Brings back the pane minimized last in the focused tab, or in the one shown last |
| `rextile copy-mode` | Selects and copies text in the focused pane by keyboard; in [rextile-term](term.md#copy-mode) only |
| `rextile rex-key` | Has the next keys do what Rex's config binds them to with `rex.bind`, in the focused pane; in rextile-term only, see [Rex's own keys](keys.md#rexs-own-keys) |
| `rextile run <action> [--host H]` | Runs an action that Rex's config defines with `rex.action`, on the focused pane if there is one |
| `rextile menu` | Picks a session or tab in rofi, or one of `rextile actions` |
| `rextile ports [--json]` | Lists the ports that panes' programs listen on |
| `rextile forwards [--json]` | Lists the forwards the daemon keeps |
| `rextile unforward <port>` | Stops the forward to this machine's port |
| `rextile open --block <block> <url>` | Opens a URL here, as `rex open` in that pane would |
| `rextile add-host <label> <endpoint>...` | Adds a host to the configured server's list; see [other hosts](hosts.md) |
| `rextile remove-host <label>` | Removes a host from it |

A session is named by ID, label or `label @ host`; a label several share is refused.
