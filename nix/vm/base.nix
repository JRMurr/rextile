# What the VM tests share: a machine with Hyprland or sway, a throwaway Rex server and the rextile
# daemon, and Python helpers to drive them.
{
  pkgs,
  rex,
  module,
  # "hyprland" or "sway".
  compositor ? "hyprland",
  hyprlandConfig ? ./hyprland.lua,
}:
let
  user = "alice";
  uid = 1000;
  runtimeDir = "/run/user/${toString uid}";
  rexSocket = "unix://${runtimeDir}/rex.sock";

  session =
    {
      hyprland = {
        state = "hyprctl --batch 'monitors ; clients ; activewindow'";
        command = "Hyprland -c ${hyprlandConfig}";
        socket = "${runtimeDir}/hypr/*/.socket.sock";
        env = "HYPRLAND_INSTANCE_SIGNATURE=$(ls ${runtimeDir}/hypr | head -1)";
      };
      sway = {
        state = "swaymsg -t get_tree";
        command = "sway -c ${./sway.conf}";
        socket = "${runtimeDir}/sway-ipc.*.sock";
        env = "SWAYSOCK=$(ls ${runtimeDir}/sway-ipc.*.sock | head -1)";
      };
    }
    .${compositor};

  # Run a command as the test user, inside the running session.
  asUser = pkgs.writeShellScriptBin "as-user" ''
    export HOME=/home/${user}
    export XDG_RUNTIME_DIR=${runtimeDir}
    export DBUS_SESSION_BUS_ADDRESS=unix:path=${runtimeDir}/bus
    export WAYLAND_DISPLAY=wayland-1
    export ${session.env}
    exec ${pkgs.util-linux}/bin/runuser -u ${user} --preserve-environment -- "$@"
  '';

  # The throwaway Rex server, like `dev rex`, but restoring its sessions when restarted.
  rexServer = pkgs.writeShellScriptBin "rex-server" ''
    mkdir -p /tmp/rex/state
    : > /tmp/rex/init.lua
    exec rex server run --listen "${rexSocket}" --state-dir /tmp/rex/state \
      --config /tmp/rex/init.lua
  '';
  stubPicker = pkgs.writeShellScript "stub-picker" ''
    want=$(head -1 /tmp/picks)
    sed -i 1d /tmp/picks
    entries=$(cat)
    printf '%s\n' "$entries" >> /tmp/menu-entries
    printf '%s\n' "$entries" | grep -F -m1 -- "$want" || printf '%s\n' "$want"
  '';
  # Picks what /tmp/picks says, one line each time.
  menuConfig = pkgs.writeText "menu.toml" ''
    menu = "${stubPicker}"
    server = "${rexSocket}"
  '';
  atticSocket = "unix://${runtimeDir}/attic.sock";

  # A second Rex server with its own loopback, as on another machine.
  isolatedAttic = pkgs.writeShellScriptBin "attic-isolated" ''
    mkdir -p /tmp/attic/state
    : > /tmp/attic/init.lua
    exec ${pkgs.util-linux}/bin/unshare -rn ${pkgs.writeShellScript "attic-inside" ''
      ${pkgs.iproute2}/bin/ip link set lo up
      exec rex server run --listen "${atticSocket}" --state-dir /tmp/attic/state \
        --config /tmp/attic/init.lua
    ''}
  '';

  # Stands in for the browser and every other app.
  xdgOpen = pkgs.writeShellScriptBin "xdg-open" ''
    printf '%s\n' "$1" >> /tmp/opened
  '';
