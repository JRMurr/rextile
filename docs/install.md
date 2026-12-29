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

To use the server at `/run/rex`, you must be in the `rex` group. To check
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
  };
}
```

This installs rextile and starts its daemon with your session: from home-manager's
`wayland.systemd.target`, which is `graphical-session.target` unless you set it. Home-manager's
Hyprland and sway modules reach that one. If your session doesn't, set `target` to a systemd user
target that it does.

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

rextile has only been tested on NixOS, but should work on others.

### Prebuilt binaries

Each [release](https://github.com/JRMurr/rextile/releases) has an archive for x86_64, with glibc 2.35
or newer (Ubuntu 22.04's). In it are:

| File | What it is |
| --- | --- |
| `rextile` | The daemon and its commands |
| `rextile-term` | [rextile's terminal](term.md); not needed with Ghostty |
| `rextile-mount` | Optional, for [dragging files out of other machines](mount.md) |
| `rex-or` | For [key bindings](keys.md#sway) in sway |
| `binds.lua` | For [key bindings](keys.md#hyprland) in Hyprland |
| `dms` | The [DUX shell](bars.md#dux-shell) plugin |
| `rextile.service` | Starts the daemon with systemd |

Put them where you like, with the programs on your session's `PATH`. For example:

```sh
curl -LsSf https://github.com/JRMurr/rextile/releases/latest/download/rextile-x86_64-unknown-linux-gnu.tar.xz | tar -xJ
cd rextile-x86_64-unknown-linux-gnu
sudo install -Dm755 rextile rextile-term rextile-mount rex-or -t /usr/local/bin
sudo install -Dm644 binds.lua -t /usr/local/share/rextile
sudo install -Dm644 dms/* -t /usr/local/share/rextile/dms
sudo install -Dm644 rextile.service -t /etc/systemd/user
```

`rextile-term` also needs Wayland, xkbcommon, Fontconfig, FreeType and Vulkan, which most desktops
have. Then [set it up](#set-it-up).

### From source

You need git, a C compiler, [rustup](https://rustup.rs) and
[Zig](https://ziglang.org/download/) 0.17, which compiles the Ghostty library rextile uses.
`rextile-term` also needs the development packages of Wayland, xkbcommon, Fontconfig and FreeType.
The build takes a few minutes.

```sh
git clone https://github.com/JRMurr/rextile
cd rextile
cargo build --release
install -Dm755 target/release/rextile share/rex-or -t ~/.local/bin
install -Dm644 share/binds.lua -t ~/.local/share/rextile
cp -r share/dms ~/.local/share/rextile/ # only for DUX shell

# Not if you use Ghostty.
cargo build --release -p rextile-term
install -Dm755 target/release/rextile-term -t ~/.local/bin
```

### Set it up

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

Or, if your session starts systemd's `graphical-session.target`, as with
[uwsm](https://github.com/Vladimir-csp/uwsm), use the service:

```sh
systemctl --user enable --now rextile
```

Next: [key bindings](keys.md), then [first steps](usage.md).
