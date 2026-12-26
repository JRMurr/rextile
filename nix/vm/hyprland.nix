# NixOS VM test: Hyprland, a terminal, a Rex server and the rextile daemon in QEMU, checking
# the daemon's behavior. Run with `nix build .#checks.x86_64-linux.vm-hyprland -L`;
# `.driverInteractive` gives a Python shell into the running VM.
{
  pkgs,
  rex,
  module,
  terminal,
}:
let
  base = import ./base.nix {
    inherit
      pkgs
      rex
      module
      terminal
      ;
  };
  inherit (base)
    runtimeDir
    rexSocket
    menuConfig
    atticSocket
    stubPicker
    ;

  # A second server, as another machine's would be; reached over its socket.
  atticServer = pkgs.writeShellScriptBin "attic-server" ''
    mkdir -p /tmp/attic/state
    : > /tmp/attic/init.lua
    exec rex server run --listen "${atticSocket}" --state-dir /tmp/attic/state \
      --extra-listen http://127.0.0.1:${toString atticHttpPort} --allow-anonymous \
      --config /tmp/attic/init.lua
  '';
  # Its plain HTTP listener behind TLS, as Tailscale Serve puts a tailnet server.
  atticHttpPort = 8080;
  atticTlsPort = 8443;
  atticName = "attic.test";
  atticCerts = pkgs.runCommand "attic-certs" { nativeBuildInputs = [ pkgs.openssl ]; } ''
    mkdir $out
    openssl req -x509 -newkey rsa:2048 -nodes -keyout ca.key -out $out/ca.pem -days 3650 \
      -subj /CN=rextile-test-ca
    openssl req -newkey rsa:2048 -nodes -keyout $out/key.pem -out server.csr -subj /CN=${atticName}
    printf 'subjectAltName=DNS:${atticName}\n' > ext
    openssl x509 -req -in server.csr -CA $out/ca.pem -CAkey ca.key -CAcreateserial \
      -out $out/cert.pem -days 3650 -extfile ext
  '';
  atticTls = pkgs.writeShellScriptBin "attic-tls" ''
    exec socat OPENSSL-LISTEN:${toString atticTlsPort},cert=${atticCerts}/cert.pem,key=${atticCerts}/key.pem,verify=0,fork,reuseaddr \
      TCP:127.0.0.1:${toString atticHttpPort}
  '';

  # A stand-in for rofi: answers each prompt from the next line of /tmp/picks, picking the first
  # entry that contains it, or typing it when none does. Logs the entries it was shown.
  # A session with one pane on the left, at 30%, and two stacked on the right.
  shellBlock = {
    block.flavor = "com.superlogical.terminal.shell";
  };
  mirroredSession = pkgs.writeText "mirrored.json" (
    builtins.toJSON {
      label = "mirrored";
      initial_windows = [
        {
          layout.split = {
            direction = "horizontal";
            ratio = 0.3;
            before = shellBlock;
            after.split = {
              direction = "vertical";
              before = shellBlock;
              after = shellBlock;
            };
          };
        }
      ];
    }
  );

  # Opens the given pane 40 times, typing into each from the start.
  typeWhileConnecting = pkgs.writeText "type-while-connecting" ''
    for batch in 1 2 3 4; do
      for pane in $(seq 10); do
        while sleep 0.001 && echo 2> /dev/null; do :; done |
          timeout 1 script -qfc "stty cols 100 rows 30; $1" /tmp/typed-$batch-$pane.out > /dev/null &
      done
      wait
    done
  '';
