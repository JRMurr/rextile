# NixOS VM test: Rex's file browser and file viewer as windows, driven by the keyboard, with a
# picture that reaches the screen. Run with `nix build .#checks.x86_64-linux.vm-viewer -L`.
{
  pkgs,
  rex,
  module,
}:
let
  base = import ./base.nix {
    inherit
      pkgs
      rex
      module
      ;
  };

  # One color that nothing else on screen has.
  pictureColor = "#FF00C8";
  files = pkgs.runCommand "viewer-files" { nativeBuildInputs = [ pkgs.imagemagick ]; } ''
    mkdir $out
    magick -size 200x200 'xc:${pictureColor}' PNG24:$out/picture.png
    printf 'region,total\nnorth,1200\n' > $out/sales.csv
  '';

  # Asks where the cursor is, and keeps every answer that comes.
  askCursor = pkgs.writeShellScript "ask-cursor" ''
    stty raw -echo
    printf '\033[6n'
    timeout --foreground 3 cat > /tmp/answers
    stty sane
    touch /tmp/asked
  '';

  # Shows a file viewer's pane in another terminal, once it asked Rex which pane it has.
  ownViewer = pkgs.writeShellScript "own-viewer" ''
    rex whoami --json | ${pkgs.jq}/bin/jq -r .block_id >> /tmp/own-panes
    exec ${pkgs.foot}/bin/foot --app-id "$REXTILE_CLASS" \
      rextile pane "$REX_SESSION" "$REX_BLOCK"
  '';
  # Its window can't be told for its pane's.
  strayBrowser = pkgs.writeShellScript "stray-browser" ''
    echo run >> /tmp/stray-runs
    exec ${pkgs.foot}/bin/foot --app-id stray sleep infinity
  '';
  strayTimeout = 5;
  programsConfig =
    machine:
    pkgs.writeText "programs.toml" ''
      server = "${base.rexSocket}"
      term = "${pkgs.lib.getExe' machine.services.rextile.term.package "rextile-term"}"
      spawn_timeout_secs = ${toString strayTimeout}

      [programs]
      "com.superlogical.viewer.file" = "${ownViewer}"
      "com.superlogical.fs.browser" = "${strayBrowser}"
    '';
