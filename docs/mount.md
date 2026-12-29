# rextile-mount

`rextile-mount` is an optional program for dragging files out of another machine's folders, from Rex's
file browser to an app here. It works from a pane in [`rextile-term`](term.md) or
[kitty](config.md#programs-for-a-type-of-pane), not in Ghostty.

You don't need it for files of this machine, for dropping files on a pane, or for `rex cp`.

## Install

With the Nix modules:

```nix
services.rextile.mount.enable = true;
```

It needs `fusermount3`. The NixOS module installs it. With home-manager on NixOS, set
`programs.fuse.enable = true` in your NixOS config, unless your desktop already does.

Elsewhere, install FUSE 3 from your distro. The [prebuilt binaries](install.md#prebuilt-binaries)
include `rextile-mount`. From source, build it in the [folder you cloned](install.md#from-source):

```sh
cargo build --release -p rextile-mount
install -Dm755 target/release/rextile-mount -t ~/.local/bin
```

It must be on the daemon's `PATH`. There is nothing to start: a pane runs it when you drag.

## How it works

The files show at once in a read-only folder here, and are copied when an app first reads them, so a
drag of any size starts right away. `rextile-term` shows how far the copy is. The folder goes away
once nothing has used it for 10 minutes.

A file that takes over a second to copy loses its mode and time.
