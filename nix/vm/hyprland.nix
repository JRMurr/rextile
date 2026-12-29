# NixOS VM test: Hyprland, a terminal, a Rex server and the rextile daemon in QEMU, checking
# what becomes of panes, tabs and sessions, beyond common.nix. Run with
# `nix build .#checks.x86_64-linux.vm-hyprland -L`; `.driverInteractive` gives a Python shell into
# the running VM.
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
  inherit (base) runtimeDir rexSocket;
in
pkgs.testers.runNixOSTest {
  name = "rextile-vm-hyprland-${terminal}";

  nodes.machine = {
    imports = [ base.machine ];
    services.rextile.settings.hook = "line=$(cat); echo \"$REXTILE_EVENT $line\" >> /tmp/hook.log";
    environment.systemPackages = [
      (pkgs.python3.withPackages (ps: [
        ps.dbus-python
        ps.pygobject3
        ps.websockets
      ]))
    ];
  };

  testScript =
    { nodes, ... }:
    ''
      ${base.prelude}
      import shlex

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

      rextile("show work")
      wait_panes(1)
      rex(f"split -b {first}")
      wait_panes(2)
      machine.screenshot("shown")

      with subtest("each window's title names its session, tab and block"):
          machine.wait_until_succeeds(
              "as-user hyprctl clients -j | jq -e '[.[] | select(.class | startswith(\"dev.rextile.b\")) | .title | startswith(\"work · \")] | (length > 0) and all'",
              timeout=10 * PATIENCE,
          )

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

      before = set(geometry())
      focus(first)
      rextile("split down")
      wait_panes(3)
      new = next(b for b in geometry() if b not in before)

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
          machine.succeed("as-user systemctl --user stop holder")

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

      rextile("show work")
      home = "special:" + tab("work")["workspace"]
      wait_for(lambda: workspace_of(first) == home, "the pane at home")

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

      with subtest("killing the session leaves no windows"):
          rex("kill work")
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
          [made_pane] = made["blocks"]
          # Not any: one of the session before may open late, and close.
          wait_for(lambda: made_pane in geometry(), "its pane", 30)
          assert shown_special() == "special:" + made["workspace"], shown_special()

      rextile("kill made-by-menu")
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

      with subtest("a program's notification shows once, from a hidden tab too, and a click goes there"):
          rex("new builds")
          wait_for(lambda: listed("builds") is not None, "the session")
          [builder] = tab("builds")["blocks"]
          home = "special:" + tab("builds")["workspace"]

          def say(osc):
              # A pane shows one a second.
              time.sleep(1)
              command = f"printf '\\e]{osc}\\a'"
              rex(f"send -b {builder} --submit {shlex.quote(command)}")

          def asked():
              lines = machine.succeed("cat /tmp/notifications").split("\n")[:-1]
              return [json.loads(line) for line in lines]

          def notified(count):
              """What was notified: this many, and no more after a while."""
              shown = lambda: [n for n in asked() if "id" in n]
              wait_for(lambda: len(shown()) >= count, f"{count} notifications, not {asked()}")
              time.sleep(3 * SLOW)
              assert len(shown()) == count, asked()
              return shown()

          # Nothing on the bus shows notifications yet.
          say("777;notify;Lost;gone")
          machine.wait_until_succeeds(
              "as-user journalctl --user -u rextile -o cat | grep -q 'showing a notification'",
              timeout=10 * PATIENCE,
          )
          machine.succeed(
              "as-user systemd-run --user --unit=notifications"
              " python3 ${./notifications.py} /tmp/notifications"
          )
          machine.wait_until_succeeds(
              "as-user busctl --user status org.freedesktop.Notifications", timeout=30 * PATIENCE
          )

          say("777;notify;Build;done")
          [build] = notified(1)
          assert (build["app"], build["title"], build["body"]) == ("rextile", "Build", "done"), build
          assert panes() == [], panes()

          machine.succeed(
              "as-user busctl --user call org.freedesktop.Notifications"
              f" /org/freedesktop/Notifications test.Desk Click u {build['id']}"
          )
          wait_for(lambda: shown_special() == home, "the tab")
          wait_panes(1)
          wait_for(lambda: focused_class() == block_class(builder), "the pane to be focused")
          # Until it is live: what it is sent then goes to its terminal too.
          machine.wait_until_succeeds(
              "as-user hyprctl clients -j | jq -e '.[] | select(.class == \"" + block_class(builder) + "\")"
              " | .title | startswith(\"builds\")'",
              timeout=30 * PATIENCE,
          )

          say("9;1 < 2 & 3")
          _, focused = notified(2)
          assert focused["body"] == "1 &lt; 2 &amp; 3" and "builds" in focused["title"], focused
          assert focused["timeout"] > 0, "a focused pane's goes away soon"

          rextile("hide builds")
          say("777;notify;Tests;failed")
          _, _, tests = notified(3)
          assert tests["timeout"] < 0, tests
          rextile("show builds")
          wait_for(lambda: {"closed": tests["id"]} in asked(), "focusing the pane to take it back")

          rextile("kill builds")
          wait_panes(0)

      machine.succeed("as-user systemctl --user is-active rextile")
    '';
}
