# NixOS VM test: files dragged with the mouse between Rex's file browser and Thunar, on this machine
# and with another. Run with `nix build .#checks.x86_64-linux.vm-drag -L`,
# or `vm-term-drag`.
{
  pkgs,
  rex,
  module,
  # Those of rextile-mount, which need FUSE.
  mountTests,
  terminal,
}:
let
  inherit (pkgs) lib;

  # What shows Rex's file browser on this machine. Ghostty 1.4 takes no part in drags: kitty
  # stands in for it.
  browser =
    machine:
    {
      ghostty = ''${lib.getExe pkgs.kitty} --class "$REXTILE_CLASS" rextile pane "$REX_SESSION" "$REX_BLOCK"'';
      rextile-term = lib.getExe' machine.services.rextile.term.package "rextile-term";
    }
    .${terminal};

  base = import ./base.nix {
    inherit
      pkgs
      rex
      module
      terminal
      ;
  };

  # Not a socket, so rextile takes its files for another machine's.
  remoteUrl = "http://127.0.0.1:7999";
  remoteServer = pkgs.writeShellScript "remote-server" ''
    mkdir -p /tmp/remote/state
    : > /tmp/remote/init.lua
    exec rex server run --listen ${remoteUrl} --allow-anonymous --state-dir /tmp/remote/state \
      --config /tmp/remote/init.lua
  '';
