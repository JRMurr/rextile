# NixOS VM test: what the daemon does alike on every window manager, written once. Python by the
# name of each, in common/, tells how to look at its windows and act as its user. Run with
# `nix build .#checks.x86_64-linux.vm-common-sway -L`, or `-hyprland`.
{
  pkgs,
  rex,
  module,
  terminal,
  compositor,
}:
let
  base = import ./base.nix {
    inherit
      pkgs
      rex
      module
      terminal
      compositor
      ;
  };
in
pkgs.testers.runNixOSTest {
  name = "rextile-vm-common-${compositor}-${terminal}";
  # It can't follow the functions through the files.
  skipTypeCheck = true;

  nodes.machine = {
    imports = [ base.machine ];
    services.rextile = {
      enable = true;
      settings = {
        server = base.rexSocket;
        menu = "${base.stubPicker}";
        # Room for Ghostty under QEMU without KVM; see SLOW.
        spawn_timeout_secs = 300;
      };
    };
    # Unlocked by a signal here.
    security.pam.services.swaylock = { };
    environment.systemPackages = [
      pkgs.foot
      (pkgs.python3.withPackages (ps: [
        ps.dbus-python
        ps.pygobject3
        ps.websockets
      ]))
      pkgs.fuzzel
      pkgs.swaylock
    ];
  };

  testScript = ''
    import shlex
    import typing

    ${base.prelude}
    HOLD_BLOCKS = "python3 ${./hold-blocks.py} ${base.runtimeDir}/rex.sock"
    NOTIFICATIONS = "python3 ${./notifications.py} /tmp/notifications"
    TERMINAL = "${terminal}"

    class Window(typing.NamedTuple):
        id: object
        pid: int
        # The tab it is in, or None.
        tab: str | None
        focused: bool
        floats: bool
        # Left, top, width and height, as shares of its output.
        area: tuple[float, float, float, float]

    ${builtins.readFile ./common/${compositor}.py}
    ${builtins.readFile ./common/scenarios.py}
  '';
}
