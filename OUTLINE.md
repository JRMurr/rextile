# Docs rewrite outline

Facts only, as fragments. **[keep]** marks code or tables to carry over from the current page.

## README.md

- What Rex is; what rextile does with it (panes become real Hyprland/sway windows)
- Pane = `rextile-term` or Ghostty window; tab = workspace (special on Hyprland, regular on sway)
- Programs live in the Rex server, so they survive closed windows and restarts
- Extras: DUX shell widget and launcher, JSON for other bars
- Demo video, docs links
- Dev: `nix develop`, `dev nest`, `dev docs` **[keep commands]**

## Start

### docs/index.md

- The README intro again, almost word for word

### docs/install.md

- Needs: Rex server, `rextile-term` or Ghostty, Hyprland 0.57 (Lua config) or sway (tested on 1.12)
- Finding your server address **[keep table and `rex -S ... ls` check]**
- home-manager, NixOS **[keep snippets]**; which systemd target starts the daemon
- Other distros: source only, untested; build deps **[keep build, config and autostart snippets]**

### docs/keys.md

- No keys set by default; binds act on Rex when a pane has focus, otherwise do what they did before
- Hyprland: `binds.lua` helpers, where the file lives **[keep]**
- Sway: `rex-or` and its `--` split **[keep]**

### docs/usage.md

- Walkthrough:
  - new session
  - split
  - hide/show
  - close/undo (5 minutes)
  - move a pane away and back
  - send in another app's window
  - menu
- Already have sessions: `ls`, `show`
- Nothing opens: where to find errors
- Custom `rex.action`s: in the menu and launcher, prompts as floating windows, `rex.bind` keys not run

## Use

### docs/commands.md

- One table **[keep]**
- How sessions are named: ID, label or `label @ host`; ambiguous labels refused

### docs/config.md

- File location; only `server` required; read at daemon start **[keep example]**
- Your own program per pane type: `$REXTILE_CLASS`, the `$REX_*` variables, quitting vs closing
- kitty workaround for dragging files with Ghostty **[keep]**

### docs/term.md

- Why it exists; Nix options and `term =` **[keep]**
- Copy/paste, scroll, search, font size, links, paste protection
- Pasting images and dropping files, including to remote machines
- Themes; what it reads from Ghostty's config, and what it doesn't
- One process for all windows: less memory, but a crash closes them all (panes survive)

### docs/mount.md

- Drag files *out of* another machine; when you don't need it
- Install, FUSE 3 **[keep]**
- Copies on first read, read-only, gone after 10 idle minutes

### docs/bars.md

- DUX shell widget: what the icons mean, what the popout does **[keep Nix snippet]**
- DUX shell launcher: `rx` **[keep commands]**
- Other bars: `rextile watch` **[keep field table]**

### docs/hosts.md

- Hosts come from Rex's list; `label @ host`; endpoint forms
- Disconnects: windows stay and return, typing is dropped
- SSH: must log in without prompts **[keep]**
- `rex open`: opens locally, forwards ports, copies files; its limits

### docs/layout.md

- Floating, minimized and dragged panes; what syncs to Rex
- Other programs' windows in a tab
- Hyprland: zoom, Lua layout **[keep table]**
- Sway: what syncs, four limits

## Build on it

### docs/ipc.md

- State, actions, events, hooks **[keep all JSON and the hook example]**

## Not covered today

- Why you built it, and who it's for
- How it compares to tmux or plain Rex
- Screenshots
- Troubleshooting page

## Notes for the rewrite

- Voice matters most in the README, `usage.md`, and the openings of `install.md`, `term.md` and
  `layout.md`. `commands.md` and `ipc.md` are reference; plain text is fine there.
- Make `index.md` differ from the README, or shrink it.
- `layout.md` mixes everyday use (floating, dragging) with internals. The everyday part could sit
  next to First steps.
- `layout.md` says "see the README" for the `drag_end` bind; it is in `keys.md` now.
- The docs check looks for a table row starting `` | `rextile <command>` `` in `commands.md` for
  every command.
- It also fails on broken internal links and `#anchors`, so update links when renaming headings,
  such as `install.md#other-distros`.
- New or renamed pages must go in `docs/SUMMARY.md`.
