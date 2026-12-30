# Changelog

## Unreleased

- Panes no longer open in Ghostty, only in rextile-term. Remove `terminal` from config.toml, and
  `terminal` and `term.enable` from the Nix modules. `term` now defaults to `rextile-term`
- `rextile pane`, which showed a pane in any terminal, is gone

## 0.1.0

- First release.
- Rex panes as normal windows in Hyprland and sway, with a workspace per tab
- rextile-term, or Ghostty if you prefer
- sessions on other machines, and rex open with port forwarding
- rextile-mount for easier drag and drop from rex's file browser
- the DUX shell widget and launcher, and JSON for other bars
- how to install it: Nix modules or the prebuilt archive
- what doesn't work yet: rex.bind keys, zoom on sway, and only tested on NixOS
