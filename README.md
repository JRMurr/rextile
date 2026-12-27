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

## Docs

Read them at <https://jrmurr.github.io/rextile/>, or here:

- [Install](docs/install.md): NixOS, home-manager and from source
- [Key bindings](docs/keys.md) for Hyprland and sway
- [First steps](docs/usage.md), and Rex's custom actions
- [Commands](docs/commands.md)
- [Config](docs/config.md)
- [rextile-term](docs/term.md): rextile's own terminal
- [rextile-mount](docs/mount.md): dragging files out of other machines
- [Bars and launchers](docs/bars.md): the DankMaterialShell widget and launcher mode, and the JSON
  for other bars
- [Other hosts](docs/hosts.md): sessions on other machines, and `rex open`
- [Layout](docs/layout.md): how splits map to Hyprland and sway, and the limits on sway
- [IPC](docs/ipc.md): the daemon's state, actions and events in full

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