in
pkgs.testers.runNixOSTest {
  name = "rextile-vm-hyprland-${terminal}";

  nodes.machine =
    { ... }:
    {
      imports = [ base.machine ];

      security.pki.certificateFiles = [ "${atticCerts}/ca.pem" ];
      networking.hosts."127.0.0.1" = [ atticName ];

      services.rextile = {
        enable = true;
        settings = {
          server = rexSocket;
          menu = "${stubPicker}";
          # Room for Ghostty under QEMU without KVM; see SLOW.
          spawn_timeout_secs = 300;
          hook = "line=$(cat); echo \"$REXTILE_EVENT $line\" >> /tmp/hook.log";
        };
      };

      environment.systemPackages = [
        pkgs.socat
        atticServer
        atticTls
        pkgs.iptables
        pkgs.openssl
        (pkgs.python3.withPackages (ps: [ ps.websockets ]))
      ];
    };

  testScript =
    { nodes, ... }:
    ''
      ${base.prelude}
      import re
      import shlex

      def tab(label):
          window = listed(label)["windows"][0]
          window["panes"] = window["blocks"]
          window["blocks"] = [pane["block_id"] for pane in window["panes"]]
          return window

      def panes():
          """Our windows, as (block class, workspace)."""
          clients = json.loads(machine.succeed("as-user hyprctl clients -j"))
          return sorted(
              (c["class"], c["workspace"]["name"]) for c in clients if c["class"].startswith("dev.rextile.b")
          )

      def wait_panes(count, timeout=30):
          machine.wait_until_succeeds(
              f"as-user hyprctl clients -j | jq -e '[.[] | select(.class | startswith(\"dev.rextile.b\"))] | length == {count}'",
              timeout=timeout * PATIENCE,
          )

      def geometry():
          """Our windows' rectangles, (x, y, width, height), by block."""
          clients = json.loads(machine.succeed("as-user hyprctl clients -j"))
          return {
              "block:" + c["class"].removeprefix("dev.rextile.b"): (*c["at"], *c["size"])
              for c in clients
              if c["class"].startswith("dev.rextile.b")
          }

      def rex_layout(label):
          """The tab's tiled layout, as session.view gives it."""
          view = rex_call("session.view", {"session_id": session_id(label)})
          return next(l for l in view["windows"][0]["layers"] if l["kind"] == "tiled")["layout"]

      def rex_leaves(node):
          if "block_id" in node:
              return [node["block_id"]]
          return rex_leaves(node["split"]["before"]) + rex_leaves(node["split"]["after"])

      def focus(block):
          dispatch(f'hl.dsp.focus({{ window = "class:{block_class(block)}" }})')

      def focused_class():
          """The class of the focused window."""
          return json.loads(machine.succeed("as-user hyprctl activewindow -j")).get("class")

      def wait_share(block, share):
          """Until the block's window takes `share` of the width."""
          machine.wait_until_succeeds(
              f"as-user hyprctl clients -j | jq -e '.[] | select(.class == \"{block_class(block)}\")"
              f" | (.size[0] / {MONITOR_WIDTH} - {share}) | fabs < 0.03'",
              timeout=10 * PATIENCE,
          )

      SHELL = json.loads("""${builtins.toJSON shellBlock}""")

      def shown_special():
          monitors = json.loads(machine.succeed("as-user hyprctl monitors -j"))
          return monitors[0]["specialWorkspace"]["name"]

      start_session()

      # Without HYPRLAND_INSTANCE_SIGNATURE in the systemd environment, as when the
      # session target is reached before Hyprland's environment is imported: the daemon
      # finds the instance itself.
      machine.succeed("as-user systemctl --user unset-environment HYPRLAND_INSTANCE_SIGNATURE")
      machine.succeed("as-user systemctl --user start rextile")
      wait_for_daemon()

      rex("new work")
      machine.wait_until_succeeds("as-user rextile ls | grep -q work", timeout=10 * PATIENCE)
      work = tab("work")
      first = work["blocks"][0]
      workspace = "special:" + work["workspace"]

      with subtest("a session's panes open only once it is shown"):
          assert panes() == [], panes()
          rextile("toggle work")
          wait_panes(1)
          assert shown_special() == workspace, shown_special()
          assert panes()[0][1] == workspace, panes()
          wait_for(lambda: json.loads(machine.succeed("as-user hyprctl activewindow -j")).get("class") == block_class(first), "the pane to take focus")

      with subtest("a split opens a window in the same workspace"):
          started = time.monotonic()
          rex(f"split -b {first}")
          wait_panes(2)
          print(f"split to window: {time.monotonic() - started:.2f}s")
          assert all(ws == workspace for _, ws in panes()), panes()
          machine.screenshot("shown")

      with subtest("toggle hides the workspace and keeps its windows"):
          rextile("toggle work")
          machine.wait_until_succeeds("as-user hyprctl monitors -j | jq -e '.[0].specialWorkspace.name == \"\"'", timeout=30 * PATIENCE)
          assert len(panes()) == 2, panes()

      with subtest("toggle without a target brings back the last tab"):
          rextile("toggle")
          machine.wait_until_succeeds(f"as-user hyprctl monitors -j | jq -e '.[0].specialWorkspace.name == \"{workspace}\"'", timeout=30 * PATIENCE)
          rextile("toggle")
          machine.wait_until_succeeds("as-user hyprctl monitors -j | jq -e '.[0].specialWorkspace.name == \"\"'", timeout=30 * PATIENCE)

      with subtest("each window's title names its session, tab and block"):
          machine.wait_until_succeeds(
              "as-user hyprctl clients -j | jq -e '[.[] | select(.class | startswith(\"dev.rextile.b\")) | .title | startswith(\"work · \")] | (length > 0) and all'",
              timeout=10 * PATIENCE,
          )

      with subtest("exiting a pane's shell removes its window"):
          second = next(b for b in tab("work")["blocks"] if b != first)
          rex(f"send -b {second} --submit exit")
          wait_panes(1)

      with subtest("a restarted daemon adopts windows instead of spawning more"):
          machine.succeed("as-user systemctl --user restart rextile")
          wait_for_daemon()
          time.sleep(3 * SLOW)
          assert len(panes()) == 1, panes()
          rex(f"split -b {first}")
          wait_panes(2)

      with subtest("the last tab outlasts the daemon and its windows, as over a reboot"):
          rextile("hide work")
          machine.succeed("as-user systemctl --user stop rextile")
          for window, _ in panes():
              dispatch(f'hl.dsp.window.close({{ window = "class:{window}" }})')
          wait_panes(0)
          machine.succeed("as-user systemctl --user start rextile")
          machine.wait_until_succeeds("as-user rextile ls | grep -q work", timeout=30 * PATIENCE)
          rextile("toggle")
          assert shown_special() == "special:" + tab("work")["workspace"], shown_special()
          wait_panes(2)

      with subtest("split opens a shell below the focused window, focused"):
          before = set(geometry())
          focus(first)
          rextile("split down")
          wait_panes(3)
          rects = geometry()
          new = next(b for b in rects if b not in before)
          (fx, fy, _, _), (nx, ny, _, _) = rects[first], rects[new]
          assert nx == fx and ny > fy, rects
          active = json.loads(machine.succeed("as-user hyprctl activewindow -j"))
          assert active["class"] == block_class(new), active

      with subtest("each pane owns only its own block"):
          # Owning a block is what makes a pane's resizes apply.
          def owner(block):
              return rex_call("com.superlogical.terminal.size", {
                  "session_id": session_id("work"), "block_id": block, "args": {},
              })["owner"]
          assert owner(first) != owner(new), (owner(first), owner(new))

      def hold_blocks():
          """Another client takes every block in `work`; its client ID."""
          machine.succeed("rm -f /tmp/holder-id; as-user systemctl --user stop holder || true")
          machine.succeed(
              "as-user systemd-run --user --unit=holder python3 ${./hold-blocks.py} "
              f"${runtimeDir}/rex.sock {session_id('work')} /tmp/holder-id"
          )
          machine.wait_until_succeeds("test -s /tmp/holder-id", timeout=10 * PATIENCE)
          holder = machine.succeed("cat /tmp/holder-id")
          assert owner(first) == holder and owner(new) == holder, (owner(first), owner(new))
          return holder

      with subtest("a pane takes its block back when its window resizes"):
          holder = hold_blocks()
          rex_call("session.resize_pane", {
              "session_id": session_id("work"), "direction": "vertical",
              "before_block_id": first, "after_block_id": new, "ratio": 0.3,
          })
          wait_for(lambda: holder not in (owner(first), owner(new)), "both panes to take their blocks")

      with subtest("a pane takes its block back when its window gains focus"):
          holder = hold_blocks()
          focus(first)
          wait_for(lambda: owner(first) != holder, "the focused pane to take its block")
          assert owner(new) == holder, owner(new)
          machine.succeed("as-user systemctl --user stop holder")

      with subtest("close kills the focused pane's block"):
          before = len(panes())
          focus(new)
          rextile("close")
          wait_panes(before - 1)
          blocks = tab("work")["blocks"]
          assert new not in blocks and first in blocks, blocks

      with subtest("Rex-aware binds act on Rex in a Rex tab, and as before elsewhere"):
          binds = "${nodes.machine.services.rextile.package}/share/rextile/binds.lua"
          hyprctl(f"eval 'rex = dofile(\"{binds}\")'")
          key = 'rex.either(rex.split("down"), hl.dsp.exec_cmd("touch /tmp/other"))()'
          before = len(panes())
          focus(first)
          hyprctl(f"eval '{key}'")
          wait_panes(before + 1)
          machine.fail("test -e /tmp/other")

          rextile("hide work")
          hyprctl(f"eval '{key}'")
          machine.wait_until_succeeds("test -e /tmp/other", timeout=10 * PATIENCE)
          assert len(panes()) == before + 1, panes()

      with subtest("a pane's window closes unasked, and its program lives on"):
          rex(f"send -b {first} --submit 'sleep 4242'")
          machine.wait_until_succeeds("pgrep -f '^sleep 4242'", timeout=10 * PATIENCE)

          def address():
              clients = json.loads(machine.succeed("as-user hyprctl clients -j"))
              return next((c["address"] for c in clients if c["class"] == block_class(first)), None)

          # By address: the daemon may open the block again in a new window.
          closing = address()
          dispatch(f'hl.dsp.window.close({{ window = "address:{closing}" }})')
          wait_for(lambda: address() != closing, "the window to close")
          machine.succeed("pgrep -f '^sleep 4242'")
          assert first in tab("work")["blocks"], tab("work")

      def workspace_of(block):
          clients = json.loads(machine.succeed("as-user hyprctl clients -j"))
          return next((c["workspace"]["name"] for c in clients if c["class"] == block_class(block)), None)

      with subtest("back returns a pane moved to a plain workspace to its tab, shown"):
          rextile("show work")
          home = "special:" + tab("work")["workspace"]
          wait_for(lambda: workspace_of(first) == home, "the pane at home")
          dispatch(f'hl.dsp.window.move({{ workspace = "3", window = "class:{block_class(first)}" }})')
          wait_for(lambda: workspace_of(first) == "3", "the pane to stray")
          focus(first)
          rextile("back")
          wait_for(lambda: workspace_of(first) == home, "the pane to come back")
          assert shown_special() == home, shown_special()
          machine.succeed("pgrep -f '^sleep 4242'")

      with subtest("undo-close brings back a closed pane, its program still running"):
          before = tab("work")["blocks"]
          focus(first)
          rextile("close")
          wait_for(lambda: workspace_of(first) is None, "the window to close")
          assert first not in tab("work")["blocks"], tab("work")
          machine.succeed("pgrep -f '^sleep 4242'")

          rextile("undo-close")
          wait_for(lambda: workspace_of(first) == home, "the window to come back")
          assert tab("work")["blocks"] == before, tab("work")
          assert shown_special() == home, shown_special()
          machine.succeed("pgrep -f '^sleep 4242'")

      with subtest("undo-close brings back a tab closed with its only pane"):
          rextile("new lone")
          lone = tab("lone")
          wait_for(lambda: workspace_of(lone["blocks"][0]) is not None, "the lone pane")
          focus(lone["blocks"][0])
          rextile("close")
          wait_for(lambda: workspace_of(lone["blocks"][0]) is None, "the lone window to close")
          rextile("undo-close")
          wait_for(lambda: workspace_of(lone["blocks"][0]) == "special:" + lone["workspace"], "the lone tab")
          rextile("kill lone")
          wait_for(lambda: workspace_of(lone["blocks"][0]) is None, "the lone session to go")

      # rextile-term holds every pane in one process, which is never killed.
      if "${terminal}" == "ghostty":
          with subtest("a frozen terminal goes with its session"):
              rextile("new frozen")
              [block] = tab("frozen")["blocks"]
              wait_for(lambda: workspace_of(block) is not None, "the pane to freeze")
              clients = json.loads(machine.succeed("as-user hyprctl clients -j"))
              [pid] = [c["pid"] for c in clients if c["class"] == block_class(block)]
              machine.succeed(f"kill -STOP {pid}")
              rextile("kill frozen")
              wait_for(lambda: workspace_of(block) is None, "the frozen window to go", 20)
              machine.succeed("as-user journalctl --user -u rextile | grep -q 'ignored being closed'")

      with subtest("killing the session leaves no windows"):
          rex("kill work")
          wait_panes(0)

      with subtest("a session opens in Rex's arrangement"):
          rex("api call session.create \"$(cat ${mirroredSession})\"")
          machine.wait_until_succeeds("as-user rextile ls | grep -q mirrored", timeout=10 * PATIENCE)
          left, top_right, bottom_right = tab("mirrored")["blocks"]
          rextile("show mirrored")
          wait_panes(3, timeout=60)
          machine.wait_until_succeeds(
              f"as-user hyprctl clients -j | jq -e '.[] | select(.class == \"{block_class(left)}\") | .size[0] < 640'",
              timeout=10 * PATIENCE,
          )
          rects = geometry()
          print(rects)
          (lx, ly, lw, lh), (tx, ty, tw, th), (bx, by, bw, bh) = (
              rects[left], rects[top_right], rects[bottom_right]
          )
          assert lx < tx and tx == bx, rects
          assert ty < by, rects
          assert lh > th and lh > bh, rects
          assert abs(lw / MONITOR_WIDTH - 0.3) < 0.05, rects
          machine.screenshot("mirrored")

      with subtest("a split below a block opens below its window"):
          rex(f"split --split below -b {left}")
          wait_panes(4)
          rects = geometry()
          new = next(b for b in rects if b not in (left, top_right, bottom_right))
          (lx, ly, lw, lh), (nx, ny, nw, nh) = rects[left], rects[new]
          assert nx == lx and ny > ly, rects

      with subtest("a block floated in Rex floats where Rex has it, and tiles again"):
          rex_call("session.create", {"label": "floats", "initial_windows": [{"layout": {
              "split": {"direction": "horizontal", "before": SHELL, "after": SHELL},
          }}]})
          machine.wait_until_succeeds("as-user rextile ls | grep -q floats", timeout=10 * PATIENCE)
          stays, floated = tab("floats")["blocks"]
          before = len(panes())
          rextile("show floats")
          wait_panes(before + 2, timeout=60)
          ids = {"session_id": session_id("floats")}

          def client(block):
              clients = json.loads(machine.succeed("as-user hyprctl clients -j"))
              return next((c for c in clients if c["class"] == block_class(block)), None)

          def floats_at(block, area):
              """Whether the block's window floats in this part of the monitor, which has no bar."""
              c = client(block)
              if not (c and c["floating"]):
                  return False
              size = (MONITOR_WIDTH, MONITOR_HEIGHT) * 2
              return all(abs(is_ / of - want) < 0.02 for is_, of, want in zip(c["at"] + c["size"], size, area))

          floated_at = [0.2, 0.2, 0.5, 0.5]
          address = client(floated)["address"]
          rex_call("session.float_block", ids | {"block_id": floated, "bounds": floated_at})
          wait_for(lambda: floats_at(floated, floated_at), "the block to float")
          assert client(floated)["address"] == address, "in another window"
          assert not client(stays)["floating"] and client(stays)["size"][0] > MONITOR_WIDTH * 0.9, client(stays)

          # A layer of two, in front of it.
          layer = rex_call("session.new_layer", ids | {"bounds": [0.4, 0.4, 0.6, 0.4], "layout": {
              "split": {"direction": "horizontal", "ratio": 0.5, "before": SHELL, "after": SHELL},
          }})
          left_half, right_half = layer["block_ids"]
          wait_for(lambda: floats_at(left_half, [0.4, 0.4, 0.3, 0.4]), "the layer's left half", 60)
          wait_for(lambda: floats_at(right_half, [0.7, 0.4, 0.3, 0.4]), "the layer's right half", 60)
          time.sleep(1 * SLOW)  # For Ghostty to draw.
          machine.screenshot("floats")

          def shelved(block):
              return client(block)["workspace"]["name"] == "special:rex-minimized"

          def order():
              """The floating windows' classes, from back to front."""
              clients = json.loads(machine.succeed("as-user hyprctl clients -j"))
              return [c["class"] for c in clients if c["floating"]]

          low, *halves = [block_class(b) for b in (floated, left_half, right_half)]
          wait_for(lambda: order() == [low, *halves], "the layer to be in front")
          rex_call("session.lower_layer", ids | {"layer_id": layer["layer_id"]})
          wait_for(lambda: order() == [*halves, low], "the layer to be behind")

          # A hidden tab follows too, and stays hidden.
          rextile("hide floats")
          rex_call("session.resize_layer", ids | {"layer_id": layer["layer_id"], "bounds": [0.0, 0.5, 0.6, 0.4]})
          wait_for(lambda: floats_at(left_half, [0.0, 0.5, 0.3, 0.4]), "the layer to move, hidden")
          assert client(left_half)["workspace"]["name"] == "special:" + tab("floats")["workspace"], client(left_half)
          assert shown_special() == "", shown_special()
          rextile("show floats")
          rex_call("session.resize_layer", ids | {"layer_id": layer["layer_id"], "bounds": [0.4, 0.4, 0.6, 0.4]})
          wait_for(lambda: floats_at(left_half, [0.4, 0.4, 0.3, 0.4]), "the layer to move back")

          rex_call("session.set_layer_state", ids | {"layer_id": layer["layer_id"], "state": "minimized"})
          wait_for(lambda: shelved(left_half) and shelved(right_half), "the layer to minimize")
          assert shown_special() == "special:" + tab("floats")["workspace"], shown_special()
          rex_call("session.resize_layer", ids | {"layer_id": layer["layer_id"], "bounds": [0.3, 0.5, 0.6, 0.4]})
          assert left_half in tab("floats")["blocks"], tab("floats")
          rex_call("session.set_layer_state", ids | {"layer_id": layer["layer_id"], "state": "normal"})
          wait_for(lambda: floats_at(left_half, [0.3, 0.5, 0.3, 0.4]), "the layer to be back, where it moved")

          rex_call("session.move_block", ids | {
              "block_id": floated, "anchor_block_id": stays, "direction": "vertical", "side": "after",
          })
          wait_for(lambda: client(floated)["floating"] is False, "the block to tile")
          wait_for(lambda: client(floated)["at"][1] > client(stays)["at"][1], "it to be below")

          key = 'rex.either(rex.float(), hl.dsp.exec_cmd("touch /tmp/not-rex"))()'
          was = rex_layout("floats")["split"]
          focus(floated)
          hyprctl(f"eval '{key}'")
          wait_for(lambda: floats_at(floated, [0.2, 0.2, 0.6, 0.6]), "the key to float it")
          focus(floated)
          def focused():
              return json.loads(machine.succeed("as-user hyprctl activewindow -j")).get("class")

          def restored(why):
              wait_for(lambda: floats_at(floated, [0.2, 0.2, 0.6, 0.6]), f"it to be restored, {why}")
              wait_for(lambda: focused() == block_class(floated), f"it to take focus, {why}")
              assert client(floated)["address"] == window, "a new window"
              assert client(floated)["workspace"]["name"] == shown_special(), client(floated)

          window = client(floated)["address"]
          rextile("minimize")
          wait_for(lambda: shelved(floated), "it to minimize")
          wait_for(lambda: focused() != block_class(floated), "it to lose the focus")
          [hidden] = tab("floats")["minimized"]
          assert [b["block_id"] for b in hidden["blocks"]] == [floated], hidden
          rextile("restore")
          restored("by key")

          # From another tab, by ID, as the menu and bars do.
          rextile("minimize")
          rextile("show mirrored")
          rextile(f"show {hidden['layer_id']}")
          restored("from another tab")
          assert tab("floats")["minimized"] == [], tab("floats")
          hyprctl(f"eval '{key}'")
          wait_for(lambda: client(floated)["floating"] is False, "the key to tile it")
          back = rex_layout("floats")["split"]
          assert [back[k] for k in ("direction", "ratio")] == [was[k] for k in ("direction", "ratio")], back
          assert rex_leaves({"split": back}) == rex_leaves({"split": was}), back
          machine.fail("test -e /tmp/not-rex")

          # The shelf outlasts the daemon.
          hyprctl(f"eval '{key}'")
          wait_for(lambda: floats_at(floated, [0.2, 0.2, 0.6, 0.6]), "the key to float it again")
          focus(floated)
          rextile("minimize")
          wait_for(lambda: shelved(floated), "it to minimize again")
          machine.succeed("as-user systemctl --user restart rextile")
          wait_for_daemon()
          wait_for(lambda: listed("floats") and tab("floats")["minimized"], "the daemon to read it")
          assert shelved(floated), client(floated)
          rextile("show floats")
          rextile("restore")
          restored("by a new daemon")
          hyprctl(f"eval '{key}'")
          wait_for(lambda: client(floated)["floating"] is False, "the key to tile it again")

          # The tab is kept when all of it floats.
          for block in (stays, floated):
              rex_call("session.float_block", ids | {"block_id": block, "bounds": [0.0, 0.0, 0.5, 0.5]})
              wait_for(lambda: floats_at(block, [0.0, 0.0, 0.5, 0.5]), "a last block to float")
          assert shown_special() == "special:" + tab("floats")["workspace"], shown_special()
          rextile("kill floats")
          wait_panes(before)
          rextile("show mirrored")

      with subtest("a pane zoomed in Rex fills its tab, and the other way round"):
          rex_call("session.create", {"label": "zooms", "initial_windows": [{"layout": {
              "split": {"direction": "horizontal", "before": SHELL, "after": SHELL},
          }}]})
          machine.wait_until_succeeds("as-user rextile ls | grep -q zooms", timeout=10 * PATIENCE)
          here, there = tab("zooms")["blocks"]
          ids = {"session_id": session_id("zooms")}

          def zoomed_in_rex():
              window = rex_call("session.view", ids)["windows"][0]
              return window.get("zoomed_block_id") or window.get("tiled_zoomed_block_id")

          def fills(block):
              """Whether the block's window, alone, fills the tab; without one, whether none does."""
              filling = [b for b in (here, there) if (c := client(b)) and c["fullscreen"] == 1]
              if filling != ([block] if block else []):
                  return False
              # With the focus: keys go where the user looks.
              return not block or client(block)["size"][0] > MONITOR_WIDTH * 0.9 and client(block)["focusHistoryID"] == 0

          def agree(block, what):
              wait_for(lambda: fills(block) and zoomed_in_rex() == block, what, 60)
              # What follows changes nothing.
              time.sleep(1)
              assert fills(block) and zoomed_in_rex() == block, (what, zoomed_in_rex(), client(here), client(there))

          # Before its windows open.
          rex_call("session.zoom_block", ids | {"block_id": here, "zoom": True})
          rextile("show zooms")
          wait_for(lambda: client(here) and client(there), "both windows", 60)
          agree(here, "a tab zoomed before it was shown")
          machine.screenshot("zoomed")
          rex_call("session.zoom_block", ids | {"block_id": there, "zoom": True})
          agree(there, "Rex zooming the other")
          rex_call("session.zoom_block", ids | {"block_id": there, "zoom": False})
          agree(None, "Rex restoring it")

          focus(here)
          dispatch('hl.dsp.window.fullscreen({ mode = "maximized" })')
          agree(here, "a maximize in Hyprland")
          focus(there)
          agree(None, "focus on the other pane")
          rextile("zoom")
          agree(there, "rextile zoom")
          rextile("zoom")
          agree(None, "rextile zoom again")

          # While hidden.
          rextile("hide zooms")
          rex_call("session.zoom_block", ids | {"block_id": here, "zoom": True})
          rextile("show zooms")
          agree(here, "a tab zoomed while hidden")
          rextile("hide zooms")
          rextile("show zooms")
          agree(here, "the zoomed tab shown again")

          # A new pane takes the focus, in Rex too.
          rextile("split right")
          agree(None, "a split beside the zoomed pane")

          area = [0.2, 0.2, 0.5, 0.5]
          rex_call("session.float_block", ids | {"block_id": there, "bounds": area})
          wait_for(lambda: floats_at(there, area), "the block to float")
          rex_call("session.zoom_block", ids | {"block_id": there, "zoom": True})
          agree(there, "a floating pane zoomed")
          rex_call("session.zoom_block", ids | {"block_id": there, "zoom": False})
          agree(None, "a floating pane restored")
          assert floats_at(there, area), client(there)

          # The user's own fullscreen is theirs.
          focus(here)
          dispatch('hl.dsp.window.fullscreen({ mode = "fullscreen" })')
          time.sleep(1)
          assert client(here)["fullscreen"] == 2 and not zoomed_in_rex(), client(here)
          dispatch('hl.dsp.window.fullscreen({ mode = "fullscreen" })')
          rextile("kill zooms")
          rextile("show mirrored")

      with subtest("a resize in Rex moves the border in Hyprland"):
          rex_call("session.resize_pane", {
              "session_id": session_id("mirrored"), "direction": "horizontal",
              "before_block_id": left, "after_block_id": top_right, "ratio": 0.5,
          })
          wait_share(left, 0.5)

      with subtest("a resize in Hyprland moves the border in Rex"):
          focus(left)
          dispatch('hl.dsp.layout("resize r 0.2")')
          wait_share(left, 0.7)
          wait_for(lambda: abs(rex_layout("mirrored")["split"]["ratio"] - 0.7) < 0.01, "Rex's ratio")

      with subtest("Hyprland's own swap swaps the blocks in Rex"):
          before = rex_leaves(rex_layout("mirrored"))
          focus(top_right)
          dispatch('hl.dsp.window.swap({ direction = "left" })')
          machine.wait_until_succeeds(
              f"as-user hyprctl clients -j | jq -e '.[] | select(.class == \"{block_class(top_right)}\") | .at[0] < 10'",
              timeout=10 * PATIENCE,
          )
          after = rex_leaves(rex_layout("mirrored"))
          assert sorted(after) == sorted(before) and after != before, (before, after)
          assert after.index(top_right) < before.index(top_right), (before, after)

      with subtest("a move in Hyprland moves the block in Rex"):
          focus(bottom_right)
          dispatch('hl.dsp.layout("move l")')
          # Into the left column, beside the window it moved toward.
          machine.wait_until_succeeds(
              f"as-user hyprctl clients -j | jq -e '.[] | select(.class == \"{block_class(bottom_right)}\") | .at[0] < {MONITOR_WIDTH // 2}'",
              timeout=10 * PATIENCE,
          )
          assert len(rex_leaves(rex_layout("mirrored"))) == 4

      with subtest("a tab on another monitor is focused, hidden and toggled there"):
          def monitors():
              listed = json.loads(machine.succeed("as-user hyprctl monitors -j"))
              return {m["name"]: (m["specialWorkspace"]["name"], m["focused"]) for m in listed}

          def focus_monitor(name):
              dispatch(f'hl.dsp.focus({{ monitor = "{name}" }})')
              wait_for(lambda: monitors()[name][1], f"{name} to take focus")

          rextile("show mirrored")
          mirrored = "special:" + tab("mirrored")["workspace"]
          [first_monitor] = monitors()
          machine.succeed("as-user hyprctl output create headless side")
          wait_for(lambda: len(monitors()) == 2, "the second monitor")

          focus_monitor("side")
          rextile("show mirrored")
          assert monitors() == {first_monitor: (mirrored, True), "side": ("", False)}, monitors()

          focus_monitor("side")
          rextile("hide mirrored")
          assert monitors() == {first_monitor: ("", False), "side": ("", True)}, monitors()

          focus_monitor(first_monitor)
          rextile("show mirrored")
          focus_monitor("side")
          rextile("toggle mirrored")
          assert monitors() == {first_monitor: ("", False), "side": ("", True)}, monitors()
          rextile("toggle mirrored")
          assert monitors() == {first_monitor: ("", False), "side": (mirrored, True)}, monitors()

      with subtest("windows follow a change in Rex on an unfocused monitor"):
          focus_monitor(first_monitor)
          rextile("hide mirrored")
          rextile("show mirrored")
          focus_monitor("side")
          placed = geometry()
          rex_call("session.swap_blocks", {
              "session_id": session_id("mirrored"), "block_id": left, "other_block_id": top_right,
          })
          wait_for(lambda: geometry()[left] == placed[top_right], "the swapped window")
          assert geometry()[top_right] == placed[left], (placed, geometry())
          assert monitors()["side"] == ("", True), monitors()

          rextile("hide mirrored")
          machine.succeed("as-user hyprctl output remove side")
          wait_for(lambda: len(monitors()) == 1, "the second monitor to go")
          rextile("show mirrored")

      with subtest("a config reload keeps the arrangement"):
          arranged = geometry()
          mirrored_workspace = "special:" + tab("mirrored")["workspace"]
          def layout_of():
              workspaces = json.loads(machine.succeed("as-user hyprctl workspaces -j"))
              return next(w["tiledLayout"] for w in workspaces if w["name"] == mirrored_workspace)
          def layout_loads():
              log = machine.succeed("journalctl -o cat")
              return log.count("loaded the Lua layout")
          assert layout_of() == "lua:rextile", layout_of()
          loads = layout_loads()
          hyprctl("reload")
          # Hyprland forgets the layout; the daemon loads it again, often before we can look.
          wait_for(lambda: layout_loads() > loads, "the daemon to load the layout again")
          wait_for(lambda: layout_of() == "lua:rextile", "the layout to load again")
          wait_for(lambda: geometry() == arranged, "the arrangement")

      with subtest("dragging a border with the bound button resizes in Rex"):
          # Unmodified, since QEMU can't hold a key through a click.
          hyprctl(
              "eval '"
              'hl.bind("mouse:273", function() rextile.drag_start() end); '
              'hl.bind("mouse:273", function() rextile.drag_end() end, { release = true })'
              "'"
          )
          border = round(rex_layout("mirrored")["split"]["ratio"] * MONITOR_WIDTH)
          dispatch(f"hl.dsp.cursor.move({{ x = {border - 6}, y = 100 }})")
          machine.send_monitor_command(f"mouse_button {QEMU_RIGHT_BUTTON}")
          dispatch(f"hl.dsp.cursor.move({{ x = {MONITOR_WIDTH // 2}, y = 100 }})")
          time.sleep(1 * SLOW)
          machine.send_monitor_command("mouse_button 0")
          wait_for(lambda: abs(rex_layout("mirrored")["split"]["ratio"] - 0.5) < 0.01, "Rex's ratio")
          rex("kill mirrored")
          wait_panes(0)

      with subtest("a float moved and resized with the mouse goes where it was left in Rex"):
          hyprctl(
              "eval '"
              'hl.bind("mouse:272", hl.dsp.window.drag(), { mouse = true }); '
              'hl.bind("mouse:272", function() rextile.drag_end() end, { release = true }); '
              'hl.bind("mouse:273", hl.dsp.window.resize(), { mouse = true })'
              "'"
          )
          shell = {"block": {"flavor": "com.superlogical.terminal.shell"}}
          halves = {"split": {"direction": "horizontal", "ratio": 0.5, "before": shell, "after": shell}}
          made = rex_call("session.create", {"label": "dragged", "initial_windows": [{"layout": halves}]})
          wait_for(lambda: listed("dragged"), "the session")
          rextile("show dragged")
          wait_panes(2)
          dragged = {"session_id": made["session_id"]}

          def new_layer(bounds, layout=shell):
              layer = rex_call("session.new_layer", dragged | {"bounds": bounds, "layout": layout})
              for block in layer["block_ids"]:
                  wait_for(lambda: any(c == block_class(block) for c, _ in panes()), "the float", 60)
              return layer["layer_id"], layer["block_ids"]

          def layers():
              view = rex_call("session.view", dragged)
              return [layer for layer in view["windows"][0]["layers"] if layer["kind"] == "floating"]

          def pixels(area):
              return tuple(round(share * size) for share, size in zip(area, (MONITOR_WIDTH, MONITOR_HEIGHT) * 2))

          def in_rex(layer):
              return next(pixels(l["layout"]["rect"]) for l in layers() if l["layer_id"] == layer)

          def window_at(block):
              return geometry()[block]

          def drag(start, end, button):
              point(*start)
              time.sleep(0.5)
              machine.send_monitor_command(f"mouse_button {button}")
              time.sleep(0.5)
              for step in range(1, 5):
                  point(*(round(a + (b - a) * step / 4) for a, b in zip(start, end)))
                  time.sleep(0.2)
              machine.send_monitor_command("mouse_button 0")
              time.sleep(0.5)

          def near(a, b):
              return all(abs(x - y) <= 3 for x, y in zip(a, b))

          low, [low_block] = new_layer([0.1, 0.1, 0.4, 0.4])
          high, _ = new_layer([0.6, 0.6, 0.3, 0.3])
          wait_for(lambda: near(window_at(low_block), (128, 80, 512, 320)), "the float in place")
          drag((300, 200), (400, 300), QEMU_LEFT_BUTTON)
          wait_for(lambda: near(in_rex(low), (228, 180, 512, 320)), "the move in Rex")
          assert [l["layer_id"] for l in layers()] == [high, low], layers()

          # From its bottom right, over the border between the tiled panes, which stays.
          drag((700, 470), (760, 520), QEMU_RIGHT_BUTTON)
          wait_for(lambda: near(in_rex(low), (228, 180, 572, 370)), "the size in Rex")
          time.sleep(1)
          assert near(window_at(low_block), in_rex(low)), window_at(low_block)
          assert rex_layout("dragged")["split"]["ratio"] == 0.5, rex_layout("dragged")

          rex_call("session.set_layer_state", dragged | {"layer_id": low, "state": "minimized"})
          wait_for(lambda: (block_class(low_block), "special:rex-minimized") in panes(), "it to minimize")
          rex_call("session.set_layer_state", dragged | {"layer_id": low, "state": "normal"})
          wait_for(lambda: near(window_at(low_block), (228, 180, 572, 370)), "it to be back where it was left")

          # Partly out of the tab, it comes back in.
          drag((300, 300), (50, 300), QEMU_LEFT_BUTTON)
          wait_for(lambda: near(in_rex(low), (0, 180, 572, 370)), "the edge in Rex")
          wait_for(lambda: near(window_at(low_block), (0, 180, 572, 370)), "it to come back in")
          rex_call("session.close_layer", dragged | {"layer_id": low})

          # The halves of a split float go together.
          pair, [left_half, right_half] = new_layer([0.1, 0.1, 0.4, 0.4], halves)
          wait_for(lambda: near(window_at(right_half), (384, 80, 256, 320)), "the pair in place")
          drag((450, 200), (550, 260), QEMU_LEFT_BUTTON)
          wait_for(lambda: near(window_at(left_half), (228, 140, 256, 320)), "the left half to follow")
          assert near(window_at(right_half), (484, 140, 256, 320)), window_at(right_half)
          rex("kill dragged")
          wait_panes(0)

      with subtest("ls tells what programs report, in tabs never shown too"):
          rex("new quiet")
          machine.wait_until_succeeds("as-user rextile ls | grep -q quiet", timeout=10 * PATIENCE)
          assert tab("quiet")["status"]["state"] == "idle", tab("quiet")
          rex(f"send -b {tab('quiet')['blocks'][0]} --submit 'sh ${./report-blocked.sh}'")

          def asks_approval():
              quiet = tab("quiet")
              pane = quiet["panes"][0]
              return (
                  quiet["status"] == {"state": "blocked", "kind": "permission"}
                  and pane["title"] == "Fix the login test"
                  and [(r["app"], r["msg"]) for r in pane["records"]] == [("agent", "Run the tests?")]
              )

          wait_for(asks_approval, "the report")
          assert panes() == [], panes()

          machine.succeed("as-user systemctl --user restart rextile")
          wait_for_daemon()
          wait_for(asks_approval, "the report, read back by a new daemon")

          machine.succeed("pkill -f '^sleep 4243'")
          wait_for(lambda: tab("quiet")["status"]["state"] == "idle", "the report to clear")
          rex("kill quiet")

      with subtest("watch streams each change, and what finished unseen"):
          machine.succeed(
              "as-user systemd-run --user --unit=watch sh -c 'exec rextile watch > /tmp/watch.log'"
          )

          def streamed(label):
              """The tab in the newest whole line, once there is one."""
              lines = machine.succeed("cat /tmp/watch.log").split("\n")[:-1]
              listed = json.loads(lines[-1])["sessions"] if lines else []
              return next((s["windows"][0] for s in listed if s["label"] == label), None)

          machine.wait_until_succeeds("test -s /tmp/watch.log", timeout=10 * PATIENCE)
          assert streamed("streamed") is None
          rex("new streamed")
          wait_for(lambda: streamed("streamed"), "the session")
          assert not streamed("streamed")["shown"], streamed("streamed")

          agent = streamed("streamed")["blocks"][0]["block_id"]
          rex(f"send -b {agent} --submit 'sh ${./report-done.sh}'")
          wait_for(lambda: streamed("streamed")["status"]["state"] == "working", "the agent to work")
          assert not streamed("streamed")["unseen_done"], streamed("streamed")
          wait_for(lambda: streamed("streamed")["unseen_done"], "the agent to finish unseen")
          assert streamed("streamed")["status"]["state"] == "done", streamed("streamed")

          rextile("show streamed")
          wait_for(
              lambda: streamed("streamed")["shown"] and not streamed("streamed")["unseen_done"],
              "the tab to be seen",
          )
          rextile("hide streamed")
          wait_for(lambda: not streamed("streamed")["shown"], "the tab to hide")
          assert not streamed("streamed")["unseen_done"], streamed("streamed")

          rex("kill streamed")
          wait_for(lambda: streamed("streamed") is None, "the session to go")
          wait_panes(0)

      with subtest("events and the hook tell of sessions, what programs report, and shown tabs"):
          machine.succeed(
              "as-user systemd-run --user --unit=events sh -c 'exec rextile events > /tmp/events.log'"
          )

          def streamed_events():
              lines = machine.succeed("cat /tmp/events.log").split("\n")[:-1]
              return [json.loads(line) for line in lines]

          def hooked():
              lines = machine.succeed("touch /tmp/hook.log; cat /tmp/hook.log").split("\n")[:-1]
              return [(name, json.loads(line)) for name, line in (l.split(" ", 1) for l in lines)]

          def told(events, name, **fields):
              return any(
                  e["event"] == name and all(e.get(k) == v for k, v in fields.items()) for e in events
              )

          rex("new evented")
          wait_for(lambda: told([e for _, e in hooked()], "session_created", session="evented"), "the hook")
          assert all(name == e["event"] for name, e in hooked()), hooked()

          evented = listed("evented")
          agent = evented["windows"][0]["blocks"][0]["block_id"]
          rex(f"send -b {agent} --submit 'sh ${./report-done.sh}'")
          wait_for(lambda: told(streamed_events(), "notice", session="evented", level="working"), "working")
          wait_for(lambda: told(streamed_events(), "notice", session="evented", level="done"), "done")
          assert told([e for _, e in hooked()], "notice", level="done"), hooked()

          rextile("show evented")
          wait_for(lambda: told(streamed_events(), "tab_shown", session="evented"), "the tab shown")

          rex("kill evented")
          wait_for(lambda: told(streamed_events(), "session_closed", session="evented"), "the session to go")
          wait_panes(0)
          machine.succeed("as-user systemctl --user stop events")

      with subtest("renames sessions and tabs, and closes tabs"):
          rex("new before")
          machine.wait_until_succeeds("as-user rextile ls | grep -q before", timeout=10 * PATIENCE)
          given = tab("before")["label"]
          rextile("rename before after")
          rextile(f"rename {tab('after')['window_id']} 'my tab'")
          assert tab("after")["label"] == "my tab", rextile("ls")
          # Without a label, Rex's own.
          rextile(f"rename {tab('after')['window_id']}")
          assert tab("after")["label"] == given, rextile("ls")

          rextile("new-tab after")
          wait_panes(1)
          opened = listed("after")["windows"]
          assert len(opened) == 2, opened
          rextile(f"close-tab {next(w['window_id'] for w in opened if w['shown'])}")
          wait_panes(0)
          assert not tab("after")["shown"], rextile("ls")
          machine.fail("as-user rextile close-tab after")

          rextile(f"close-tab {tab('after')['window_id']}")
          print("after its last tab closed:", rextile("ls"))
          machine.execute("as-user rextile kill after")
          machine.wait_until_fails("as-user rextile ls | grep -q after", timeout=10 * PATIENCE)

      with subtest("the menu creates a session and shows it"):
          menu("New session", "made-by-menu")
          made = tab("made-by-menu")
          wait_panes(1)
          assert shown_special() == "special:" + made["workspace"], shown_special()

      with subtest("a window of another program goes into a tab and out, and outlives the tab"):
          def native():
              clients = json.loads(machine.succeed("as-user hyprctl clients -j"))
              return next((c for c in clients if c["class"] == "native"), None)

          def on_screen(window):
              """Whether its workspace shows, and it has the focus."""
              return focused_class() == "native" and shown_special() in ("", window["workspace"]["name"])

          home = "special:" + tab("made-by-menu")["workspace"]
          rextile("hide made-by-menu")
          machine.succeed("as-user systemd-run --user --unit=native -E WAYLAND_DISPLAY ${pkgs.foot}/bin/foot --app-id native")
          wait_for(lambda: focused_class() == "native", "the window", 30)
          regular = native()["workspace"]["name"]

          menu("made-by-menu", command="send")
          assert native()["workspace"]["name"] == home, native()
          assert shown_special() == home, shown_special()
          wait_for(lambda: on_screen(native()), "it to have the focus")
          # Beside the pane, not over it.
          pane = next(c for c in json.loads(machine.succeed("as-user hyprctl clients -j")) if c["class"].startswith("dev.rextile.b"))
          assert native()["at"][0] >= pane["at"][0] + pane["size"][0], (native(), pane)

          menu("Out of this tab", command="send")
          assert native()["workspace"]["name"] == regular, native()
          wait_for(lambda: on_screen(native()), "it to have the focus outside")

          rextile("send made-by-menu")
          assert native()["workspace"]["name"] == home, native()
          rextile(f"close-tab {tab('made-by-menu')['window_id']}")
          wait_for(lambda: native()["workspace"]["name"] == regular, "it to come back")
          machine.succeed("as-user systemctl --user stop native")
          wait_for(lambda: native() is None, "it to close")
          machine.execute("as-user rextile kill made-by-menu")
          wait_panes(0)
          menu("New session", "made-by-menu")
          wait_panes(1)

      with subtest("the menu kills a session after asking"):
          menu("Kill", "made-by-menu", "No")
          assert "made-by-menu" in rextile("ls")
          menu("Kill", "made-by-menu", "Yes")
          wait_panes(0)
          assert "made-by-menu" not in rextile("ls")

      with subtest("the menu renames sessions and tabs, and closes tabs after asking"):
          menu("New session", "menu-tabs")
          menu("New tab", "menu-tabs")
          wait_panes(2)
          first = listing()
          first = next(s for s in first["sessions"] if s["label"] == "menu-tabs")["windows"][0]["name"]
          menu("Rename", f"{first} · menu-tabs", "first")
          assert tab("menu-tabs")["label"] == "first", tab("menu-tabs")
          menu("Rename", "menu-tabs", "menu-renamed")
          menu("Close tab", "first · menu-renamed", "No")
          assert tab("menu-renamed")["label"] == "first"
          menu("Close tab", "first · menu-renamed", "Yes")
          wait_panes(1)
          assert tab("menu-renamed")["label"] != "first", tab("menu-renamed")
          rextile("kill menu-renamed")
          wait_panes(0)

      with subtest("move-tab reorders tabs, and moves one to another session, shown there"):
          def tabs(label):
              return listed(label)["windows"]

          def ids(label):
              return [w["window_id"] for w in tabs(label)]

          rextile("new mover")
          rextile("new-tab mover")
          rextile("new keeper")
          wait_panes(3)
          first, second = ids("mover")
          rextile(f"move-tab {second} --before {first}")
          assert ids("mover") == [second, first], ids("mover")
          rextile(f"move-tab {second}")
          assert ids("mover") == [first, second], ids("mover")

          block = tabs("mover")[1]["blocks"][0]["block_id"]
          # A pane of its own, typed into while the tab moves: every key arrives.
          KEYS = 150
          # Then held open: the end of its input would end the shell, and with it the tab.
          keys = f"printf 'echo moved-'; for i in $(seq {KEYS}); do printf x; sleep 0.01; done; echo; sleep {60 * SLOW}"
          pane = f"stty cols 100 rows 30; exec rextile pane --endpoint ${rexSocket} {session_id('mover')} {block}"
          typing = f"(sleep 2; {keys}) | script -qec {shlex.quote(pane)} /tmp/typed > /dev/null 2>&1 &"
          machine.succeed(f"as-user sh -c {shlex.quote(typing)}")
          time.sleep(2.5)
          rextile(f"move-tab {second} --to keeper")
          machine.wait_until_succeeds(
              f"as-user rex -S ${rexSocket} --autostart=false capture -b {block} | tr -d '\n' | grep -qE '[^ ]moved-x{{{KEYS}}}'",
              timeout=10 * PATIENCE,
          )
          assert ids("mover") == [first], ids("mover")
          moved = tabs("keeper")[-1]
          assert moved["window_id"] == second, tabs("keeper")
          special = "special:" + moved["workspace"]
          clients = machine.succeed("as-user hyprctl clients -j | jq -c '[.[] | {class, ws: .workspace.name}]'")
          assert shown_special() == special, (shown_special(), special, clients)
          # Its pane went with it, still running.
          machine.wait_until_succeeds(
              f"as-user hyprctl clients -j | jq -e '.[] | select(.class == \"{block_class(block)}\") | .workspace.name == \"{special}\"'",
              timeout=10 * PATIENCE,
          )
          wait_panes(3)

          # From the screen, it keeps the focus.
          rextile(f"show {second}")
          wait_for(lambda: focused_class() == block_class(block), "the tab to be focused")
          rextile(f"move-tab {second} --to mover")
          wait_for(lambda: focused_class() == block_class(block), "the moved tab to be focused")

          rextile("kill mover")
          rextile("kill keeper")
          wait_panes(0)

      machine.succeed("as-user systemctl --user is-active rextile")

      DISCONNECTED = "[disconnected] "

      def our_clients(field):
          """A field of each of our windows, by block."""
          clients = json.loads(machine.succeed("as-user hyprctl clients -j"))
          return {
              "block:" + c["class"].removeprefix("dev.rextile.b"): c[field]
              for c in clients
              if c["class"].startswith("dev.rextile.b")
          }

      def daemon_pid():
          return machine.succeed("as-user systemctl --user show -p MainPID --value rextile").strip()

      def connected():
          return listing()["connected"]

      PROXY = "${runtimeDir}/proxy.sock"
      PANE_OUT = "/tmp/pane.out"
      # Full reset: what a pane starts a repaint with.
      RESET = "\x1bc"

      def shown(marker, timeout=10):
          machine.wait_until_succeeds(f"grep -q '{marker}' {PANE_OUT}", timeout=timeout * PATIENCE)

      def drop(signal):
          """Cut the pane's connections, as a network's would be."""
          proxy = machine.succeed("as-user systemctl --user show -p MainPID --value proxy").strip()
          machine.succeed(f"pkill -{signal} -P {proxy}")

      def counted(text):
          return [int(n) for n in re.findall(r"counted-(\d+)", text)]

      with subtest("a pane outlasts dropped connections with nothing lost"):
          machine.succeed(f"as-user systemd-run --user --unit=proxy socat UNIX-LISTEN:{PROXY},fork UNIX-CONNECT:${runtimeDir}/rex.sock")
          machine.wait_until_succeeds(f"test -S {PROXY}", timeout=10 * PATIENCE)
          rex("new counted")
          machine.wait_until_succeeds("as-user rextile ls | grep -q counted", timeout=10 * PATIENCE)
          block = tab("counted")["blocks"][0]
          # Outside Ghostty, so that everything the pane writes is kept.
          pane = f"stty cols 100 rows 30; rextile --server unix://{PROXY} pane {session_id('counted')} {block}"
          # `script` types Ctrl-D once its input ends, which ends the pane or the block's shell.
          machine.succeed(f"as-user systemd-run --user --unit=bare-pane sh -c \"sleep infinity | script -qfc '{pane}' {PANE_OUT}\"")
          machine.wait_until_succeeds(f"test -s {PANE_OUT}", timeout=10 * PATIENCE)

          # Counts to 100, and on to 1000 once told to.
          rex(f"send -b {block} --submit 'for i in $(seq 1 1000); do echo counted-$i; sleep 0.005; until [ $i != 100 ] || [ -e /tmp/go ]; do sleep 0.1; done; done; echo all-$((6*7))'")
          shown("counted-100")
          time.sleep(1)

          # Dropped while quiet, the stream resumes: what is written while away follows, once.
          before = len(machine.succeed(f"cat {PANE_OUT}"))
          drop("KILL")
          machine.succeed("touch /tmp/go")
          shown("counted-200", timeout=30)
          out = machine.succeed(f"cat {PANE_OUT}")
          assert "[disconnected]" in out[before:], "the drop went unseen"
          assert RESET not in out[before:], "repainted instead of resuming"
          numbers = counted(out)
          assert numbers == list(range(1, len(numbers) + 1)), numbers

          # Dropped with output on its way, which Rex doesn't send again: repainted, whole.
          drop("STOP")
          time.sleep(0.5)
          drop("KILL")
          shown("all-42", timeout=60)
          out = machine.succeed(f"cat {PANE_OUT}")
          assert RESET in out[before:], "resumed despite the loss"
          repainted = counted(out[out.rindex(RESET):])
          assert repainted == list(range(1, 1001)), repainted
          machine.succeed("as-user systemctl --user stop bare-pane proxy")
          rex("kill counted")

      with subtest("typing while a pane connects doesn't end it"):
          rex("new typed -- sh -c 'stty -echo; exec cat > /dev/null'")
          machine.wait_until_succeeds("as-user rextile ls | grep -q typed", timeout=10 * PATIENCE)
          pane = f"rextile --server ${rexSocket} pane {session_id('typed')} {tab('typed')['blocks'][0]}"
          # Many, for a key to land in the moment between connecting and attaching.
          machine.succeed(
              f"as-user sh ${typeWhileConnecting} '{pane}'",
              timeout=60 * PATIENCE,
          )
          refused = machine.succeed("cat /tmp/typed-*.out | grep -a '^rextile:' | sort | uniq -c || true")
          assert not refused, refused
          rex("kill typed")

      with subtest("a Rex restart keeps the daemon and its windows, and the panes come back"):
          rex("new survivor")
          machine.wait_until_succeeds("as-user rextile ls | grep -q survivor", timeout=10 * PATIENCE)
          rextile("show survivor")
          block = tab("survivor")["blocks"][0]
          wait_for(lambda: block in our_clients("address"), "the pane", 30)
          windows, daemon = our_clients("address"), daemon_pid()

          machine.succeed("as-user systemctl --user stop rex-server")
          wait_for(lambda: our_clients("title")[block].startswith(DISCONNECTED), "the pane to show it's disconnected")
          wait_for(lambda: not connected(), "the daemon to notice")
          assert "survivor" in rextile("ls")
          assert our_clients("address") == windows, (our_clients("address"), windows)
          # Typed while away: dropped, not held for whatever runs once Rex is back.
          focus(block)
          machine.send_chars("echo typed-while-away\n")

          machine.succeed("as-user systemd-run --user --unit=rex-server rex-server")
          wait_for(connected, "the daemon to reconnect", 30)
          wait_for(lambda: not our_clients("title")[block].startswith(DISCONNECTED), "the pane to reconnect", 30)
          assert our_clients("address") == windows, (our_clients("address"), windows)
          assert daemon_pid() == daemon, (daemon_pid(), daemon)
          # It claimed its block again, so its size applies.
          size = rex_call("com.superlogical.terminal.size", {
              "session_id": session_id("survivor"), "block_id": block, "args": {},
          })
          assert size.get("owner"), size

          focus(block)
          machine.send_chars("echo typed-once-back\n")
          machine.wait_until_succeeds(f"as-user rex -S ${rexSocket} --autostart=false capture -b {block} | grep -q '^typed-once-back'", timeout=10 * PATIENCE)
          assert "typed-while-away" not in rex(f"capture -b {block}")

          rex("kill survivor")
          wait_for(lambda: block not in our_clients("address"), "the pane to close")

      with subtest("a host's sessions show beside local ones, and outlast it going away"):
          machine.succeed("as-user systemd-run --user --unit=attic attic-server")
          machine.wait_until_succeeds("test -S ${runtimeDir}/attic.sock", timeout=30 * PATIENCE)
          host = rex_call("hosts.put", {"host": {"label": "attic", "endpoints": ["${atticSocket}"]}})["host"]
          attic("new upstairs")
          wait_for(lambda: (listed("upstairs") or {}).get("host") == "attic", "the host's session", 30)
          wait_for(lambda: hosts() == {"attic": True}, "the host to connect")
          assert "upstairs @ attic" in rextile("ls"), rextile("ls")

          # Sessions and tabs made through rextile land on the host.
          rextile("new made --host attic")
          assert listed("made")["host"] == "attic", listed("made")
          assert "made" in attic("ls"), attic("ls")
          rextile("new-tab made")
          assert len(listed("made")["windows"]) == 2, listed("made")
          rextile("kill made")
          wait_for(lambda: listed("made") is None, "the host's session to go")
          machine.fail("as-user rextile new lost --host nowhere")

          # A block the local server runs on the host comes through the local server.
          rex("new relayed --host attic")
          wait_for(lambda: listed("relayed") is not None, "the relayed session", 30)
          assert listed("relayed")["host"] == "attic" and listed("relayed")["relayed"], listed("relayed")
          assert "relayed @ attic" in rextile("ls"), rextile("ls")
          rextile("show relayed")
          relayed = listed("relayed")["windows"][0]["blocks"][0]["block_id"]
          wait_for(lambda: relayed in our_clients("address"), "the relayed pane", 30)
          wait_for(lambda: not our_clients("title")[relayed].startswith(DISCONNECTED), "the relayed pane to connect", 30)

          # Its new tabs and splits run on the host too.
          rextile("new-tab relayed")
          tabbed = listed("relayed")["windows"][1]["blocks"][0]["block_id"]
          wait_for(lambda: tabbed in our_clients("address"), "the new tab's pane", 30)
          focus(tabbed)
          rextile("split")
          view = rex_call("session.view", {"session_id": session_id("relayed")})
          placed = [b.get("host") for w in view["windows"] for l in w["layers"] for b in l["blocks"]]
          assert len(placed) == 3 and len(set(placed)) == 1 and placed[0], placed
          rex("kill relayed")
          wait_for(lambda: relayed not in our_clients("address"), "the relayed pane to close")

          rextile("show upstairs")
          block = listed("upstairs")["windows"][0]["blocks"][0]["block_id"]
          wait_for(lambda: block in our_clients("address"), "the host's pane", 30)
          window = our_clients("address")[block]
          size = json.loads(attic(f"api call com.superlogical.terminal.size '{json.dumps({'session_id': listed('upstairs')['session_id'], 'block_id': block, 'args': {}})}'"))
          assert size.get("owner"), size

          machine.succeed("as-user systemctl --user stop attic")
          wait_for(lambda: our_clients("title")[block].startswith(DISCONNECTED), "the host's pane to show it's disconnected")
          wait_for(lambda: hosts() == {"attic": False}, "the daemon to notice")
          assert connected(), "the local server is still there"
          machine.wait_until_succeeds("as-user journalctl --user -u rextile -o cat | grep -q \"can't reach attic\"", timeout=10 * PATIENCE)

          # Started again while the host is away, the daemon keeps the host's window.
          machine.succeed("as-user systemctl --user restart rextile")
          wait_for(connected, "the daemon to reconnect", 30)
          time.sleep(3 * SLOW)
          assert our_clients("address").get(block) == window, our_clients("address")

          machine.succeed("as-user systemd-run --user --unit=attic attic-server")
          wait_for(lambda: hosts() == {"attic": True}, "the host to reconnect", 30)
          wait_for(lambda: not our_clients("title")[block].startswith(DISCONNECTED), "the host's pane to reconnect", 30)
          assert our_clients("address").get(block) == window, our_clients("address")

          rex_call("hosts.remove", {"id": host["id"]})
          wait_for(lambda: block not in our_clients("address"), "the removed host's pane to close")
          assert listed("upstairs") is None
          machine.succeed("as-user systemctl --user stop attic")

      TLS_PORT = ${toString atticTlsPort}

      def drop_network(action):
          """Packets to and from the TLS port vanish, as when a network goes; nothing closes."""
          machine.succeed(f"iptables -{action} INPUT -p tcp --dport {TLS_PORT} -j DROP")
          machine.succeed(f"iptables -{action} OUTPUT -p tcp --sport {TLS_PORT} -j DROP")

      with subtest("a host over TLS stays up while idle, and comes back after the network drops"):
          machine.succeed("as-user systemd-run --user --unit=attic attic-server")
          machine.succeed("as-user systemd-run --user --unit=attic-tls attic-tls")
          machine.wait_until_succeeds(f"as-user sh -c 'echo | timeout 2 openssl s_client -connect ${atticName}:{TLS_PORT} -verify_return_error' 2>/dev/null | grep -q 'Verify return code: 0'", timeout=30 * PATIENCE)
          host = rex_call("hosts.put", {"host": {"label": "attic", "endpoints": [f"${atticName}:{TLS_PORT}"]}})["host"]
          attic("new overtls")
          wait_for(lambda: (listed("overtls") or {}).get("host") == "attic", "the host's session", 30)
          wait_for(lambda: hosts() == {"attic": True}, "the host to connect")

          rextile("show overtls")
          block = listed("overtls")["windows"][0]["blocks"][0]["block_id"]
          wait_for(lambda: block in our_clients("address"), "the host's pane", 30)
          wait_for(lambda: not our_clients("title")[block].startswith(DISCONNECTED), "the pane to connect", 30)

          # Longer than a connection may stay silent: Rex's pongs keep it up.
          time.sleep(20)
          assert hosts() == {"attic": True}, hosts()
          assert not our_clients("title")[block].startswith(DISCONNECTED), our_clients("title")

          drop_network("I")
          wait_for(lambda: our_clients("title")[block].startswith(DISCONNECTED), "the pane to notice", 40)
          wait_for(lambda: hosts() == {"attic": False}, "the daemon to notice", 40)
          drop_network("D")
          wait_for(lambda: hosts() == {"attic": True}, "the host to reconnect", 30)
          wait_for(lambda: not our_clients("title")[block].startswith(DISCONNECTED), "the pane to reconnect", 30)

          rex_call("hosts.remove", {"id": host["id"]})
          wait_for(lambda: block not in our_clients("address"), "the removed host's pane to close")
          machine.succeed("as-user systemctl --user stop attic attic-tls")

      with subtest("without the daemon the menu says offline at once"):
          machine.succeed("as-user systemctl --user stop rextile")
          started = time.monotonic()
          # The daemon's settings went with it.
          menu("Rex offline", flags="--config ${menuConfig}")
          elapsed = time.monotonic() - started
          assert elapsed < 5 * SLOW, elapsed
          assert "Rex offline" in machine.succeed("cat /tmp/menu-entries")
          # Its reader learns that the daemon is gone, and can start it again.
          machine.wait_until_fails("as-user systemctl --user is-active watch", timeout=10 * PATIENCE)

      with subtest("a pane window that never opens is logged with its command"):
          machine.succeed(
              "printf 'server = \"${rexSocket}\"\\nterminal = \"no-such-terminal\"\\nspawn_timeout_secs = 2\\n' > /tmp/broken.toml"
          )
          machine.succeed("as-user systemd-run --user --unit=broken rextile daemon --config /tmp/broken.toml")
          wait_for_daemon()
          rextile("new never-opens")
          machine.wait_until_succeeds(
              "as-user journalctl --user -u broken -o cat | grep \"window didn't open\" | grep -q no-such-terminal",
              timeout=30 * PATIENCE,
          )
          machine.succeed("as-user systemctl --user stop broken")
    '';
}