in
pkgs.testers.runNixOSTest {
  name = "rextile-vm-viewer";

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
      pkgs.grim
      pkgs.imagemagick
    ];
  };

  testScript = { nodes, ... }: ''
    ${base.prelude}
    start_session()
    wait_for_daemon()

    BROWSER = "com.superlogical.fs.browser"
    VIEWER = "com.superlogical.viewer.file"
    # Fewer would be a stray match; the picture covers tens of thousands.
    PICTURE_PIXELS = 1000

    def blocks():
        sessions = listing()["sessions"]
        return [b["block_id"] for s in sessions for w in s["windows"] for b in w["blocks"]]

    def titles():
        """Our windows' titles, by block."""
        clients = json.loads(machine.succeed("as-user hyprctl clients -j"))
        prefix = "dev.rextile.b"
        return {
            "block:" + c["class"].removeprefix(prefix): c["title"]
            for c in clients
            if c["class"].startswith(prefix)
        }

    def focus(block):
        window = block_class(block)
        dispatch(f'hl.dsp.focus({{ window = "class:{window}" }})')
        wait_for(
            lambda: json.loads(machine.succeed("as-user hyprctl activewindow -j")).get("class") == window,
            f"{block} to take focus",
        )

    def new_block(flavor, **options):
        return rex(f"block new -s files {flavor} '{json.dumps(options)}'").strip()

    def screen(block):
        return rex(f"capture -b {block}")

    def shown_titled(block, text):
        wait_for(lambda: text in titles().get(block, ""), f"a window titled {text}", 60)

    def picture_pixels():
        machine.succeed("as-user grim /tmp/screen.png")
        return int(machine.succeed(
            "magick /tmp/screen.png -fuzz 2% -fill black +opaque '${pictureColor}'"
            " -fill white -opaque '${pictureColor}' -format '%[fx:round(mean*w*h)]' info:"
        ))

    rex("new files")
    wait_for(lambda: len(blocks()) == 1, "the session")
    shell = blocks()[0]
    rextile("show files")
    wait_for(lambda: shell in titles(), "the shell's window", 60)

    with subtest("a program's question to the terminal is answered once"):
        rex(f"send -b {shell} --submit ${askCursor}")
        machine.wait_until_succeeds("test -e /tmp/asked", timeout=20 * PATIENCE)
        answers = machine.succeed("cat /tmp/answers")
        assert answers.count("R") == 1, repr(answers)

    with subtest("a file browser opens as a window, titled with its folder"):
        browser = new_block(BROWSER, working_dir="${files}")
        shown_titled(browser, "${files}")
        assert browser in blocks(), blocks()

    with subtest("typing in the browser opens a file in a viewer's window"):
        wait_for(lambda: "sales.csv" in screen(browser), "the files to be listed")
        focus(browser)
        before = set(blocks())
        machine.send_chars("/sales\n")
        wait_for(lambda: set(blocks()) - before, "the viewer")
        table = (set(blocks()) - before).pop()
        shown_titled(table, "sales.csv")
        wait_for(lambda: "1200" in screen(table), "the table")

    with subtest("a key closes the viewer and its window"):
        focus(table)
        machine.send_key("q")
        wait_for(lambda: table not in titles() and table not in blocks(), "the viewer to close")

    with subtest("a viewer's picture is on screen, though drawn before its window opened"):
        assert picture_pixels() < PICTURE_PIXELS
        picture = new_block(VIEWER, path="${files}/picture.png")
        shown_titled(picture, "picture.png")
        wait_for(lambda: picture_pixels() > PICTURE_PIXELS, "the picture", 30)
        machine.screenshot("picture")

    with subtest("the picture comes back in a new window"):
        machine.succeed("as-user systemctl --user stop rextile")
        for block in titles():
            window = block_class(block)
            dispatch(f'hl.dsp.window.close({{ window = "class:{window}" }})')
        wait_for(lambda: not titles(), "the windows to close")
        assert picture_pixels() < PICTURE_PIXELS

        machine.succeed("as-user systemctl --user start rextile")
        machine.wait_until_succeeds("as-user rextile ls | grep -q files", timeout=30 * PATIENCE)
        rextile("show files")
        shown_titled(picture, "picture.png")
        wait_for(lambda: picture_pixels() > PICTURE_PIXELS, "the picture", 30)

    with subtest("the user's programs show the types of pane they are set for"):
        machine.succeed("as-user systemctl --user stop rextile")
        for block in titles():
            window = block_class(block)
            dispatch(f'hl.dsp.window.close({{ window = "class:{window}" }})')
        wait_for(lambda: not titles(), "the windows to close")
        rex(f"block close {shell}")
        table = new_block(VIEWER, path="${files}/sales.csv")

        machine.succeed(
            "as-user systemd-run --user --unit=rextile-programs"
            " rextile --config ${programsConfig nodes.machine} daemon"
        )
        machine.wait_until_succeeds("as-user rextile ls | grep -q files", timeout=30 * PATIENCE)
        rextile("show files")
        shown_titled(table, "sales.csv")
        wait_for(lambda: "1200" in screen(table), "the table")
        assert machine.succeed("cat /tmp/own-panes").split().count(table) == 1
        machine.succeed("pgrep -x foot")

    with subtest("a program whose window isn't its pane's runs once"):
        machine.wait_until_succeeds(
            "as-user journalctl --user -u rextile-programs | grep -q \"didn't open in\"",
            timeout=60 * PATIENCE,
        )
        time.sleep(2 * ${toString strayTimeout})
        assert machine.succeed("cat /tmp/stray-runs").split() == ["run"]
  '';
}