in
pkgs.testers.runNixOSTest {
  name = "rextile-vm-drag-${terminal}";

  nodes.machine =
    { config, ... }:
    {
      imports = [ base.machine ];
      services.rextile = {
        enable = true;
        mount.enable = true;
        settings = {
          server = base.rexSocket;
          programs = {
            "com.superlogical.fs.browser" = browser config;
          };
        };
      };
      # Rex takes no uploads when the disk has little room left.
      virtualisation.diskSize = 4096;
      environment.systemPackages = [ pkgs.thunar ];
    };

  testScript =
    { nodes, ... }:
    let
      remoteConfig = pkgs.writeText "remote.toml" ''
        server = "${remoteUrl}"
        terminal = "${lib.getExe pkgs.ghostty}"

        [programs]
        "com.superlogical.fs.browser" = '${browser nodes.machine}'
      '';
    in
    ''
      ${base.prelude}
      start_session()
      wait_for_daemon()

      with subtest("rextile-mount leaves nothing behind"):
          ran = machine.succeed(
              "for tests in ${mountTests}/tests/*; do"
              "  as-user env HEGEL_TEST_CASES=50 $tests --ignored 2>&1 || exit 1; done"
          )
          assert "5 passed" in ran, ran

      import re

      BROWSER = "com.superlogical.fs.browser"
      OUTBOX = "/tmp/outbox"
      INBOX = "/tmp/inbox"
      DISK_BYTES = 11 << 20
      DRAG_STEPS = 12
      MONITOR_HEIGHT = 800
      QEMU_AXIS_MAX = 0x7FFF
      # The first file's icon, from Thunar's corner.
      FIRST_ICON = (239, 111)

      def window(matches):
          clients = json.loads(machine.succeed("as-user hyprctl clients -j"))
          return next((c for c in clients if matches(c)), None)

      def browser():
          return window(lambda c: c["class"].startswith("dev.rextile.b") and OUTBOX in c["title"])

      def thunar():
          return window(lambda c: c["class"] == "thunar")

      def fill_outbox():
          machine.succeed(
              f"rm -rf {OUTBOX} {INBOX}",
              f"as-user mkdir -p {OUTBOX}/photos {INBOX}",
              f"as-user sh -c 'echo hello > {OUTBOX}/notes.txt; echo sea > {OUTBOX}/photos/beach.txt'",
              f"as-user sh -c 'head -c {DISK_BYTES} /dev/urandom > {OUTBOX}/disk.img'",
          )

      # Runs `rex` for the server whose folder shows.
      on_server = ""

      def show(server, unit):
          """Opens the outbox in the browser, with Thunar beside it."""
          global on_server
          fill_outbox()
          on_server = f"as-user rex -S {server} --autostart=false"
          machine.succeed(f"{on_server} new files")
          options = json.dumps({"working_dir": OUTBOX})
          machine.succeed(f"{on_server} block new -s files {BROWSER} '{options}'")
          machine.wait_until_succeeds("as-user rextile ls | grep -q files", timeout=30 * PATIENCE)
          rextile("show files")
          wait_for(browser, "the browser", 60)

          machine.succeed(
              f"as-user systemd-run --user --unit={unit} -E WAYLAND_DISPLAY thunar {INBOX}"
          )
          wait_for(thunar, "Thunar", 60)
          # Neither tells when it has drawn its files.
          time.sleep(3 * SLOW)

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

      def block_of(source):
          return "block:" + source["class"].removeprefix("dev.rextile.b")

      def screen():
          return machine.succeed(f"{on_server} capture -b {block_of(browser())}")

      def lists(name):
          """Whether the browser lists a file, with its size: a message may name it too."""
          return re.search(rf"{re.escape(name)} +\d", screen())

      def row_of(name, source):
          """Where the browser lists a file, in pixels from its top."""
          lines = screen().rstrip("\n").split("\n")
          line = next(i for i, line in enumerate(lines) if name in line)
          return (2 * line + 1) * source["size"][1] // (2 * len(lines))

      def drag_out(name, before_drop=lambda: None):
          """Drags a file from the browser into Thunar."""
          source, target = browser(), thunar()
          assert source and target
          x, y = source["at"]
          drag((x + 80, y + row_of(name, source)), empty_part(target), before_drop)

      def drag_in():
          """Drags Thunar's first file into the browser."""
          source, target = thunar(), browser()
          assert source and target
          (x, y), (right, down) = source["at"], FIRST_ICON
          drag((x + right, y + down), empty_part(target))

      def arrives(name, content, folder=INBOX):
          machine.wait_until_succeeds(
              f"test \"$(sha256sum < {folder}/{name})\" = '{content}'", timeout=20 * PATIENCE
          )

      def content(name):
          return machine.succeed(f"sha256sum < {OUTBOX}/{name}").strip()

      with subtest("a file of this machine is dragged into Thunar"):
          show("${base.rexSocket}", "inbox")
          notes = content("notes.txt")
          drag_out("notes.txt")
          arrives("notes.txt", notes)
          # Thunar would move it if offered to.
          time.sleep(SLOW)
          assert content("notes.txt") == notes

      with subtest("a file is dragged from Thunar into this machine's folder"):
          machine.succeed(f"rm -f {OUTBOX}/notes.txt")
          time.sleep(SLOW)
          drag_in()
          arrives("notes.txt", notes, OUTBOX)
          # The browser copies, where Thunar moves.
          machine.succeed(f"test -e {INBOX}/notes.txt")

      with subtest("the browser shows another machine's files"):
          machine.succeed("as-user systemctl --user stop rextile inbox")
          while left := browser():
              address = left["address"]
              dispatch(f'hl.dsp.window.close({{ window = "address:{address}" }})')
              time.sleep(SLOW)
          machine.succeed("as-user systemd-run --user --unit=remote-server ${remoteServer}")
          machine.wait_until_succeeds("curl -s ${remoteUrl}", timeout=30 * PATIENCE)
          machine.succeed(
              "as-user systemd-run --user --unit=rextile-remote"
              " rextile --config ${remoteConfig} daemon"
          )
          show("${remoteUrl}", "inbox-remote")

      COPIES = "find /home/alice/.cache/rextile -type f"

      def nothing_copied():
          """Though the other app knows of the file by now."""
          machine.succeed("ls /run/user/*/rextile | grep -q drag-")
          assert machine.execute(COPIES)[1] == ""

      with subtest("a small file of another machine is dragged into Thunar"):
          notes = content("notes.txt")
          drag_out("notes.txt")
          arrives("notes.txt", notes)
          # Thunar got a copy.
          assert content("notes.txt") == notes

      with subtest("a file is dragged from Thunar to another machine"):
          machine.succeed(f"rm {OUTBOX}/notes.txt")
          machine.succeed(f"{on_server} send-key -b {block_of(browser())} shift+r")
          wait_for(lambda: not lists("notes.txt"), "the browser to forget it")
          drag_in()
          wait_for(lambda: lists("notes.txt"), "the browser to list it")
          arrives("notes.txt", notes, OUTBOX)
          machine.succeed(f"test -e {INBOX}/notes.txt")

      with subtest("a folder of another machine is dragged into Thunar"):
          beach = content("photos/beach.txt")
          drag_out("photos")
          arrives("photos/beach.txt", beach)
          assert content("photos/beach.txt") == beach

      with subtest("a big file is copied once it is dropped"):
          disk = content("disk.img")
          machine.succeed("as-user pkill rextile-mount")
          machine.wait_until_fails("ls /home/alice/.cache/rextile/drag-*", timeout=20 * PATIENCE)
          # For the copy to take a few seconds.
          machine.succeed("tc qdisc add dev lo root netem rate 20mbit")
          drag_out("disk.img", before_drop=nothing_copied)

          def part():
              sizes = machine.execute(f"find {INBOX} -type f -name '*disk*' -printf '%s\\n'")[1].split()
              return any(DISK_BYTES // 10 < int(size) < DISK_BYTES for size in sizes)

          wait_for(part, "a part of it in Thunar's folder")
          machine.screenshot("copying")
          machine.succeed("tc qdisc del dev lo root")
          arrives("disk.img", disk)
          assert content("disk.img") == disk
          machine.screenshot("dropped")
          machine.succeed("as-user pkill rextile-mount")

      with subtest("a cancelled drag leaves no mount"):
          source = browser()
          assert source
          x, y = source["at"]
          # The browser takes none of its own.
          drag((x + 80, y + row_of("notes.txt", source)), empty_part(source))
          machine.wait_until_fails("pgrep -x rextile-mount", timeout=20 * PATIENCE)

      with subtest("a drop outlives the browser's window"):
          machine.succeed(f"rm {INBOX}/notes.txt")
          drag_out("notes.txt")
          arrives("notes.txt", notes)
          source = browser()
          assert source
          address = source["address"]
          dispatch(f'hl.dsp.window.close({{ window = "address:{address}" }})')
          wait_for(lambda: not browser(), "the window to close")
          time.sleep(SLOW)
          machine.succeed("pgrep -x rextile-mount", "ls /home/alice/.cache/rextile/drag-*/notes.txt")

      with subtest("the mounts go with their copies"):
          machine.succeed("as-user pkill rextile-mount")
          machine.wait_until_fails("mount | grep -q rextile/drag-", timeout=20 * PATIENCE)
          assert machine.execute(COPIES)[1] == ""

    '';
}
