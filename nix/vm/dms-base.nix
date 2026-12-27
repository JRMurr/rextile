# What the VM tests of rextile's plugin in a running DankMaterialShell share: base.nix, with DMS
# and helpers to drive the plugin.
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
base
// {
  machine = {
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

  # `package` is rextile's, whose plugin DMS loads.
  prelude = package: ''
    import hashlib
    import subprocess
    import tempfile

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

    # Longer than an animation goes without a change.
    STILL = 0.3
    MOST_MOVING = 2 * SLOW

    def screen():
        """What is on screen, to tell whether it changed."""
        with tempfile.NamedTemporaryFile() as dump:
            machine.send_monitor_command(f"screendump {dump.name}")
            return hashlib.sha256(dump.read()).digest()

    def settle():
        """Waits until nothing moves on screen."""
        last, since, started = screen(), time.monotonic(), time.monotonic()
        while time.monotonic() < min(since + STILL, started + MOST_MOVING):
            time.sleep(POLL / 2)
            if (now := screen()) != last:
                last, since = now, time.monotonic()

    def rest_on(x, y):
        """Rests the pointer there. What is under it may show that, or have before."""
        before, started = screen(), time.monotonic()
        point(x, y)
        while screen() == before and time.monotonic() < started + SLOW:
            time.sleep(POLL / 2)
        settle()

    def settled(act):
        """Does what changes the screen, and waits until that is over."""
        before = screen()
        act()
        wait_for(lambda: screen() != before, "the screen to change")
        settle()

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
        rest_on(*at)
        click(button)
        return at

    def click_item(corner, index):
        """Clicks an item of the row menu opened at `corner`."""
        x, y = corner
        rest_on(x + 40, y + MENU_PADDING + index * (MENU_ITEM_HEIGHT + MENU_GAP) + MENU_ITEM_HEIGHT // 2)
        settled(click)

    def item_of(target, id):
        """Where RowMenu.qml puts the action: what asks first goes last."""
        actions = json.loads(rextile("actions --json"))
        own = [a for a in actions if a["target"] == target and a["id"] != "show"]
        ordered = [a for a in own if not a["confirm"]] + [a for a in own if a["confirm"]]
        return next(i for i, a in enumerate(ordered) if a["id"] == id)

    def open_menu(name):
        corner = click_row(name, QEMU_RIGHT_BUTTON)
        wait_for(lambda: layer_of("rextile:menu"), "the menu")
        settle()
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
        settle()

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
        "as-user ln -s ${package}/share/rextile/dms /home/alice/.config/dms/plugins/rextile",
        "as-user systemd-run --user --unit=shell -E PATH -E WAYLAND_DISPLAY -E HYPRLAND_INSTANCE_SIGNATURE dms run --session",
    )

    with subtest("the pill loads"):
        # Before its bar is up, `dms ipc` deletes the files a starting DMS is unpacking.
        wait_for(lambda: layer_of("dms:bar"), "DMS's bar", 60)
        machine.wait_until_succeeds("as-user dms ipc call widget list | grep -q '^rextile .visible'", timeout=10 * PATIENCE)
        settle()
        machine.screenshot("pill")
  '';

  # Ends the test script: the plugin logged no problem.
  epilogue = ''
    journal = machine.succeed("as-user journalctl --user -u shell -o cat")
    ours = [line for line in journal.splitlines() if any(name in line for name in ["plugins/rextile", "SessionRow", "RowMenu", "Launcher.qml", "Rextile.qml"])]
    assert not ours, ours
  '';
}
