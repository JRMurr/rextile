# NixOS VM test: panes and borders moved with the mouse in Hyprland, with SUPER held, gaps,
# animations and two monitors. Run with `nix build .#checks.x86_64-linux.vm-mouse -L`.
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
    hyprlandConfig = ./desk.lua;
  };
in
pkgs.testers.runNixOSTest {
  name = "rextile-vm-mouse-${terminal}";

  nodes.machine = {
    imports = [ base.machine ];
    services.rextile = {
      enable = true;
      settings = {
        server = base.rexSocket;
        # Room for the terminal under QEMU without KVM; see SLOW.
        spawn_timeout_secs = 300;
      };
    };
  };

  testScript = ''
    ${base.prelude}

    SHELL = {"block": {"flavor": "com.superlogical.terminal.shell"}}
    LEFT, RIGHT = "left", "right"
    SUPER = "meta_l"

    def beside(before, after, direction="horizontal", ratio=0.5):
        return {"split": {"direction": direction, "ratio": ratio, "before": before, "after": after}}

    def send(kind, **data):
        assert machine.qmp_client
        # The driver's types know only text arguments; what JSON gives fits any.
        event = {"type": kind, "data": data}
        machine.qmp_client.send("input-send-event", json.loads(json.dumps({"events": [event]})))

    def glide(x, y):
        """Like point(), by the mouse itself, which reaches over both monitors."""
        ends = [("x", x / (2 * 1280)), ("y", y / 800)]
        for axis, share in ends:
            send("abs", axis=axis, value=round(share * 0x7FFF))

    def key(name, down):
        send("key", down=down, key={"type": "qcode", "data": name})

    def button(name, down):
        send("btn", down=down, button=name)

    def clients():
        return {c["class"]: c for c in json.loads(machine.succeed("as-user hyprctl clients -j"))}

    def window(block):
        return clients().get(block_class(block))

    def new_session(label, *layouts):
        """A session with a tab of each layout; each tab's blocks."""
        tabs = [{"layout": layout} for layout in layouts]
        made = rex_call("session.create", {"label": label, "initial_windows": tabs})
        wait_for(lambda: listed(label), "the session")
        blocks = [[pane["block_id"] for pane in w["blocks"]] for w in listed(label)["windows"]]
        return made["session_id"], blocks

    def tabs(session):
        """Each tab's tiled layout, without what only Rex needs, and its floating layers."""
        def outline(node):
            if "split" not in node:
                return node["block_id"]
            split = node["split"]
            return (split["direction"], outline(split["before"]), outline(split["after"]))

        view = rex_call("session.view", {"session_id": session})
        layers = [w["layers"] for w in view["windows"]]
        return [outline(tab[0]["layout"]) if tab[0]["layout"] else None for tab in layers]

    def floats(session):
        view = rex_call("session.view", {"session_id": session})
        layers = [layer for w in view["windows"] for layer in w["layers"]]
        return {l["layout"]["block_id"]: l["layout"]["rect"] for l in layers if l["kind"] == "floating"}

    def ratio(session):
        view = rex_call("session.view", {"session_id": session})
        return view["windows"][0]["layers"][0]["layout"]["split"]["ratio"]

    def home(block):
        return window(block)["workspace"]["name"]

    def box(block):
        """Where the window is once it stops moving."""
        before = None
        while before != (now := (*window(block)["at"], *window(block)["size"])):
            before = now
            time.sleep(0.3)
        return now

    def middle(block, across=0.5, down=0.5):
        x, y, width, height = box(block)
        return round(x + width * across), round(y + height * down)

    def floating():
        return {c["class"]: (*c["at"], *c["size"]) for c in clients().values() if c["floating"]}

    def press(at, name):
        """Hold SUPER and the button. Now and then, on a busy machine, Hyprland starts no drag."""
        before = floating()
        over_float = any(x <= at[0] < x + w and y <= at[1] < y + h for x, y, w, h in before.values())
        for _ in range(3):
            key(SUPER, True)
            button(name, True)
            time.sleep(0.3)
            if name != LEFT or over_float or floating().keys() - before.keys():
                return
            print("Hyprland picked nothing up; pressing again")
            button(name, False)
            key(SUPER, False)
            time.sleep(1)
        raise AssertionError("Hyprland picks nothing up")

    def drag(start, end, name=LEFT, first_up=None, held=lambda: None):
        point(*start)
        time.sleep(0.3)
        press(start, name)
        for step in range(1, 7):
            point(*(round(a + (b - a) * step / 6) for a, b in zip(start, end)))
            time.sleep(0.1)
        held()
        if first_up == SUPER:
            key(SUPER, False)
            time.sleep(0.5)
        button(name, False)
        time.sleep(0.2)
        key(SUPER, False)

    def rex_has(session, *layouts):
        wait_for(lambda: tabs(session) == list(layouts), f"{layouts}, not {tabs(session)}")
        # Nor does it change after.
        time.sleep(1)
        assert tabs(session) == list(layouts), tabs(session)

    def show_on(monitor, tab):
        dispatch(f'hl.dsp.focus({{ monitor = "{monitor}" }})')
        rextile("show " + tab)

    MAIN, SIDE = "Virtual-1", "side"

    start_session()
    wait_for_daemon()
    machine.succeed("as-user hyprctl output create headless side")
    session, [[a, b], [c, d]] = new_session("tiles", beside(SHELL, SHELL), beside(SHELL, SHELL, "vertical"))
    first, second = [w["window_id"] for w in listed("tiles")["windows"]]
    show_on(SIDE, second)
    wait_for(lambda: window(c) and window(d), "the panes", 60)
    show_on(MAIN, first)
    wait_for(lambda: window(a) and window(b), "the panes", 60)
    main, side = home(a), home(c)
    start = [("horizontal", a, b), ("vertical", c, d)]

    with subtest("a click moves no pane"):
        drag(middle(a), middle(a))
        rex_has(session, *start)

    with subtest("a pane dropped by another's edge goes there"):
        # Once it is picked up, the other has the whole tab.
        drag(middle(a), (640, 760))
        rex_has(session, ("vertical", b, a), start[1])
        assert box(a)[1] > box(b)[1], (box(a), box(b))

    with subtest("a pane dropped in another's middle swaps with it"):
        drag(middle(a), (640, 400))
        rex_has(session, ("vertical", a, b), start[1])

    with subtest("the other panes leave a gap where a carried one would go"):
        def leaves(*want):
            """b's share of the tab: where it starts and its size."""
            def shares():
                x, y, width, height = box(b)
                return x / 1280, y / 800, width / 1280, height / 800

            def check():
                near = lambda: all(abs(p - q) < 0.03 for p, q in zip(shares(), want))
                wait_for(near, f"b at {want}, not {shares()}")
            return check

        # a is over b.
        drag(middle(a), (1240, 400), held=leaves(0, 0, 0.5, 1))
        rex_has(session, ("horizontal", b, a), start[1])
        drag(middle(a), (640, 40), held=leaves(0, 0.5, 1, 0.5))
        rex_has(session, ("vertical", a, b), start[1])
        # The swap.
        drag(middle(a), (640, 400), held=leaves(0, 0, 1, 0.5))
        rex_has(session, ("vertical", b, a), start[1])
        drag(middle(a), (640, 400), held=leaves(0, 0.5, 1, 0.5))
        rex_has(session, ("vertical", a, b), start[1])

    with subtest("letting go of the modifier first is as good"):
        drag(middle(a), (1240, 400), first_up=SUPER)
        rex_has(session, ("horizontal", b, a), start[1])
        drag(middle(b), (640, 400), first_up=SUPER)
        rex_has(session, *start)

    with subtest("a pane goes where it is dropped, however far behind Hyprland is"):
        def stalled(*steps):
            """Hyprland finds all of these waiting at once."""
            [hyprland] = json.loads(machine.succeed("as-user hyprctl instances -j"))
            machine.succeed(f"kill -STOP {hyprland['pid']}")
            for step in steps:
                step()
                time.sleep(0.05)
            machine.succeed(f"kill -CONT {hyprland['pid']}")
            time.sleep(1)

        def carried(start, end):
            glide(*start)
            time.sleep(0.3)
            at = json.loads(machine.succeed("as-user hyprctl cursorpos -j"))
            assert abs(at["x"] - start[0]) < 3 and abs(at["y"] - start[1]) < 3, (at, start)
            key(SUPER, True)
            time.sleep(0.3)
            return [lambda: button(LEFT, True), lambda: glide(640, 420), lambda: glide(*end)]

        def let_go():
            button(LEFT, False)

        stalled(*carried(middle(a), (1240, 400)))
        let_go()
        key(SUPER, False)
        rex_has(session, ("horizontal", b, a), start[1])
        stalled(*carried(middle(b), (1240, 400)), let_go)
        key(SUPER, False)
        rex_has(session, *start)

    with subtest("a border follows the mouse, gaps and all"):
        x, y, width, _ = box(a)
        drag((x + width, 300), (x + width + 200, 300), RIGHT)
        wait_for(lambda: 0.63 < ratio(session) < 0.68, "the border in Rex")
        assert tabs(session) == start, tabs(session)

    with subtest("a pane dropped on another monitor's tab moves there"):
        def over_side():
            assert home(a) == side, home(a)
            wait_for(lambda: box(c)[2] < width * 0.6, "the gap on the other monitor")

        x, y, width, height = box(c)
        drag(middle(a), (x + width - 20, y + height // 2), held=over_side)
        rex_has(session, b, ("vertical", ("horizontal", c, a), d))
        assert home(a) == side, home(a)
        assert box(a)[0] > box(c)[0], (box(a), box(c))

    with subtest("two panes swap across monitors"):
        drag(middle(d), (640, 400))
        rex_has(session, d, ("vertical", ("horizontal", c, a), b))
        wait_for(lambda: (home(d), home(b)) == (main, side), "the windows")

    with subtest("a tab's last pane takes the tab with it"):
        x, y, width, height = box(b)
        drag(middle(d), (x + width // 2, y + height - 15))
        rex_has(session, ("vertical", ("horizontal", c, a), ("vertical", b, d)))

    with subtest("a pane dropped where no tab is goes back"):
        rextile("hide " + second)
        show_on(MAIN, second)
        placed = box(c)
        drag(middle(c), (1900, 400))
        wait_for(lambda: home(c) == side and box(c) == placed, "the pane to be back")
        rex_has(session, ("vertical", ("horizontal", c, a), ("vertical", b, d)))

    with subtest("a pane dropped on another session's tab goes back"):
        other, [[e]] = new_session("other", SHELL)
        show_on(SIDE, "other")
        wait_for(lambda: window(e), "the pane", 60)
        whole = box(e)

        def no_gap():
            assert box(e) == whole, box(e)

        drag(middle(c), middle(e, 0.1), held=no_gap)
        wait_for(lambda: home(c) == side and box(c) == placed, "the pane to be back")
        rex_has(session, ("vertical", ("horizontal", c, a), ("vertical", b, d)))
        assert tabs(other) == [e], tabs(other)

    with subtest("a float goes to Rex from a scaled monitor, whichever is let go of first"):
        layer = rex_call("session.new_layer", {"session_id": other, "bounds": [0.1, 0.1, 0.5, 0.5], "layout": SHELL})
        [f] = layer["block_ids"]
        wait_for(lambda: window(f), "the float", 60)

        def at(*want):
            is_at = floats(other)[f]
            return all(abs(x - y) < 0.01 for x, y in zip(is_at, want))

        # That monitor is 1280 by 800 too, by its scale.
        drag(middle(f), tuple(p + q for p, q in zip(middle(f), (128, 80))))
        wait_for(lambda: at(0.2, 0.2, 0.5, 0.5), "the move in Rex")
        drag(middle(f), tuple(p + q for p, q in zip(middle(f), (128, 80))), first_up=SUPER)
        wait_for(lambda: at(0.3, 0.3, 0.5, 0.5), "the second move in Rex")
        corner = middle(f, 0.9, 0.9)
        drag(corner, tuple(p + q for p, q in zip(corner, (128, 80))), RIGHT)
        wait_for(lambda: at(0.3, 0.3, 0.6, 0.6), "the size in Rex")

    with subtest("a float dropped on another tab goes back to its place"):
        def over_main():
            assert home(f) == side, home(f)

        placed = box(f)
        drag(middle(f), (400, 400), held=over_main)
        wait_for(lambda: home(f) == home(e) and box(f) == placed, "the float to be back")
        assert at(0.3, 0.3, 0.6, 0.6), floats(other)
  '';
}
