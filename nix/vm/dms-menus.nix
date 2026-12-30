# NixOS VM test: the menus on the rows of rextile's popout in a running DankMaterialShell, and its
# footer. Run with `nix build .#checks.x86_64-linux.vm-dms-menus -L`.
{
  pkgs,
  rex,
  module,
}:
let
  base = import ./dms-base.nix {
    inherit
      pkgs
      rex
      module
      ;
  };
in
pkgs.testers.runNixOSTest {
  name = "rextile-vm-dms-menus";

  nodes.machine.imports = [ base.machine ];

  testScript =
    { nodes, ... }:
    ''
      ${base.prelude nodes.machine.services.rextile.package}

      # A second tab, for its session's rows to be told apart, and one that is shown.
      rextile(f"new-tab {session_id('quiet')}")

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
          rest_on(at_x, top + sum(heights) + line * ROW_HEIGHT + ROW_HEIGHT // 2)
          settled(click)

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
          # The popout had the keyboard, which can bring back the tab from before.
          time.sleep(1)
          assert tab("from the bar")["shown"], "the tab from before is back"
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
          settle()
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

      ${base.epilogue}
    '';
}
