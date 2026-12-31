# NixOS VM test: shells in rextile-term, whose one process has windows in several tabs. Run with
# `nix build .#checks.x86_64-linux.vm-term -L`.
{
  pkgs,
  rex,
  module,
}:
let
  base = import ./base.nix {
    inherit pkgs rex module;
  };

  actions = pkgs.writeText "init.lua" ''
    rex.action {
      name = "copy_line", title = "Copy a line",
      run = function()
        rex.client.queue("pane.copy_mode.enter")
        rex.client.queue("pane.copy_mode.move", { to = "history_bottom" })
        rex.client.queue("pane.copy_mode.move", { to = "up", count = 5 })
        rex.client.queue("pane.copy_mode.select", { mode = "line" })
        rex.client.queue("pane.copy_mode.yank")
      end,
    }
  '';
in
pkgs.testers.runNixOSTest {
  name = "rextile-vm-term";

  nodes.machine = {
    imports = [ base.machine ];
    services.rextile = {
      enable = true;
      term = {
        theme = "Nord";
        font = "Fira Code";
      };
      settings = {
        server = base.rexSocket;
        spawn_timeout_secs = 300;
      };
    };
    # The second for what the first lacks.
    fonts.packages = [
      pkgs.fira-code
      pkgs.dejavu_fonts
    ];
    environment.systemPackages = [
      pkgs.grim
      pkgs.wl-clipboard
      pkgs.wtype
    ];
  };

  testScript = ''
    ${base.prelude}

    SHELL = {"block": {"flavor": "com.superlogical.terminal.shell"}}
    PAIR = {"split": {"direction": "horizontal", "ratio": 0.5, "before": SHELL, "after": SHELL}}

    def new_tab(label, layout=PAIR):
        """A session with one tab; its workspace and blocks."""
        rex_call("session.create", {"label": label, "initial_windows": [{"layout": layout}]})
        wait_for(lambda: listed(label), "the session")
        [tab] = listed(label)["windows"]
        return "special:" + tab["workspace"], [pane["block_id"] for pane in tab["blocks"]]

    # Its windows may be listed for a moment more.
    killed = None

    def homes():
        """The workspace of each window, by class."""
        clients = json.loads(machine.succeed("as-user hyprctl clients -j"))
        return {c["class"]: c["workspace"]["name"] for c in clients if c["pid"] != killed}

    def expect(tabs):
        want = {block_class(block): home for home, blocks in tabs for block in blocks}
        wait_for(lambda: len(homes()) >= len(want), f"{want}, not {homes()}", 60)
        assert homes() == want, (homes(), want)

    def focused():
        return json.loads(machine.succeed("as-user hyprctl activewindow -j")).get("class")

    def process():
        """The one left once those that asked it for a window have quit."""
        running = lambda: machine.execute("pgrep -x rextile-term")[1].split()
        wait_for(lambda: len(running()) == 1, f"one process, not {running()}")
        return running()[0]

    MONITOR_HEIGHT = 800
    QEMU_AXIS_MAX = 0x7FFF

    def device(*events):
        assert machine.qmp_client
        # Typed as if all arguments were strings.
        machine.qmp_client.send("input-send-event", {"events": list(events)})  # ty: ignore[invalid-argument-type]

    def move(x, y):
        device(*(
            {"type": "abs", "data": {"axis": axis, "value": at * QEMU_AXIS_MAX // size}}
            for axis, at, size in [("x", x, MONITOR_WIDTH), ("y", y, MONITOR_HEIGHT)]
        ))

    def click():
        for down in [True, False]:
            device({"type": "btn", "data": {"button": "left", "down": down}})

    def ctrl(down):
        device({"type": "key", "data": {"down": down, "key": {"type": "qcode", "data": "ctrl"}}})

    machine.succeed("as-user sh -c 'mkdir -p ~/.config/ghostty'")
    bind = r"keybind = ctrl+shift+e=text:echo bound-$((4 + 5))\r"
    machine.succeed(f"cat > /tmp/config <<'EOF'\n{bind}\nEOF")
    machine.succeed("as-user sh -c 'cp /tmp/config ~/.config/ghostty/config'")

    start_session()
    wait_for_daemon()
    work, play = new_tab("work", SHELL), new_tab("play")

    with subtest("windows of one process open in the tabs of their panes"):
        # One at first: a process that is slow to start doesn't answer the next.
        rextile("show work")
        expect([work])
        first = process()
        rextile("show play")
        expect([work, play])
        assert process() == first

    with subtest("a pane of a hidden tab opens there and takes no focus"):
        before = focused()
        assert before in map(block_class, play[1]), before
        rex(f"split -b {work[1][0]}")
        [tab] = listed("work")["windows"]
        work = (work[0], [pane["block_id"] for pane in tab["blocks"]])
        assert len(work[1]) == 2, work
        expect([work, play])
        assert focused() == before, focused()

    with subtest("what is typed goes to the focused pane"):
        machine.succeed("as-user wtype 'echo typed-$((40 + 2))' -k Return")
        block = next(b for b in play[1] if block_class(b) == focused())
        wait_for(lambda: "typed-42" in rex(f"capture -b {block}"), "the typing")
        machine.screenshot("term")

    def shown():
        return rex(f"capture -b {block}")

    def press(keys):
        machine.succeed(f"as-user wtype {keys}")
        time.sleep(SLOW)

    def area():
        """The corner and size of the focused window."""
        clients = json.loads(machine.succeed("as-user hyprctl clients -j"))
        [client] = [c for c in clients if c["class"] == block_class(block)]
        return *client["at"], *client["size"]

    def pixels(x, y, width, height):
        """The colors in part of the screen."""
        image = f"as-user grim -t ppm -g '{x},{y} {width}x{height}' - | tail -c {3 * width * height}"
        dump = machine.succeed(f"{image} | od -An -v -tx1 -w3").replace(" ", "")
        return set(dump.split())

    NORD = "2e3440"
    # Ghostty's for the match a search is at, and for the others.
    CURRENT, FOUND = "f2a57e", "ffe082"

    with subtest("a theme colors the window, and programs hear of it"):
        left, top, _, _ = area()
        assert pixels(left + 1, top + 1, 1, 1) == {NORD}, pixels(left + 1, top + 1, 1, 1)
        ask = r"clear; printf '\e]11;?\e\\'; IFS= read -rsd '\' -t 5 told; echo ''${told#*]}"
        machine.succeed(f"cat > /tmp/ask <<'EOF'\n{ask}\nEOF")
        rex(f"send -b {block} --submit '. /tmp/ask'")
        wait_for(lambda: "11;rgb:2e2e/3434/4040" in shown(), "the background")

    with subtest("keys size the font"):
        def columns():
            method = "size"
            of = {"session_id": session_id("play"), "block_id": block, "method": method}
            return rex_call("block.method", of | {"args": {}})["columns"]

        usual = columns()
        press("-M ctrl -k equal -k equal -k equal -m ctrl")
        wait_for(lambda: columns() < usual, f"fewer columns than {usual}")
        press("-M ctrl -k 0 -m ctrl")
        wait_for(lambda: columns() == usual, f"{usual} columns again")

    with subtest("the user's Ghostty config binds keys"):
        press("-M ctrl -M shift -k e -m shift -m ctrl")
        wait_for(lambda: "\nbound-9" in shown(), "the text of the key")

    def title():
        clients = json.loads(machine.succeed("as-user hyprctl clients -j"))
        [title] = [c["title"] for c in clients if c["class"] == block_class(block)]
        return title

    with subtest("a bell marks the title until a key"):
        assert "🔔" not in title(), title()
        rex(f"send -b {block} --submit \"clear; printf '\\a'\"")
        wait_for(lambda: title().startswith("🔔"), "the bell")
        press("-k Return")
        wait_for(lambda: "🔔" not in title(), "the title as before")

    with subtest("the cursor blinks unless the program has it steady"):
        def looks():
            """How the window looks each time, while nothing happens."""
            time.sleep(SLOW)
            left, top, width, height = area()
            grim = f"as-user grim -t ppm -g '{left},{top} {width}x{height}' - | md5sum"
            return machine.succeed(f"for _ in $(seq 12); do {grim}; date +%T.%N; sleep 0.2; done")

        def expect_looks(count):
            seen = looks()
            found = {line for line in seen.splitlines() if line.endswith("-")}
            assert len(found) == count, f"{len(found)} looks, not {count}:\n{seen}"

        rex(f"send -b {block} --submit \"clear; printf '\\e[1 q'\"")
        expect_looks(2)
        rex(f"send -b {block} --submit \"clear; printf '\\e[2 q'\"")
        expect_looks(1)
        rex(f"send -b {block} --submit \"clear; printf '\\e[0 q'\"")
        expect_looks(2)

    with subtest("underlines come in styles"):
        styles = r"clear; for n in 1 2 3 4 5; do printf '\e[4:%dmunderlined\e[0m\n\n' $n; done"
        machine.succeed(f"cat > /tmp/styles <<'EOF'\n{styles}\nEOF")
        rex(f"send -b {block} --submit '. /tmp/styles'")
        wait_for(lambda: shown().count("underlined") == 5, "the lines")
        time.sleep(SLOW)
        machine.screenshot("underlines")

    with subtest("blocks meet without seams"):
        blocks = r"clear; for n in 1 2 3 4; do printf '██████████\n'; done"
        machine.succeed(f"cat > /tmp/blocks <<'EOF'\n{blocks}\nEOF")
        rex(f"send -b {block} --submit '. /tmp/blocks'")
        wait_for(lambda: "██████████" in shown(), "the blocks")
        time.sleep(SLOW)
        x, y, _, _ = area()
        colors = pixels(x + 5, y + 5, 60, 50)
        assert len(colors) == 1, colors

    with subtest("a pane fades and says so while Rex is away"):
        RED = "ff0000"
        red = r"clear; printf '\e[38;2;255;0;0m██████████\e[0m\n'"
        machine.succeed(f"cat > /tmp/red <<'EOF'\n{red}\nEOF")
        rex(f"send -b {block} --submit '. /tmp/red'")
        wait_for(lambda: RED in pixels(*area()), "the blocks")

        # As when the network goes: nothing says that the connection is over.
        machine.succeed("as-user systemctl --user kill --kill-whom=main -s STOP rex-server")
        wait_for(lambda: RED not in pixels(*area()), "the pane to fade", 15)
        assert title().startswith("[disconnected]"), title()
        machine.screenshot("disconnected")

        machine.succeed("as-user systemctl --user kill --kill-whom=main -s CONT rex-server")
        wait_for(lambda: RED in pixels(*area()), "the pane as before", 30)

    with subtest("a character of another font stays in its cell"):
        circle = r"clear; printf '[\e[38;2;255;0;0m◌\e[0m]\n[◌]\n'"
        machine.succeed(f"cat > /tmp/circle <<'EOF'\n{circle}\nEOF")
        rex(f"send -b {block} --submit '. /tmp/circle'")
        wait_for(lambda: "[◌]\n[◌]" in shown(), "the circles")
        time.sleep(SLOW)
        machine.screenshot("circle")

        def reddish(x, width):
            """Whether part of the first line has red in it."""
            colors = [bytes.fromhex(color) for color in pixels(x, top, width, 16)]
            return any(red > green + 40 for red, green, _ in colors)

        left, top, width, _ = area()
        cell = width // columns()
        assert reddish(left + cell, cell), "no circle"
        after = left + 2 * cell + 3
        assert not reddish(after, cell), "the circle runs into the bracket"

    with subtest("a paste of several lines waits for Enter"):
        paste = "-M ctrl -M shift -k v -m shift -m ctrl"
        rex(f"send -b {block} --submit 'clear; cat'")
        machine.succeed("as-user sh -c \"printf 'uno\\ndos\\n' | wl-copy\"")
        press(paste)
        machine.screenshot("paste")
        press("-k Escape")
        assert "uno" not in shown(), shown()
        press(paste)
        press("-k Return")
        wait_for(lambda: "dos" in shown(), "the paste")
        rex(f"send -b {block} $'\\003'")

    with subtest("a selection is pasted wherever the pointer is"):
        # Hyprland offers a selection to the app under the pointer: here, none.
        hyprctl("eval 'hl.config({ general = { gaps_out = 40 } })'")
        move(10, 10)
        rex(f"send -b {block} --submit clear")
        machine.succeed("as-user wl-copy --primary selected-elsewhere")
        press("-M shift -k Insert -m shift")
        wait_for(lambda: "selected-elsewhere" in shown(), "the selection")
        press("-M ctrl -k c -m ctrl")

        # Also one of its own.
        rex(f"send -b {block} --submit 'clear; echo ownword'")
        wait_for(lambda: shown().startswith("ownword"), "the word")
        left, top, *_ = area()
        move(left + 20, top + 10)
        click()
        click()
        move(10, 10)
        press("-M shift -k Insert -m shift")
        wait_for(lambda: shown().count("ownword") == 2, "the word again")
        press("-M ctrl -k c -m ctrl")
        hyprctl("eval 'hl.config({ general = { gaps_out = 0 } })'")

    with subtest("files copied elsewhere are pasted as paths"):
        copied = "file:///etc/os-release"
        machine.succeed(f"as-user sh -c \"echo {copied} | wl-copy --type text/uri-list\"")
        rex(f"send -b {block} --submit clear")
        press(paste)
        wait_for(lambda: "'/etc/os-release'" in shown(), "the path")
        press("-M ctrl -k c -m ctrl")

    with subtest("a search goes to what scrolled away"):
        rex(f"send -b {block} --submit 'clear; echo needle needle; seq 200; echo needle'")
        wait_for(lambda: "200" in shown(), "the numbers")
        def colors():
            return pixels(*area())

        press("-M ctrl -M shift -k f -m shift -m ctrl")
        press("needle")
        wait_for(lambda: CURRENT in colors(), "the newest match")
        assert FOUND not in colors(), "the older ones are out of view"
        press("-k Return")
        wait_for(lambda: {CURRENT, FOUND} <= colors(), "the two older ones")
        machine.screenshot("search")

        press("-k Escape")
        assert not {CURRENT, FOUND} & colors(), "marks stay"
        press("'echo typed-$((40 + 3))' -k Return")
        wait_for(lambda: "typed-43" in shown(), "the typing")

    with subtest("text that scrolled away is copied by keyboard"):
        def clipboard():
            return machine.execute("as-user timeout 5 wl-paste --no-newline")[1]

        def view():
            """What the window shows, its cursor included."""
            left, top, width, height = area()
            return machine.succeed(f"as-user grim -t ppm -g '{left},{top} {width}x{height}' - | md5sum")

        rex(f"send -b {block} --submit 'clear; echo first word; seq 200; ( (sleep 8; seq 300 400) & )'")
        wait_for(lambda: "200" in shown(), "the numbers")
        time.sleep(SLOW)
        assert CURRENT not in colors(), "copy mode is on"
        rextile("copy-mode")
        wait_for(lambda: CURRENT in colors(), "copy mode's cursor")

        press("'?first' -k Return")
        machine.screenshot("copy-mode")
        press("wve")
        before = view()
        # Neither the keys nor what the program writes changes what is shown.
        wait_for(lambda: "400" in shown(), "more output", 30)
        assert view() == before, "the output shows"
        press("y")
        wait_for(lambda: clipboard() == "word", f"the word, not {clipboard()}")
        assert CURRENT not in colors(), "copy mode stays on"
        assert "wve" not in shown(), shown()

    with subtest("copy mode's steps can be asked for"):
        rextile("copy-mode")
        rextile("""copy-mode move '{"to": "history_bottom"}'""")
        rextile("""copy-mode move '{"to": "up", "count": 3}'""")
        rextile("""copy-mode select '{"mode": "line"}'""")
        time.sleep(SLOW)
        rextile("copy-mode yank")
        wait_for(lambda: clipboard() in map(str, range(390, 401)), f"a number, not {clipboard()}")

        rextile("copy-mode")
        wait_for(lambda: CURRENT in colors(), "copy mode's cursor")
        press("-k Escape")
        wait_for(lambda: CURRENT not in colors(), "copy mode to end")
        assert machine.execute("as-user rextile copy-mode move")[0] != 0, "a move to nowhere"

    with subtest("a Rex action copies by copy mode's steps"):
        machine.succeed("cp ${actions} /tmp/rex/init.lua")
        rex("api call server.config_reload '{}'")
        machine.succeed("as-user wl-copy nothing")
        rextile("run copy_line")
        wait_for(lambda: clipboard() in map(str, range(390, 401)), f"a number, not {clipboard()}")
        wait_for(lambda: CURRENT not in colors(), "copy mode to end")

    with subtest("a link opens with Ctrl and a click"):
        LINK = "https://rex.example/docs"
        rex(f"send -b {block} --submit 'clear; echo {LINK}'")
        wait_for(lambda: rex(f"capture -b {block}").startswith(LINK), "the link")
        left, top, _, _ = area()

        move(left + 40, top + 10)
        time.sleep(SLOW)
        click()
        time.sleep(SLOW)
        assert machine.execute("test -e /tmp/opened")[0] != 0, "a click alone opens it"

        ctrl(down=True)
        time.sleep(SLOW)
        machine.screenshot("link")
        click()
        # Another device's: at once, it can overtake the click.
        time.sleep(SLOW)
        ctrl(down=False)
        machine.wait_until_succeeds(f"grep -qx {LINK} /tmp/opened", timeout=10 * PATIENCE)

    with subtest("the panes outlive the process, and open again in another"):
        machine.succeed(f"kill -9 {first}")
        killed = int(first)
        expect([work, play])
        assert LINK in rex(f"capture -b {block}")
        assert process() != first

    with subtest("an updated rextile-term takes over the open panes"):
        old = process()
        machine.succeed("as-user systemctl --user restart rextile")
        wait_for(lambda: listed("work"), "the daemon")
        time.sleep(SLOW)
        assert process() == old, "a restart alone replaces it"

        unit = machine.succeed("as-user systemctl --user cat rextile")
        config = next(word for word in unit.split() if word.endswith(".toml"))
        machine.succeed(
            "mkdir /tmp/updated",
            "cp $(readlink -f /proc/$(pgrep -x rextile-term)/exe) /tmp/updated/rextile-term",
            f"sed 's|/nix/store/[^ ]*/bin/rextile-term|/tmp/updated/rextile-term|' {config} > /tmp/updated.toml",
            "grep -q /tmp/updated/rextile-term /tmp/updated.toml",
            "chmod -R a+rX /tmp/updated /tmp/updated.toml",
            "as-user systemctl --user stop rextile",
            "as-user systemd-run --user --unit=updated rextile daemon --config /tmp/updated.toml",
        )
        killed = int(old)
        wait_for(lambda: machine.execute(f"test -e /proc/{old}")[0] != 0, "the old one to end")
        expect([work, play])
        exe = machine.succeed(f"readlink /proc/{process()}/exe").strip()
        assert exe == "/tmp/updated/rextile-term", exe
        assert LINK in rex(f"capture -b {block}")
  '';
}
