# Install

You need:

- A Rex server. See Rex's [Linux install guide](https://www.superlogical.com/rex/docs/linux/installation).
- A terminal: rextile's own [`rextile-term`](term.md), which the Nix modules use by default, or
  [Ghostty](https://ghostty.org). Others don't work.
- Hyprland 0.57 with a Lua config, or sway (tested with 1.12).

rextile needs the address of your Rex server, which depends on how you run it:

| How you run Rex | Address |
| --- | --- |
| `rex server install` | `unix:///run/user/<user id>/rex/server.sock` |
| home-manager's `services.rex` | `unix:///run/user/<user id>/rex/server.sock` |
| NixOS's `services.rex` | `unix:///run/rex/server.sock` |
| `systemctl enable rex.service` (shared server) | `unix:///run/rex/server.sock` |
| Login server | `unix:///run/user/<user id>/rex/server.sock` |

`id -u` prints your user ID. To use the server at `/run/rex`, you must be in the `rex` group. To check
an address, list its sessions:

```sh
rex -S unix:///run/user/$(id -u)/rex/server.sock ls
```

## home-manager

Add the flake input:

```nix
inputs.rextile.url = "github:JRMurr/rextile";
```

Then import the module in your home-manager config, with your server's address:

```nix
{
  imports = [ inputs.rextile.homeManagerModules.default ];

  services.rextile = {
    enable = true;
    settings.server = "unix:///run/user/<user id>/rex/server.sock"; # your address from above
    # target = "sway-session.target"; # on sway
  };
}
```

This installs rextile and starts its daemon with your session. The daemon starts from
`hyprland-session.target`, which home-manager's Hyprland module provides. If you start Hyprland
another way, set `target` to a systemd user target that your session reaches.

## NixOS

Without home-manager, import the NixOS module. It takes the same settings, except `target`: the
daemon starts with `graphical-session.target`, which your session must reach.

```nix
{
  imports = [ inputs.rextile.nixosModules.default ];

  services.rextile = {
    enable = true;
    settings.server = "unix:///run/rex/server.sock"; # your address from above
  };
}
```

## Other distros

There are no packages for other distros. rextile has only been tested on NixOS, but should work on
others.

Build it from source. You need git, a C compiler, [rustup](https://rustup.rs) and
[Zig](https://ziglang.org/download/) 0.17, which compiles the Ghostty library rextile uses.
`rextile-term` also needs the development packages of Wayland, xkbcommon, Fontconfig and FreeType.
The build takes a few minutes.

```sh
git clone https://github.com/JRMurr/rextile
cd rextile
cargo build --release
install -Dm755 target/release/rextile share/rex-or -t ~/.local/bin
install -Dm644 share/binds.lua -t ~/.local/share/rextile
cp -r share/dms ~/.local/share/rextile/ # only for DankMaterialShell

# Not if you use Ghostty.
cargo build --release -p rextile-term
install -Dm755 target/release/rextile-term -t ~/.local/bin
```

Put your server's address in `~/.config/rextile/config.toml`:

```toml
server = "unix:///run/user/<user id>/rex/server.sock"
term = "rextile-term" # leave out for Ghostty
```

Then start the daemon with your session. `rextile`, `rex` and your terminal
must be on its `PATH`.

```lua
-- hyprland.lua
hl.on("hyprland.start", function()
    hl.exec_cmd("rextile daemon")
end)
```

```
# sway config
exec rextile daemon
```

Next: [key bindings](keys.md), then [first steps](usage.md).
