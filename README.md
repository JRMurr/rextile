# rextile

rextile shows [Rex](https://www.superlogical.com/rex) panes as
normal windows in Hyprland or sway. This allows a more native feel to using Rex than being confined to a "Rex window". You can make it so your normal window manager hotkeys "just work" but still have all the benefits of using Rex.

https://github.com/user-attachments/assets/aee0ae9a-03fe-4fee-954e-8ed42abda5cf

Each terminal pane is displayed with a custom GPUI wrapper around libghostty (`rextile-term`). If you want, it can be a normal Ghostty window instead. Each tab from Rex goes into its own Hyprland/sway workspace. Each pane is backed by Rex so they can be remote or local. On reboot Rex will restore state as best it can.

rextile is its own daemon that you can control with IPC to do things like switching the tab/session, creating new panes, etc. This repo provides a [DUX shell](https://duxlabs.dev/) plugin to add an easy rextile manager in your bar and custom menus. Other shells/bars should be easy to integrate.

As of December 2026 most Rex functionality is supported, like:

- clipboard management, including pasting images into remote panes
- file drag and drop
- sessions on other machines
- `rex open`, with port forwarding for remote `localhost` links
- floating and minimized panes
- undoing a closed pane
- custom actions (`rex.action`) and the questions they ask

## Docs

Read the docs at <https://jrmurr.github.io/rextile/>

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

`dev docs` serves the docs with live reload. `nix build .#checks.x86_64-linux.docs` finds dead links
and commands left out of `docs/commands.md`.
