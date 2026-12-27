# NixOS VM test: where windows are on Hyprland against where Rex has their blocks: tiled, floating,
# zoomed, and moved by the user. Run with `nix build .#checks.x86_64-linux.vm-arrange -L`.
{
  pkgs,
  rex,
  module,
  terminal,
}:
let
  base = import ./hyprland-base.nix {
    inherit
      pkgs
      rex
      module
      terminal
      ;
  };
  inherit (base) shellBlock;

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
in
pkgs.testers.runNixOSTest {
  name = "rextile-vm-arrange-${terminal}";

  nodes.machine.imports = [ base.machine ];

  testScript =
    { nodes, ... }:
    ''
      ${base.prelude}
      BINDS = "${nodes.machine.services.rextile.package}/share/rextile/binds.lua"

      start_session()
      wait_for_daemon()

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

          rex_call("session.move_block", ids | {
              "block_id": floated, "anchor_block_id": stays, "direction": "vertical", "side": "after",
          })
          wait_for(lambda: client(floated)["floating"] is False, "the block to tile")
          wait_for(lambda: client(floated)["at"][1] > client(stays)["at"][1], "it to be below")

          hyprctl(f"eval 'rex = dofile(\"{BINDS}\")'")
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
          rex_call("session.zoom_block", ids | {"block_id": here, "zoom": False})
          agree(None, "Rex restoring it")

          focus(here)
          dispatch('hl.dsp.window.fullscreen({ mode = "maximized" })')
          agree(here, "a maximize in Hyprland")
          focus(there)
          agree(None, "focus on the other pane")
          rextile("zoom")
          agree(there, "rextile zoom")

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
    '';
}
