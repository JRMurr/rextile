# NixOS VM test: what the daemon does on sway alone, beyond common.nix. Run with
# `nix build .#checks.x86_64-linux.vm-sway -L`.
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
    compositor = "sway";
  };

  # A session with one pane on the left, at 30%, and two stacked on the right.
  shellBlock.block.flavor = "com.superlogical.terminal.shell";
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

  # An action that asks, and fails unless a pane is focused and the answer is the test's.
  asks = pkgs.writeText "init.lua" ''
    rex.action {
      name = "branch", title = "New branch",
      run = function(ctx)
        local name = rex.ui.input { title = "Branch name", value = "fix/" }
        if name ~= "fix/login" then error("got " .. tostring(name)) end
        if not ctx.block_id then error("no focused pane") end
      end,
    }
  '';
in
pkgs.testers.runNixOSTest {
  name = "rextile-vm-sway-${terminal}";

  nodes.machine = {
    imports = [ base.machine ];
    services.rextile = {
      enable = true;
      settings = {
        server = base.rexSocket;
        menu = "${base.stubPicker}";
        # Room for Ghostty under QEMU without KVM; see SLOW.
        spawn_timeout_secs = 300;
      };
    };
    environment.systemPackages = [
      pkgs.foot
      (pkgs.python3.withPackages (ps: [ ps.websockets ]))
    ];
  };

  testScript = ''
    ${base.prelude}
    MAIN = "main"

    def sway(command):
        machine.succeed(f"as-user swaymsg '{command}'")

    def asked(what):
        return json.loads(machine.succeed(f"as-user swaymsg -r -t {what}"))

    def windows():
        """Every window's app ID, with its workspace and whether it has the focus."""
        found = {}

        def walk(node, workspace):
            if node["type"] == "workspace":
                workspace = node["name"]
            if node.get("pid") and node["type"] != "root":
                found[node.get("app_id")] = (workspace, node["focused"])
            for child in node["nodes"] + node["floating_nodes"]:
                walk(child, workspace)

        walk(asked("get_tree"), None)
        return found

    def panes():
        return {w: at for w, at in windows().items() if w and w.startswith("dev.rextile.b")}

    def wait_panes(count):
        wait_for(lambda: len(panes()) == count, f"{count} panes", 30)

    def visible():
        """The workspace each output shows, and whether it has the focus."""
        return {w["output"]: (w["name"], w["focused"]) for w in asked("get_workspaces") if w["visible"]}

    def on_screen():
        [(name, _)] = visible().values()
        return name

    def tab(label):
        return listed(label)["windows"][0]

    def blocks(label):
        return [b["block_id"] for b in tab(label)["blocks"]]

    def new(label):
        rex(f"new {label}")
        machine.wait_until_succeeds(f"as-user rextile ls | grep -q {label}", timeout=10 * PATIENCE)

    start_session()

    with subtest("the daemon finds sway without its environment"):
        machine.succeed("as-user systemctl --user unset-environment SWAYSOCK")
        machine.succeed("as-user systemctl --user start rextile")
        wait_for_daemon()

    new("work")
    work = tab("work")["workspace"]
    [first] = blocks("work")
    rextile("show work")
    wait_panes(1)
    rex(f"split -b {first}")
    wait_panes(2)

    with subtest("a tab switched to by hand is the last one shown, with its windows"):
        new("byhand")
        byhand = tab("byhand")["workspace"]
        sway(f"workspace {byhand}")
        wait_panes(3)
        assert [w for w, _ in panes().values()].count(byhand) == 1, panes()
        assert tab("byhand")["shown"] and not tab("work")["shown"], rextile("ls --json")
        rextile("toggle")
        assert on_screen() == MAIN, visible()
        rextile("kill byhand")
        wait_panes(2)

    def rex_tree(label):
        """The tab's splits as Rex has them: a block, or (direction, ratio, before, after)."""
        def read(node):
            if "block_id" in node:
                return block_class(node["block_id"])
            split = node["split"]
            return (split["direction"], split["ratio"], read(split["before"]), read(split["after"]))

        view = rex_call("session.view", {"session_id": session_id(label)})
        return read(next(l for l in view["windows"][0]["layers"] if l["kind"] == "tiled")["layout"])

    def sway_tree(label):
        """The same, as sway has them."""
        def read(node):
            if node.get("pid"):
                return node["app_id"]
            if len(node["nodes"]) == 1:
                return read(node["nodes"][0])
            before, after = node["nodes"]
            direction, size = {"splith": ("horizontal", "width"), "splitv": ("vertical", "height")}[node["layout"]]
            total = before["rect"][size] + after["rect"][size]
            return (direction, before["rect"][size] / total, read(before), read(after))

        def find(node):
            if node["type"] == "workspace" and node["name"] == tab(label)["workspace"]:
                return node
            return next((found for child in node["nodes"] if (found := find(child))), None)

        return read(find(asked("get_tree")))

    def alike(a, b):
        if isinstance(a, str) or isinstance(b, str):
            return a == b
        return a[0] == b[0] and abs(a[1] - b[1]) < 0.01 and alike(a[2], b[2]) and alike(a[3], b[3])

    def laid_out(label):
        """Until sway has the tab as Rex does."""
        def same():
            try:
                return alike(rex_tree(label), sway_tree(label))
            except (ValueError, KeyError):
                return False  # Panes are still opening.

        try:
            wait_for(same, f"{label} to be laid out", 20)
        except AssertionError:
            print("Rex:", rex_tree(label), "sway:", asked("get_tree"))
            raise

    with subtest("a block floated in Rex floats where Rex has it, and tiles again"):
        shell = json.loads("""${builtins.toJSON shellBlock}""")

        SHELF = "rex-minimized"

        def node_of(block):
            def find(node):
                if node.get("app_id") == block_class(block):
                    return node
                children = node["nodes"] + node["floating_nodes"]
                return next((found for child in children if (found := find(child))), None)

            return find(asked("get_tree"))

        def floats_at(block, area):
            node = node_of(block)
            if node is None or node["type"] != "floating_con":
                return False
            title = node["deco_rect"]["height"]
            rect = node["rect"]
            [of] = [w["rect"] for w in asked("get_workspaces") if w["name"] == floats]
            is_ = [
                (rect["x"] - of["x"]) / of["width"], (rect["y"] - title - of["y"]) / of["height"],
                rect["width"] / of["width"], (rect["height"] + title) / of["height"],
            ]
            return all(abs(a - b) < 0.02 for a, b in zip(is_, area))

        halves = {"split": {"direction": "horizontal", "before": shell, "after": shell}}
        rex_call("session.create", {"label": "floats", "initial_windows": [{"layout": halves}]})
        machine.wait_until_succeeds("as-user rextile ls | grep -q floats", timeout=10 * PATIENCE)
        before = len(panes())
        rextile("show floats")
        wait_panes(before + 2)
        laid_out("floats")
        ids = {"session_id": session_id("floats")}
        floats = tab("floats")["workspace"]
        [stays, floated] = blocks("floats")
        rex_call("session.float_block", ids | {"block_id": floated, "bounds": [0.2, 0.2, 0.5, 0.5]})
        wait_for(lambda: floats_at(floated, [0.2, 0.2, 0.5, 0.5]), "the block to float")
        layer = rex_call("session.new_layer", ids | {"bounds": [0.4, 0.4, 0.5, 0.4], "layout": shell})
        [front] = layer["block_ids"]
        wait_for(lambda: floats_at(front, [0.4, 0.4, 0.5, 0.4]), "the new layer", 60)
        wait_for(lambda: node_of(stays)["rect"]["width"] > 1200, "the tiled pane to fill the tab")
        time.sleep(1 * SLOW)  # For Ghostty to draw.
        machine.screenshot("floats")

        # A hidden tab follows too, and stays hidden.
        rextile("hide floats")
        screen = visible()
        rex_call("session.resize_layer", ids | {"layer_id": layer["layer_id"], "bounds": [0.0, 0.5, 0.5, 0.4]})
        wait_for(lambda: floats_at(front, [0.0, 0.5, 0.5, 0.4]), "the layer to move, hidden")
        assert panes()[block_class(front)][0] == floats, panes()
        assert visible() == screen, visible()
        rextile("show floats")
        rex_call("session.set_layer_state", ids | {"layer_id": layer["layer_id"], "state": "minimized"})
        wait_for(lambda: panes()[block_class(front)][0] == SHELF, "the layer to minimize")
        rex_call("session.close_layer", ids | {"layer_id": layer["layer_id"]})

        rex_call("session.move_block", ids | {
            "block_id": floated, "anchor_block_id": stays, "direction": "vertical", "side": "after",
        })
        wait_for(lambda: node_of(floated)["type"] == "con", "the block to tile")
        laid_out("floats")

        was = rex_tree("floats")
        sway(f'[app_id="{block_class(floated)}"] focus')
        machine.send_key("f7")
        wait_for(lambda: floats_at(floated, [0.2, 0.2, 0.6, 0.6]), "the key to float it")
        window = node_of(floated)["id"]
        rextile("minimize")
        wait_for(lambda: panes()[block_class(floated)] == (SHELF, False), "it to minimize")
        assert on_screen() == floats, visible()
        [hidden] = tab("floats")["minimized"]
        for bring_back in ["restore", f"show {hidden['layer_id']}"]:
            rextile(bring_back)
            wait_for(lambda: panes()[block_class(floated)] == (floats, True), "it to be back, focused")
            wait_for(lambda: floats_at(floated, [0.2, 0.2, 0.6, 0.6]), "it to be where it was")
            assert node_of(floated)["id"] == window, "a new window"
            if bring_back == "restore":
                rextile("minimize")
                rextile("show work")
        machine.send_key("f7")
        wait_for(lambda: node_of(floated)["type"] == "con", "the key to tile it")
        assert rex_tree("floats") == was, rex_tree("floats")
        laid_out("floats")

        # The tab is kept when all of it floats.
        for block in (stays, floated):
            rex_call("session.float_block", ids | {"block_id": block, "bounds": [0.0, 0.0, 0.5, 0.5]})
            wait_for(lambda: floats_at(block, [0.0, 0.0, 0.5, 0.5]), "a last block to float")
        assert on_screen() == floats, visible()
        rextile("kill floats")
        wait_panes(before)
        rextile("show work")

    with subtest("a question stays in front of the floating panes"):
        PROMPT = "dev.rextile.prompt"
        machine.succeed("cp ${asks} /tmp/rex/init.lua")
        rex("api call server.config_reload '{}'")
        new("quiz")
        before = len(panes())
        rextile("show quiz")
        wait_panes(before + 1)
        ids = {"session_id": session_id("quiz")}

        def order():
            """The floating windows' app IDs in the tab, from back to front."""
            home = tab("quiz")["workspace"]

            def find(node):
                if node["type"] == "workspace" and node["name"] == home:
                    return node
                return next((found for child in node["nodes"] if (found := find(child))), None)

            return [node["app_id"] for node in find(asked("get_tree"))["floating_nodes"]]

        def floating(bounds):
            layer = rex_call("session.new_layer", ids | {"bounds": bounds, "layout": shell})
            app = block_class(layer["block_ids"][0])
            wait_for(lambda: app in order(), "the floating pane", 60)
            return layer["layer_id"], app

        low_layer, low = floating([0.1, 0.1, 0.8, 0.8])
        _, high = floating([0.2, 0.2, 0.6, 0.6])
        sway(f'[app_id="{high}"] focus')
        machine.succeed("as-user sh -c '(rextile run branch > /tmp/asked.out 2>&1; echo $? > /tmp/asked.code) > /dev/null 2>&1 &'")
        wait_for(lambda: windows().get(PROMPT, (None, False))[1], "the question, focused", 30)
        assert order() == [low, high, PROMPT], order()

        rex_call("session.raise_layer", ids | {"layer_id": low_layer})
        wait_for(lambda: order() == [high, low, PROMPT], "the question to stay in front")
        assert windows()[PROMPT][1], windows()
        machine.fail("as-user rextile float")

        time.sleep(2 * SLOW)  # Ghostty takes keys once it has drawn.
        machine.screenshot("prompt-over-floats")
        machine.send_chars("login\n")
        machine.wait_until_succeeds("test -s /tmp/asked.code", timeout=30 * PATIENCE)
        assert machine.succeed("cat /tmp/asked.code").strip() == "0", machine.succeed("cat /tmp/asked.out")
        wait_for(lambda: PROMPT not in windows(), "the question to close")
        rextile("kill quiz")
        wait_panes(before)
        rextile("show work")

    with subtest("a session opens in Rex's arrangement, and follows it"):
        laid_out("work")
        rex_call("session.create", json.loads(machine.succeed("cat ${mirroredSession}")))
        machine.wait_until_succeeds("as-user rextile ls | grep -q mirrored", timeout=10 * PATIENCE)
        before = len(panes())
        rextile("show mirrored")
        wait_panes(before + 3)
        laid_out("mirrored")
        assert rex_tree("mirrored")[1] == 0.3, rex_tree("mirrored")
        machine.screenshot("mirrored")

        left, top, bottom = blocks("mirrored")
        ids = {"session_id": session_id("mirrored")}
        sway(f'[app_id="{block_class(top)}"] focus')
        rex_call("session.resize_pane", ids | {
            "direction": "horizontal", "before_block_id": left, "after_block_id": top, "ratio": 0.6125,
        })
        laid_out("mirrored")
        rex_call("session.swap_blocks", ids | {"block_id": left, "other_block_id": bottom})
        laid_out("mirrored")
        assert panes()[block_class(top)][1], panes()

    with subtest("a split below a block opens below its window"):
        rextile("split down")
        wait_panes(before + 4)
        laid_out("mirrored")

    def ratio(label):
        return rex_tree(label)[1]

    def revision():
        return rex_call("session.view", ids)["revision"]

    def quiet(what):
        """Nothing goes back and forth once a change has settled."""
        time.sleep(1 * SLOW)
        settled = revision()
        time.sleep(1 * SLOW)
        assert revision() == settled, f"{what}: {settled} became {revision()}"

    with subtest("what the user's keys do to the windows reaches Rex"):
        quiet("a change made in Rex")

        sway(f'[app_id="{block_class(left)}"] focus')
        was = ratio("mirrored")
        machine.send_key("f1")
        wait_for(lambda: abs(ratio("mirrored") - was) > 0.05, "the resize in Rex")
        laid_out("mirrored")
        quiet("a resize")

        for key in ["f3", "f2", "f4"]:
            was = rex_tree("mirrored")
            machine.send_key(key)
            wait_for(lambda: not alike(rex_tree("mirrored"), was), f"{key} in Rex")
            quiet(key)

    with subtest("rex-or acts on Rex in a pane, and on sway elsewhere"):
        def others():
            return [w for w in windows() if w == "plain"]

        def press(key, check, what):
            machine.send_key(key)
            wait_for(check, what)

        rextile("show mirrored")
        held = len(panes())
        press("f5", lambda: len(panes()) == held + 1, "a split in Rex")
        assert others() == [], windows()
        wait_for(lambda: any(focused for _, focused in panes().values()), "the new pane's focus")
        press("f6", lambda: len(panes()) == held, "the pane to close")

        # On an empty workspace, and then in a window of the user's own.
        sway("workspace spare")
        press("f5", lambda: windows().get("plain") == ("spare", True), "a window of the user's own")
        assert len(panes()) == held, panes()
        press("f6", lambda: others() == [], "that window to close")
        assert len(panes()) == held, panes()
        sway(f"workspace {MAIN}")
        rextile("show mirrored")

    # QEMU's pointer is a tablet, which has positions only, each from 0 to this.
    TABLET_MAX = 0x7FFF

    def pointer(*events):
        assert machine.qmp_client
        # The driver's types know only text arguments; what JSON gives fits any.
        args = json.loads(json.dumps({"events": events}))
        machine.qmp_client.send("input-send-event", args)

    def pointer_to(x, y):
        pointer(*(
            {"type": "abs", "data": {"axis": axis, "value": at * TABLET_MAX // size}}
            for axis, at, size in [("x", x, 1280), ("y", y, 800)]
        ))

    def button(down):
        pointer({"type": "btn", "data": {"button": "left", "down": down}})

    with subtest("a border dragged with the mouse reaches Rex"):
        shell = json.loads("""${builtins.toJSON shellBlock}""")
        halves = {"split": {"direction": "horizontal", "before": shell, "after": shell}}
        rex_call("session.create", {"label": "dragged", "initial_windows": [{"layout": halves}]})
        machine.wait_until_succeeds("as-user rextile ls | grep -q dragged", timeout=10 * PATIENCE)
        rextile("show dragged")
        wait_panes(before + 6)
        laid_out("dragged")
        for block in blocks("dragged"):
            sway(f'[app_id="{block_class(block)}"] border pixel 10')
        pointer_to(637, 400)
        button(True)
        for x in range(640, 860, 20):
            pointer_to(x, 400)
            time.sleep(0.05)
        button(False)
        wait_for(lambda: ratio("dragged") > 0.55, "the drag in Rex")
        laid_out("dragged")
        rextile("kill dragged")
        wait_panes(before + 4)
        rextile("show mirrored")

    with subtest("a hidden tab is laid out too"):
        rextile("hide mirrored")
        screen = visible()
        rex_call("session.swap_blocks", ids | {"block_id": left, "other_block_id": top})
        laid_out("mirrored")
        rex(f"send -b {bottom} --submit exit")
        wait_panes(before + 3)
        laid_out("mirrored")
        assert visible() == screen, visible()
        rextile("kill mirrored")
        wait_panes(before)
        rextile("show work")

    with subtest("a window of another program goes into a tab and out, and outlives the tab"):
        def native():
            return windows().get("native")

        new("guest")
        guest = tab("guest")["workspace"]
        rextile("show guest")
        wait_panes(before + 1)
        rextile("split down")
        wait_panes(before + 2)
        rextile("hide guest")
        sway("exec foot --app-id native")
        wait_for(lambda: native() == (MAIN, True), "the window", 30)

        menu("guest", command="send")
        assert native() == (guest, True), windows()
        assert on_screen() == guest, visible()
        # The panes keep their split beside it, also as Rex changes it.
        [top, bottom] = blocks("guest")
        rex_call("session.swap_blocks", {"session_id": session_id("guest"), "block_id": top, "other_block_id": bottom})
        time.sleep(2)
        assert blocks("guest") == [bottom, top], blocks("guest")
        assert native()[0] == guest, windows()

        menu("Out of this tab", command="send")
        assert native() == (MAIN, True), windows()
        assert on_screen() == MAIN, visible()

        rextile("send guest")
        assert native() == (guest, True), windows()
        rextile("kill guest")
        wait_panes(before)
        wait_for(lambda: native()[0] == MAIN, "it to come back")
        wait_for(lambda: on_screen() == MAIN, "the user's workspace")
        sway("[app_id=native] kill")
        wait_for(lambda: native() is None, "it to close")
        rextile("show work")

    with subtest("the daemon ends with sway"):
        machine.execute("as-user swaymsg exit")
        machine.wait_until_succeeds("as-user journalctl --user -u rextile | grep -q 'lost the window manager'", timeout=30 * PATIENCE)
  '';
}
