# NixOS VM test: rextile's popout and launcher in a running DankMaterialShell. Run with
# `nix build .#checks.x86_64-linux.vm-dms -L`.
{
  pkgs,
  rex,
  module,
  terminal,
}:
let
  base = import ./dms-base.nix {
    inherit
      pkgs
      rex
      module
      terminal
      ;
  };
in
pkgs.testers.runNixOSTest {
  name = "rextile-vm-dms-${terminal}";

  nodes.machine.imports = [ base.machine ];

  testScript =
    { nodes, ... }:
    ''
      import re
      import shlex

      ${base.prelude nodes.machine.services.rextile.package}

      with subtest("resting on the pill opens the popout, and leaving closes it"):
          open_popout()
          assert overview()["rows"][1]["message"] == "Run the tests?", overview()

          def has_icon():
              machine.screenshot("popout")
              return icon_pixels("popout") > 0

          # It loads once the popout is open.
          wait_for(has_icon, "the icon")
          point(*AWAY)
          wait_for(lambda: popout() is None, "the popout to close")

      with subtest("a click keeps the popout that hovering opened, and another closes it"):
          # Back on the pill from the list, the popout still closes by itself.
          open_popout()
          point(PILL[0], 100)
          time.sleep(1)
          point(*PILL)
          time.sleep(1)
          point(*AWAY)
          wait_for(lambda: popout() is None, "the popout to close")

          open_popout()
          click()
          time.sleep(1)
          assert popout(), "the click closed it"
          point(*AWAY)
          time.sleep(2)
          assert popout(), "leaving closed it"
          point(*PILL)
          click()
          wait_for(lambda: popout() is None, "the second click to close it")
          point(*AWAY)
          time.sleep(1)

      with subtest("the session that needs the user is first, and a click shows it"):
          assert overview()["rows"][0]["name"] == "agent", overview()
          open_popout()
          click_row("agent")
          wait_for(lambda: tab("agent")["shown"], "the clicked tab")
          wait_for(lambda: popout() is None, "the popout to close")
          assert overview()["current"]["session"] == "agent", overview()
          settle()
          machine.screenshot("shown")

      with subtest("a clicked tab stays shown over a regular window"):
          rextile("hide agent")
          wait_for(lambda: not tab("agent")["shown"], "the tab to hide")
          point(*AWAY)
          machine.succeed("as-user systemd-run --user --unit=regular -E WAYLAND_DISPLAY ${pkgs.foot}/bin/foot --app-id regular")
          machine.wait_until_succeeds("as-user hyprctl activewindow -j | jq -e '.class == \"regular\"'", timeout=30 * PATIENCE)

          def by_click():
              point(*PILL)
              click()

          def by_key():
              machine.succeed("as-user dms ipc call widget toggle rextile")

          failed = []
          for opened in [open_popout, by_click, by_key]:
              opened()
              wait_for(popout, "the popout")
              settle()
              click_row("agent")
              # Past the popout's closing, when DMS gives focus back to the window before.
              time.sleep(3)
              if not tab("agent")["shown"]:
                  failed.append(opened.__name__)
              rextile("hide agent")
              wait_for(lambda: not tab("agent")["shown"], "the tab to hide")
              point(*AWAY)
              time.sleep(1)
          assert not failed, failed

          by_key()
          wait_for(popout, "the popout")
          settle()
          point(*AWAY)
          click()
          wait_for(lambda: popout() is None, "a click elsewhere to close the popout")

          machine.succeed("as-user systemctl --user stop regular")
          rextile("show agent")

      with subtest("with a tab shown, a click on another switches to it"):
          failed = []
          for opened, name, other in [
              (open_popout, "quiet", "agent"),
              (by_click, "agent", "quiet"),
              (by_key, "quiet", "agent"),
          ]:
              point(*AWAY)
              time.sleep(1)
              opened()
              wait_for(popout, "the popout")
              settle()
              click_row(name)
              time.sleep(3)
              if not tab(name)["shown"] or tab(other)["shown"]:
                  failed.append((opened.__name__, name))
                  rextile(f"show {name}")
                  time.sleep(1)
          assert not failed, failed

      with subtest("an open popout follows new tabs"):
          point(*AWAY)
          open_popout()
          _, _, _, before = popout()
          rex_rows = len(overview()["rows"])
          rextile(f"new-tab {next(s['session_id'] for s in listing()['sessions'] if s['label'] == 'quiet')}")
          wait_for(lambda: len(overview()["rows"]) == rex_rows + 1, "the new row")
          wait_for(lambda: popout() and popout()[3] == before + ROW_HEIGHT, "the popout to grow")
          settle()
          machine.screenshot("tabs")

      with subtest("an open popout asks for actions again only when what they act on changed"):
          # Not with a wrapper around rextile: a slower one can leave the popout stuck open.
          shell = machine.succeed("ps -o ppid= -p $(pgrep -u alice -f 'rextile watch')").strip()
          machine.succeed(f"systemd-run --unit=execs strace -f -e trace=execve -o /tmp/execs -p {shell}")

          def asked():
              return int(machine.succeed("grep -c '\"actions\", \"--json\"' /tmp/execs || true"))

          reopen_popout()
          wait_for(lambda: asked() > 0, "the popout to ask for the actions")
          before = asked()
          block = tab("quiet")["blocks"][0]["block_id"]
          titles = r"for i in 1 2 3 4 5 6; do printf '\033]0;busy %s\007' $i; sleep 0.4; done"
          rex(f"send -b {block} --submit {shlex.quote(titles)}")
          wait_for(lambda: tab("quiet")["name"].startswith("busy"), "the title")
          time.sleep(3)
          assert asked() == before, (asked(), before)

          session = session_id("quiet")
          rextile(f"rename {session} calmer")
          wait_for(lambda: asked() > before, "the actions to be asked for again")
          rextile(f"rename {session} quiet")
          machine.succeed("systemctl stop execs")

      with subtest("a minimized pane is counted, has a row under its tab, and a click brings it back"):
          ids = {"session_id": session_id("quiet")}
          shell_pane = {"block": {"flavor": "com.superlogical.terminal.shell"}}
          layer = rex_call("session.new_layer", ids | {"bounds": [0.2, 0.2, 0.6, 0.6], "layout": shell_pane})
          [hidden] = layer["block_ids"]

          def workspace_of(block):
              clients = json.loads(machine.succeed("as-user hyprctl clients -j"))
              found = [c["workspace"]["name"] for c in clients if c["class"] == block_class(block)]
              return found[0] if found else None

          def minimized():
              return [row for row in overview()["rows"] if row["kind"] == "minimized"]

          wait_for(lambda: workspace_of(hidden), "the floating pane", 60)
          home = workspace_of(hidden)
          rex(f"send -b {hidden} --submit {shlex.quote(r"printf '\033]0;tests\007'; sleep 1000")}")
          rex_call("session.set_layer_state", ids | {"layer_id": layer["layer_id"], "state": "minimized"})
          wait_for(lambda: workspace_of(hidden) == "special:rex-minimized", "it to minimize")
          wait_for(lambda: [row["name"] for row in minimized()] == ["tests"], "its row")
          assert overview()["counts"]["minimized"] == 1, overview()

          point(*AWAY)
          time.sleep(1)
          open_popout()
          machine.screenshot("minimized")
          click_row("tests")
          wait_for(lambda: workspace_of(hidden) == home, "the click to bring it back")
          wait_for(lambda: popout() is None, "the popout to close")
          assert minimized() == [], overview()
          rex_call("session.close_layer", ids | {"layer_id": layer["layer_id"]})
          wait_for(lambda: workspace_of(hidden) is None, "it to close")

      def launcher():
          return layer_of("dms:spotlight")

      def open_launcher():
          """The launcher in Rex mode, as a key would open it."""
          point(*AWAY)
          wait_for(lambda: popout() is None, "the popout to close")
          machine.succeed("as-user dms ipc call spotlight openQuery 'rx '")
          wait_for(launcher, "the launcher")
          settle()

      def type_in_launcher(text):
          machine.send_chars(text)
          # Its search's debounce.
          time.sleep(2)

      def enter():
          settled(lambda: machine.send_key("ret"))

      with subtest("the launcher's Rex mode shows a tab, and makes, renames and kills a session"):
          rextile("hide agent")
          wait_for(lambda: not tab("agent")["shown"], "the tab to hide")
          open_launcher()
          machine.screenshot("launcher")
          # Its tab first.
          type_in_launcher("agent")
          enter()
          wait_for(lambda: tab("agent")["shown"], "the tab the launcher showed")

          # Input after a colon.
          open_launcher()
          type_in_launcher("new session : scratch")
          machine.screenshot("launcher-input")
          enter()
          wait_for(lambda: "scratch" in sessions(), "the session named in the launcher")

          # A rename asks for the name, starting from the old one.
          open_launcher()
          type_in_launcher("rename scratch")
          enter()
          wait_for(launcher, "the launcher to ask for the name")
          machine.screenshot("launcher-rename")
          type_in_launcher("pad")
          enter()
          wait_for(lambda: "scratchpad" in sessions(), "the session's new name")

          # Enter on the name it starts from changes nothing: an unnamed tab stays unnamed.
          [unnamed] = sessions()["scratchpad"]
          word = max(re.findall(r"[a-z0-9]+", unnamed["name"].lower()), key=len)
          open_launcher()
          type_in_launcher(f"rename {word} scratchpad")
          enter()
          wait_for(launcher, "the launcher to ask for the name")
          enter()
          wait_for(lambda: launcher() is None, "the launcher to close")
          time.sleep(1)
          [after] = sessions()["scratchpad"]
          assert after["label"] == unnamed["label"], (unnamed, after)

          scratch = session_id("scratchpad")
          open_launcher()
          type_in_launcher("clear name scratchpad")
          enter()
          wait_for(lambda: "scratchpad" not in sessions(), "the name to clear")
          rextile(f"rename {scratch} scratchpad")

          # A kill asks first.
          open_launcher()
          type_in_launcher("kill scratchpad")
          enter()
          wait_for(launcher, "the launcher to ask")
          machine.screenshot("launcher-confirm")
          assert "scratchpad" in sessions(), "killed without asking"
          enter()
          wait_for(lambda: "scratchpad" not in sessions(), "the session to go")
          wait_for(lambda: launcher() is None, "the launcher to close")

      with subtest("an open launcher asks for the actions once"):
          shell = machine.succeed("ps -o ppid= -p $(pgrep -u alice -f 'rextile watch')").strip()
          machine.succeed(f"systemd-run --unit=launches strace -f -e trace=execve -o /tmp/launches -p {shell}")
          open_launcher()
          time.sleep(5)
          asks = int(machine.succeed("grep -c '\"actions\", \"--json\"' /tmp/launches || true"))
          machine.send_key("esc")
          wait_for(lambda: launcher() is None, "the launcher to close")
          machine.succeed("systemctl stop launches")
          assert asks == 1, asks

      with subtest("the launcher sends another program's window to a tab and back"):
          def windows():
              clients = json.loads(machine.succeed("as-user hyprctl clients -j"))
              return {c["class"]: c["workspace"]["name"] for c in clients}

          def focused():
              return json.loads(machine.succeed("as-user hyprctl activewindow -j")).get("class")

          def open_window(name):
              machine.succeed(f"as-user systemd-run --user --unit={name} -E WAYLAND_DISPLAY ${pkgs.foot}/bin/foot --app-id {name}")
              wait_for(lambda: focused() == name, "the window", 30)

          def open_sends():
              point(*AWAY)
              wait_for(lambda: popout() is None, "the popout to close")
              machine.succeed("as-user dms ipc call spotlight openQuery 'rx send '")
              wait_for(launcher, "the launcher")
              settle()

          current = overview()["current"]
          if current:
              rextile(f"hide {current['target']}")
          open_window("first")
          open_window("second")
          regular = windows()["second"]
          home = "special:" + tab("agent")["workspace"]

          open_sends()
          machine.screenshot("launcher-send")
          type_in_launcher("agent")
          enter()
          wait_for(lambda: windows()["second"] == home, "the window in the tab")
          wait_for(lambda: tab("agent")["shown"] and focused() == "second", "it to show with the focus")
          assert windows()["first"] == regular, windows()

          # Out comes first, for the window focused now rather than at the last opening.
          open_sends()
          machine.screenshot("launcher-send-out")
          enter()
          wait_for(lambda: windows()["second"] == regular, "the window outside")

          machine.succeed("as-user hyprctl dispatch 'hl.dsp.focus({ window = \"class:first\" })'")
          wait_for(lambda: focused() == "first", "the other window to have the focus")
          # At once, before newer actions can have come.
          machine.succeed("as-user dms ipc call spotlight openQuery 'rx send agent'")

          def pressed():
              if launcher():
                  machine.send_key("ret")
              return windows()["first"] == home

          wait_for(pressed, "the other window in the tab")
          assert windows()["second"] == regular, "it sent the window from before"
          machine.succeed("as-user systemctl --user stop first second")
          wait_for(lambda: "first" not in windows(), "it to close")

      with subtest("the widget's IPC toggles the popout, for a key"):
          point(*AWAY)
          wait_for(lambda: popout() is None, "the popout to close")
          machine.succeed("as-user dms ipc call widget toggle rextile")
          wait_for(popout, "the popout")
          machine.succeed("as-user dms ipc call widget toggle rextile")
          wait_for(lambda: popout() is None, "the popout to close")

      with subtest("a toggle whose tab is gone can open the popout instead"):
          machine.succeed("as-user systemctl --user stop rextile")
          machine.succeed("as-user sh -c 'echo -n rex-gone > ~/.local/state/rextile/last-tab'")
          machine.succeed("as-user systemctl --user start rextile")
          machine.wait_until_succeeds("as-user rextile ls | grep -q quiet", timeout=30)
          machine.succeed("as-user sh -c 'rextile toggle || dms ipc call widget toggle rextile'")
          wait_for(popout, "the popout")
          # It opens empty, and fills once the widget has reached the new daemon.
          time.sleep(4)
          click_row("quiet")
          wait_for(lambda: (overview()["current"] or {}).get("session") == "quiet", "the clicked session")
          machine.succeed("as-user rextile toggle")
          wait_for(lambda: overview()["current"] is None or not any(r["shown"] for r in overview()["rows"]), "the tab to hide")

      with subtest("the widget outlasts the daemon"):
          machine.succeed("as-user systemctl --user stop rextile")
          open_popout()
          machine.screenshot("offline")
          point(*AWAY)
          wait_for(lambda: popout() is None, "the popout to close")

          machine.succeed("as-user systemctl --user start rextile")
          machine.wait_until_succeeds("as-user rextile ls | grep -q quiet", timeout=30 * PATIENCE)
          rextile("show agent")
          wait_for(lambda: tab("agent")["shown"], "the agent's tab")
          # Its watch starts again within its restart delay.
          time.sleep(4)
          open_popout()
          click_row("quiet")
          wait_for(lambda: overview()["current"]["session"] == "quiet", "the clicked session")

      ${base.epilogue}
    '';
}
