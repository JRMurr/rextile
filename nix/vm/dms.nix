# NixOS VM test: rextile's plugin in a running DankMaterialShell. Run with
# `nix build .#checks.x86_64-linux.vm-dms -L`.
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

  settings = (pkgs.formats.json { }).generate "settings.json" {
    configVersion = 42;
    barConfigs = [
      {
        id = "main";
        name = "Main";
        enabled = true;
        position = 0;
        screenPreferences = [ "all" ];
        leftWidgets = [ { id = "rextile"; } ];
        centerWidgets = [ ];
        rightWidgets = [ ];
        hoverPopouts = true;
      }
    ];
  };
  pluginSettings = (pkgs.formats.json { }).generate "plugin_settings.json" {
    rextile = {
      enabled = true;
      inherit icons;
    };
  };
  # An icon for the reporting program, in a colour nothing else has.
  iconColor = "#ff00ff";
  icons = pkgs.runCommand "icons" { nativeBuildInputs = [ pkgs.imagemagick ]; } ''
    mkdir $out
    magick -size 64x64 "xc:${iconColor}" $out/agent.png
  '';
in
pkgs.testers.runNixOSTest {
  name = "rextile-vm-dms-${terminal}";

  nodes.machine = {
    imports = [ base.machine ];
    services.rextile = {
      enable = true;
      settings = {
        server = base.rexSocket;
        spawn_timeout_secs = 300;
      };
    };
    environment.systemPackages = [
      pkgs.dux-shell
      pkgs.quickshell
      pkgs.python3
      pkgs.strace
    ];
    fonts.packages = [ pkgs.dejavu_fonts ];
  };

  testScript =
    { nodes, ... }:
    ''
      import re
      import shlex
      import subprocess

      ${base.prelude}
      start_session()
      wait_for_daemon()

      def tab(label):
          return listed(label)["windows"][0]

      def overview():
          return listing()["overview"]

      # SessionRow.qml's.
      ROW_HEIGHT = 32
      APP_ROW_HEIGHT = 44
      # DMS's.
      MENU_PADDING = 4
      MENU_ITEM_HEIGHT = 40
      MENU_GAP = 2
      PILL = (30, 23)
      AWAY = (900, 600)

      def layer_of(namespace):
          """A layer's rectangle: x, y, width, height."""
          layers = json.loads(machine.succeed("as-user hyprctl layers -j"))
          return next(
              (
                  (layer["x"], layer["y"], layer["w"], layer["h"])
                  for monitor in layers.values()
                  for level in monitor["levels"].values()
                  for layer in level
                  if layer["namespace"] == namespace
              ),
              None,
          )

      def popout():
          """The open popout's rectangle, with its shadow."""
          return layer_of("dms:plugins:rextile")

      def click(button=QEMU_LEFT_BUTTON):
          machine.send_monitor_command(f"mouse_button {button}")
          machine.send_monitor_command("mouse_button 0")

      # Footer.qml's, with its hosts collapsed: the hosts' line, and the forwards under a header.
      def footer_rows():
          forwards = json.loads(rextile("forwards --json"))
          return 1 + (1 + len(forwards) if forwards else 0)

      def content_top(expanded=0):
          """The top of the open popout's content, which is centered in it, and its rows' heights.
          `expanded` is how many lines the hosts' line shows under it."""
          rows = overview()["rows"]
          heights = [APP_ROW_HEIGHT if row["app"] else ROW_HEIGHT for row in rows]
          x, y, width, height = popout()
          return y + (height - sum(heights) - (footer_rows() + expanded) * ROW_HEIGHT) // 2, heights

      def click_row(name, button=QEMU_LEFT_BUTTON):
          """Clicks a row of the open popout. Returns where."""
          rows = overview()["rows"]
          index = [row["name"] for row in rows].index(name)
          x, y, width, height = popout()
          top, heights = content_top()
          at = (x + width // 2, top + sum(heights[:index]) + heights[index] // 2)
          point(*at)
          time.sleep(1)
          click(button)
          return at

      def click_item(corner, index):
          """Clicks an item of the row menu opened at `corner`."""
          x, y = corner
          point(x + 40, y + MENU_PADDING + index * (MENU_ITEM_HEIGHT + MENU_GAP) + MENU_ITEM_HEIGHT // 2)
          time.sleep(1)
          click()
          time.sleep(1)

      def item_of(target, id):
          """Where RowMenu.qml puts the action: what asks first goes last."""
          actions = json.loads(rextile("actions --json"))
          own = [a for a in actions if a["target"] == target and a["id"] != "show"]
          ordered = [a for a in own if not a["confirm"]] + [a for a in own if a["confirm"]]
          return next(i for i, a in enumerate(ordered) if a["id"] == id)

      def open_menu(name):
          corner = click_row(name, QEMU_RIGHT_BUTTON)
          wait_for(lambda: layer_of("rextile:menu"), "the menu")
          time.sleep(1)
          return corner

      def reopen_popout():
          point(*AWAY)
          wait_for(lambda: popout() is None, "the popout to close")
          open_popout()

      def sessions():
          return {s["label"]: s["windows"] for s in listing()["sessions"]}

      def icon_pixels(screenshot):
          """How much of a screenshot is in the icon's colour."""
          share = subprocess.check_output([
              "${pkgs.imagemagick}/bin/magick", f"{machine.out_dir}/{screenshot}.png",
              "-fill", "black", "-fuzz", "5%", "+opaque", "${iconColor}", "-format", "%[fx:mean]", "info:",
          ])
          return float(share)

      def open_popout():
          point(*PILL)
          wait_for(popout, "the popout")
          # Its opening animation.
          time.sleep(1)

      rex("new quiet")
      rex("new agent")
      wait_for(lambda: len(listing()["sessions"]) == 2, "the sessions")
      block = tab("agent")["blocks"][0]["block_id"]
      rex(f"send -b {block} --submit 'sh ${./report-blocked.sh}'")
      wait_for(lambda: overview()["counts"]["needs_user"] == 1, "the report")

      machine.succeed(
          "as-user mkdir -p /home/alice/.config/dms/plugins",
          "as-user ln -s ${settings} /home/alice/.config/dms/settings.json",
          "as-user ln -s ${pluginSettings} /home/alice/.config/dms/plugin_settings.json",
          # No welcome pages.
          "as-user touch /home/alice/.config/dms/.firstlaunch /home/alice/.config/dms/.changelog-2.1",
          "as-user ln -s ${nodes.machine.services.rextile.package}/share/rextile/dms /home/alice/.config/dms/plugins/rextile",
          "as-user systemd-run --user --unit=shell -E PATH -E WAYLAND_DISPLAY -E HYPRLAND_INSTANCE_SIGNATURE dms run --session",
      )

      with subtest("the pill loads"):
          # Before its bar is up, `dms ipc` deletes the files a starting DMS is unpacking.
          wait_for(lambda: layer_of("dms:bar"), "DMS's bar", 60)
          machine.wait_until_succeeds("as-user dms ipc call widget list | grep -q '^rextile .visible'", timeout=10 * PATIENCE)
          time.sleep(1)
          machine.screenshot("pill")

      with subtest("resting on the pill opens the popout, and leaving closes it"):
          open_popout()
          assert overview()["rows"][1]["message"] == "Run the tests?", overview()
          machine.screenshot("popout")
          assert icon_pixels("popout") > 0, "no icon"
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
          time.sleep(1)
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
              time.sleep(1)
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
          time.sleep(1)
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
              time.sleep(1)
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
          time.sleep(1)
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

      with subtest("a right click renames a session and a tab"):
          point(*AWAY)
          wait_for(lambda: popout() is None, "the popout to close")
          shown = overview()["current"]["target"]

          open_popout()
          corner = open_menu("quiet")
          machine.screenshot("menu")
          # After New tab.
          click_item(corner, 1)
          # Hovering away no longer closes it.
          point(*AWAY)
          time.sleep(2)
          machine.screenshot("rename")
          machine.send_chars("calm one\n")
          wait_for(lambda: "calm one" in sessions(), "the session's new name")

          window = sessions()["calm one"][1]["window_id"]
          rextile(f"rename {window} draft")
          open_popout()
          click_item(open_menu("draft"), 0)
          machine.send_chars("notes\n")
          wait_for(lambda: sessions()["calm one"][1]["label"] == "notes", "the tab's new name")
          assert sessions()["calm one"][1]["window_id"] == window

          # Enter on an untouched name changes nothing, and nor does an emptied one.
          named = item_of(window, "clear-name")
          for keys in [[], ["delete"]]:
              reopen_popout()
              click_item(open_menu("notes"), 0)
              for key in keys:
                  machine.send_key(key)
              machine.send_key("ret")
              time.sleep(1)
              assert sessions()["calm one"][1]["label"] == "notes", sessions()

          reopen_popout()
          click_item(open_menu("notes"), named)
          wait_for(lambda: sessions()["calm one"][1]["label"] != "notes", "the name to clear")
          rextile(f"rename {window} notes")

          # Escape keeps the name, and the popout open.
          open_popout()
          click_item(open_menu("notes"), 0)
          machine.send_chars("scrapped")
          machine.send_key("esc")
          time.sleep(1)
          assert popout(), "escape closed the popout"
          assert sessions()["calm one"][1]["label"] == "notes", sessions()
          point(*AWAY)
          wait_for(lambda: popout() is None, "the popout to close")
          time.sleep(2)
          assert overview()["current"]["target"] == shown, "the shown tab changed"
          rextile("rename 'calm one' quiet")

      with subtest("a right click opens and closes tabs, and kills after asking"):
          open_popout()
          click_item(open_menu("quiet"), 0)
          wait_for(lambda: len(sessions()["quiet"]) == 3, "the new tab")
          wait_for(lambda: popout() is None, "the popout to close")
          point(*AWAY)

          extra = sessions()["quiet"][2]["window_id"]
          rextile(f"rename {extra} extra")
          close = item_of(extra, "close-tab")
          open_popout()
          corner = open_menu("extra")
          click_item(corner, close)
          machine.screenshot("confirm")
          assert len(sessions()["quiet"]) == 3, "closed without asking"
          # Cancel.
          click_item(corner, 1)
          wait_for(lambda: layer_of("rextile:menu") is None, "the menu to close")
          assert len(sessions()["quiet"]) == 3, "closed though cancelled"
          reopen_popout()
          corner = open_menu("extra")
          click_item(corner, close)
          click_item(corner, 0)
          wait_for(lambda: len(sessions()["quiet"]) == 2, "the tab to close")

          rex("new doomed")
          wait_for(lambda: "doomed" in sessions(), "the session")

          # A move shows the tab, so the popout gets out of its way.
          rextile(f"new-tab {session_id('doomed')}")
          moving = sessions()["doomed"][1]["window_id"]
          rextile(f"rename {moving} moving")
          reopen_popout()
          click_item(open_menu("moving"), item_of(moving, "move-to"))
          wait_for(lambda: all(w["window_id"] != moving for w in sessions()["doomed"]), "the tab to move")
          wait_for(lambda: popout() is None, "the popout to close")
          rextile(f"close-tab {moving}")

          reopen_popout()
          corner = open_menu("doomed")
          click_item(corner, item_of(session_id("doomed"), "kill"))
          assert "doomed" in sessions(), "killed without asking"
          click_item(corner, 0)
          wait_for(lambda: "doomed" not in sessions(), "the session to go")
          rextile("show quiet")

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

      # Footer.qml's: a line's buttons, from its right.
      BUTTON = 28
      BUTTON_GAP = 4
      # Widget.qml's, and DMS's padding around it, between 16 and 20: the middle is within reach.
      POPOUT_WIDTH = 460
      CONTENT_PADDING = 18

      def click_footer(line, button=None, expanded=0):
          """Clicks a footer line, or its `button`th button from the right."""
          x, _, width, _ = popout()
          top, heights = content_top(expanded)
          right = x + width // 2 + POPOUT_WIDTH // 2 - CONTENT_PADDING - BUTTON_GAP
          at_x = x + width // 2 if button is None else right - BUTTON // 2 - button * (BUTTON + BUTTON_GAP)
          point(at_x, top + sum(heights) + line * ROW_HEIGHT + ROW_HEIGHT // 2)
          time.sleep(1)
          click()
          time.sleep(1)

      with subtest("a right click on the server's name makes a session, named or not, and shows it"):
          reopen_popout()
          machine.screenshot("header")
          corner = open_menu("local")
          machine.screenshot("header-menu")
          click_item(corner, 0)
          # Typing keeps it open.
          point(*AWAY)
          time.sleep(2)
          machine.screenshot("new-session")
          machine.send_chars("from the bar\n")
          wait_for(lambda: "from the bar" in sessions(), "the new session")
          wait_for(lambda: tab("from the bar")["shown"], "it to show")
          wait_for(lambda: popout() is None, "the popout to close")
          rextile("kill 'from the bar'")
          wait_for(lambda: "from the bar" not in sessions(), "it to go")

          # Escape makes none.
          existing = set(sessions())
          open_popout()
          click_item(open_menu("local"), 0)
          machine.send_chars("scrapped")
          machine.send_key("esc")
          time.sleep(1)
          assert popout(), "escape closed the popout"
          assert set(sessions()) == existing, sessions()

          reopen_popout()
          click_item(open_menu("local"), 0)
          machine.send_key("ret")
          wait_for(lambda: len(sessions()) == len(existing) + 1, "the unnamed session")
          [unnamed] = set(sessions()) - existing
          rextile(f"kill {session_id(unnamed)}")
          wait_for(lambda: set(sessions()) == existing, "it to go")

      with subtest("the footer adds a host, a right click opens a port of its pane here, and both go again"):
          machine.succeed("as-user systemd-run --user --unit=attic attic-isolated")
          machine.wait_until_succeeds("test -S ${base.runtimeDir}/attic.sock", timeout=30 * PATIENCE)
          point(*AWAY)
          wait_for(lambda: popout() is None, "the popout to close")

          open_popout()
          # Expanded: the hosts' line, and the one to add a host, as there are none.
          click_footer(footer_rows() - 1)
          click_footer(footer_rows(), expanded=1)
          machine.screenshot("add-host")
          machine.send_chars("attic\n")
          machine.send_chars("${base.atticSocket}\n")
          wait_for(lambda: hosts() == {"attic": True}, "the host", 30)

          # Its header is there before it has any session.
          reopen_popout()
          click_item(open_menu("attic"), 0)
          machine.screenshot("new-session-host")
          machine.send_chars("loft\n")
          wait_for(lambda: "loft" in sessions(), "the host's new session", 30)
          assert listed("loft")["host"] == "attic", listed("loft")
          wait_for(lambda: popout() is None, "the popout to close")
          rextile("kill loft")
          wait_for(lambda: "loft" not in sessions(), "it to go", 30)

          attic("new upstairs")
          wait_for(lambda: "upstairs" in sessions(), "the host's session", 30)
          block = tab("upstairs")["blocks"][0]["block_id"]
          machine.succeed("as-user sh -c 'mkdir -p /tmp/web && echo from-the-attic > /tmp/web/index.html'")
          attic(f"send -b {block} --submit 'cd /tmp/web && python3 -m http.server 7000 --bind 127.0.0.1'")
          wait_for(lambda: "7000" in rextile("ports"), "the pane's program to listen", 30)
          machine.fail("curl -sS --max-time 5 http://localhost:7000/")
          rextile(f"rename {tab('upstairs')['window_id']} web")

          reopen_popout()
          corner = open_menu("web")
          machine.screenshot("port-menu")
          machine.succeed("rm -f /tmp/opened")
          click_item(corner, item_of(tab("upstairs")["window_id"], "open-port"))
          machine.wait_until_succeeds("test -s /tmp/opened", timeout=20 * PATIENCE)
          assert machine.succeed("cat /tmp/opened").strip() == "http://localhost:7000/"
          assert machine.succeed("curl -sS --max-time 5 http://localhost:7000/index.html").strip() == "from-the-attic"

          reopen_popout()
          wait_for(lambda: footer_rows() == 3, "the forward")
          time.sleep(1)
          machine.screenshot("forward")
          # Under the forwards' header.
          click_footer(1, button=0)
          wait_for(lambda: json.loads(rextile("forwards --json")) == [], "the forward to stop")
          machine.fail("curl -sS --max-time 5 http://localhost:7000/")

          reopen_popout()
          click_footer(0)
          # The host, and the line to add one. Asks first.
          click_footer(1, button=0, expanded=2)
          assert hosts() == {"attic": True}, "removed without asking"
          machine.screenshot("remove-host")
          click_footer(1, button=1, expanded=2)
          wait_for(lambda: hosts() == {}, "the host to go")
          machine.succeed("as-user systemctl --user stop attic")

      def launcher():
          return layer_of("dms:spotlight")

      def open_launcher():
          """The launcher in Rex mode, as a key would open it."""
          point(*AWAY)
          wait_for(lambda: popout() is None, "the popout to close")
          machine.succeed("as-user dms ipc call spotlight openQuery 'rx '")
          wait_for(launcher, "the launcher")
          time.sleep(2)

      def type_in_launcher(text):
          machine.send_chars(text)
          # Its search's debounce.
          time.sleep(2)

      def enter():
          machine.send_key("ret")
          time.sleep(2)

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
              time.sleep(2)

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

      journal = machine.succeed("as-user journalctl --user -u shell -o cat")
      ours = [line for line in journal.splitlines() if any(name in line for name in ["plugins/rextile", "SessionRow", "RowMenu", "Launcher.qml", "Rextile.qml"])]
      assert not ours, ours
    '';
}