in
{
  inherit
    runtimeDir
    rexSocket
    menuConfig
    stubPicker
    atticSocket
    ;

  machine = {
    imports = [ module ];

    virtualisation = {
      memorySize = 4096;
      cores = 4;
      qemu.options = [
        "-vga none"
        "-device virtio-gpu-pci"
      ];
    };

    hardware.graphics.enable = true;
    # Its voices are most of a gigabyte.
    services.speechd.enable = false;
    programs.${compositor}.enable = true;

    users.users.${user} = {
      isNormalUser = true;
      inherit uid;
    };
    services.getty.autologinUser = user;
    environment.loginShellInit = ''
      if [ "$(tty)" = /dev/tty1 ]; then
        exec ${session.command} > /tmp/${compositor}.log 2>&1
      fi
    '';

    # No rextile-term on PATH: the module gives the daemon its package's path.
    environment.systemPackages = [
      pkgs.jq
      rex
      rexServer
      asUser
      isolatedAttic
      (pkgs.lib.hiPrio xdgOpen)
    ];
  };

  # Starts the test script.
  prelude = ''
    import json
    import time
    from contextlib import contextmanager

    named_subtest = subtest

    @contextmanager
    def subtest(name):
        """The driver's, which says how things stand when it fails."""
        with named_subtest(name):
            try:
                yield
            except Exception:
                for command in ["${session.state}", "rextile ls --json"]:
                    _, state = machine.execute(f"timeout 10 as-user {command} 2>&1")
                    print(f"at the failure, {command}:\n{state}")
                raise

    machine.wait_for_unit("multi-user.target")
    # Without KVM, QEMU emulates the CPU and everything takes many times longer.
    SLOW = 1 if machine.succeed("systemd-detect-virt").strip() == "kvm" else 10
    # For limits, which cost time only when they are reached: a busy machine is slow too.
    PATIENCE = 3 * SLOW
    print(f"timeouts scaled by {PATIENCE}")
    # Seconds between looks at what a test waits for.
    POLL = 0.1

    MONITOR_WIDTH = 1280
    MONITOR_HEIGHT = 800
    QEMU_LEFT_BUTTON = 1
    QEMU_RIGHT_BUTTON = 2

    def rex(args):
        return machine.succeed(f"as-user rex -S ${rexSocket} --autostart=false {args}")

    def rextile(args):
        return machine.succeed(f"as-user rextile {args}")

    def attic(args):
        return machine.succeed(f"as-user rex -S ${atticSocket} --autostart=false {args}")

    def rex_call(method, args):
        # Forgetting a host whose network dropped takes Rex longer than its CLI waits.
        return json.loads(rex(f"--timeout {30 * SLOW}s api call {method} '{json.dumps(args)}'"))

    def listing():
        return json.loads(rextile("ls --json"))

    def listed(label):
        """The session of this label, if any."""
        return next((s for s in listing()["sessions"] if s["label"] == label), None)

    def session_id(label):
        return listed(label)["session_id"]

    def hosts():
        """Whether each host is connected, by label."""
        return {h["label"]: h["connected"] for h in listing()["hosts"]}

    def menu(*picks, flags="", command="menu"):
        """Runs the menu, or another command that picks, whose picker picks each line of `picks` in turn."""
        lines = " ".join(f"'{p}'" for p in picks)
        machine.succeed(f"as-user sh -c \"printf '%s\\n' {lines} > /tmp/picks; : > /tmp/menu-entries\"")
        rextile(f"{flags} {command}")

    # What a check fails with while the window or block it looks at is yet to be there.
    NOT_YET = (AttributeError, KeyError, TypeError, StopIteration)

    def wait_for(check, what, timeout=10):
        deadline = time.monotonic() + timeout * PATIENCE

        def holds():
            try:
                return check(), None
            except NOT_YET as missing:
                return False, missing

        while True:
            held, missing = holds()
            if held:
                return
            if time.monotonic() >= deadline:
                raise AssertionError(f"timed out waiting for {what}") from missing
            time.sleep(POLL)

    def at_rest():
        """Until the daemon took in all that Rex and the window manager told, and did what that takes."""
        machine.succeed(f"as-user rextile settle --timeout {30 * PATIENCE}")

    def wait_for_daemon():
        machine.wait_until_succeeds("as-user rextile ls --json", timeout=30 * PATIENCE)

    def block_class(block):
        """The class, or app ID, of a block's window."""
        return "dev.rextile.b" + block.removeprefix("block:")

    HYPRCTL_UNANSWERED = 6

    def hyprctl(args):
        """Under load, Hyprland can close the socket with a request unread; hyprctl gives up."""
        for _ in range(3):
            status, out = machine.execute(f"as-user hyprctl {args}")
            if status != HYPRCTL_UNANSWERED:
                break
            time.sleep(1)
        assert status == 0 and out.strip() == "ok", f"hyprctl {args}: [{status}] {out}"

    def dispatch(lua):
        hyprctl(f"dispatch '{lua}'")

    def point(x, y):
        dispatch(f"hl.dsp.cursor.move({{ x = {x}, y = {y} }})")
        # The compositor tells clients of real motion only.
        machine.send_monitor_command("mouse_move 1 0")

    def start_session():
        """Waits for the compositor, and starts the Rex server."""
        machine.wait_until_succeeds("ls ${session.socket}", timeout=120 * PATIENCE)
        machine.succeed("as-user systemd-run --user --unit=rex-server rex-server")
        machine.wait_until_succeeds("test -S ${runtimeDir}/rex.sock", timeout=30 * PATIENCE)
  '';

  # Helpers to drag with the mouse, on Hyprland. Goes after the prelude.
  dragging = ''
    DRAG_STEPS = 12
    QEMU_AXIS_MAX = 0x7FFF
    # The first file's icon, from Thunar's corner.
    FIRST_ICON = (239, 111)

    def window(matches):
        clients = json.loads(machine.succeed("as-user hyprctl clients -j"))
        return next((c for c in clients if matches(c)), None)

    def thunar():
        return window(lambda c: c["class"] == "thunar")

    def empty_part(target):
        (x, y), (width, height) = target["at"], target["size"]
        return x + width * 2 // 3, y + height * 2 // 3

    def mouse(*events):
        assert machine.qmp_client
        # Typed as if all arguments were strings.
        machine.qmp_client.send("input-send-event", {"events": list(events)})  # ty: ignore[invalid-argument-type]

    def move(x, y):
        """Not with Hyprland's cursor.move: it leaves out an event that GTK waits for."""
        mouse(*(
            {"type": "abs", "data": {"axis": axis, "value": at * QEMU_AXIS_MAX // size}}
            for axis, at, size in [("x", x, MONITOR_WIDTH), ("y", y, MONITOR_HEIGHT)]
        ))

    def left_button(down):
        mouse({"type": "btn", "data": {"button": "left", "down": down}})

    def drag(start, end, before_drop=lambda: None):
        move(*start)
        time.sleep(SLOW)
        left_button(down=True)
        for step in range(1, DRAG_STEPS + 1):
            move(*(a + (b - a) * step // DRAG_STEPS for a, b in zip(start, end)))
            time.sleep(0.2 * SLOW)
        time.sleep(SLOW)
        before_drop()
        left_button(down=False)
  '';
}
