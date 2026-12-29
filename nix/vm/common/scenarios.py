# What the daemon does alike on every window manager. A file beside this one gives, for each:
#   windows()             each open window, a Window, by its class or app ID
#   outputs()             each output's tab on screen, or None, and whether it has the focus
#   focus(window)         as its user does
#   take_out(window)      to a workspace that is no tab, focused there
#   launch(command)       a program of the user's own
#   binds_are_on()        whether the user's binds are
#   reload()              the window manager's config
#   add_output(), remove_output(name), focus_output(name)
SHELF = "rex-minimized"
SHELL = {"block": {"flavor": "com.superlogical.terminal.shell"}}
NEAR = 0.03


def split(direction, before, after, ratio=0.5):
    return {"split": {"direction": direction, "ratio": ratio, "before": before, "after": after}}


def panes():
    return {w: at for w, at in windows().items() if w and w.startswith("dev.rextile.b")}


def pane(block):
    return panes().get(block_class(block))


def wait_panes(count):
    wait_for(lambda: len(panes()) == count, f"{count} panes", 60)


def on_screen():
    """The tab on the focused output."""
    return next(tab for tab, focused in outputs().values() if focused)


def tab(label):
    return listed(label)["windows"][0]


def home(label):
    return tab(label)["workspace"]


def blocks(label):
    return [b["block_id"] for b in tab(label)["blocks"]]


def new(label, layout=SHELL):
    """A session with one tab; its ID, as Rex takes it."""
    rex_call("session.create", {"label": label, "initial_windows": [{"layout": layout}]})
    wait_for(lambda: listed(label), f"the session {label}")
    return {"session_id": session_id(label)}


def near(a, b):
    return all(abs(x - y) < NEAR for x, y in zip(a, b))


def apart(a, b):
    """Whether two areas share no more than a border."""
    overlap = [min(a[i] + a[i + 2], b[i] + b[i + 2]) - max(a[i], b[i]) for i in (0, 1)]
    return min(overlap) < NEAR


def wait_focus(block, why):
    wait_for(lambda: (at := pane(block)) and at.focused, f"{why} to take the focus", 30)


def wait_float(block, area, why):
    wait_for(lambda: (at := pane(block)) and at.floats and near(at.area, area), why, 60)


def tiled_layout(label):
    view = rex_call("session.view", {"session_id": session_id(label)})
    return next(l for l in view["windows"][0]["layers"] if l["kind"] == "tiled")["layout"]


def areas(node, x=0.0, y=0.0, width=1.0, height=1.0):
    """Where Rex's tree puts each block, as shares of the tab."""
    if "block_id" in node:
        return {node["block_id"]: (x, y, width, height)}
    split, ratio = node["split"], node["split"]["ratio"]
    if split["direction"] == "horizontal":
        cut = width * ratio
        return areas(split["before"], x, y, cut, height) | areas(split["after"], x + cut, y, width - cut, height)
    cut = height * ratio
    return areas(split["before"], x, y, width, cut) | areas(split["after"], x, y + cut, width, height - cut)


def wait_laid_out(label):
    """Until each window is where Rex has its block."""

    def same():
        open_ = panes()
        wanted = areas(tiled_layout(label)).items()
        return all((at := open_.get(block_class(b))) and not at.floats and near(at.area, area) for b, area in wanted)

    try:
        wait_for(same, f"{label} to be laid out", 30)
    except AssertionError:
        print("Rex:", areas(tiled_layout(label)), "windows:", panes())
        raise


start_session()
machine.succeed("as-user systemctl --user start rextile")
wait_for_daemon()

work = new("work")
[first] = blocks("work")

with subtest("a session's panes open only once it is shown, focused"):
    assert panes() == {}, panes()
    rextile("toggle work")
    wait_panes(1)
    wait_focus(first, "the pane")
    assert pane(first).tab == on_screen() == home("work"), (panes(), outputs())

with subtest("toggle hides a tab and keeps its windows, and brings back the last one"):
    rextile("toggle work")
    assert on_screen() is None, outputs()
    assert len(panes()) == 1, panes()
    rextile("toggle")
    assert on_screen() == home("work"), outputs()

with subtest("a split in a hidden tab opens there, leaving the screen be"):
    rextile("hide work")
    launch("foot --app-id notes")
    wait_for(lambda: (notes := windows().get("notes")) and notes.focused, "a window of the user's own", 30)
    rex(f"split -b {first}")
    wait_panes(2)
    assert all(at.tab == home("work") for at in panes().values()), panes()
    assert windows()["notes"].focused and on_screen() is None, (windows(), outputs())

with subtest("a restarted daemon adopts windows instead of spawning more"):
    opened = {at.id for at in panes().values()}
    machine.succeed("as-user systemctl --user restart rextile")
    wait_for(lambda: listed("work"), "the daemon to be back", 30)
    time.sleep(3 * SLOW)
    assert {at.id for at in panes().values()} == opened, panes()

with subtest("a pane takes its block back when it gains focus"):

    def owner(block):
        return rex_call("com.superlogical.terminal.size", work | {"block_id": block, "args": {}})["owner"]

    rextile("show work")
    second = next(b for b in blocks("work") if b != first)
    focus(block_class(second))
    wait_focus(second, "the pane")
    machine.succeed(f"as-user systemd-run --user --unit=holder {HOLD_BLOCKS} {session_id('work')} /tmp/holder-id")
    machine.wait_until_succeeds("test -s /tmp/holder-id", timeout=10 * PATIENCE)
    holder = machine.succeed("cat /tmp/holder-id")
    assert owner(first) == owner(second) == holder, (owner(first), owner(second))
    focus(block_class(first))
    wait_for(lambda: owner(first) != holder, "the focused pane to take its block")
    assert owner(second) == holder, owner(second)
    machine.succeed("as-user systemctl --user stop holder")

with subtest("a program's end closes its window, and split and close act on the focused pane"):
    rex(f"send -b {second} --submit exit")
    wait_panes(1)
    wait_focus(first, "the pane left")
    rextile("split down")
    wait_panes(2)
    third = next(b for b in blocks("work") if b != first)
    wait_focus(third, "the new pane")
    wait_laid_out("work")
    rextile("close")
    wait_panes(1)
    assert blocks("work") == [first], blocks("work")
    rextile("undo-close")
    wait_panes(2)
    assert blocks("work") == [first, third], blocks("work")

with subtest("a session opens in Rex's arrangement, and follows it, hidden too"):
    mirrored = new("mirrored", split("horizontal", SHELL, split("vertical", SHELL, SHELL), 0.3))
    left, top, bottom = blocks("mirrored")
    rextile("show mirrored")
    wait_panes(5)
    wait_laid_out("mirrored")
    machine.screenshot("mirrored")

    rex_call("session.resize_pane", mirrored | {
        "direction": "horizontal", "before_block_id": left, "after_block_id": top, "ratio": 0.6125,
    })
    wait_laid_out("mirrored")
    rextile("hide mirrored")
    rex_call("session.swap_blocks", mirrored | {"block_id": left, "other_block_id": bottom})
    time.sleep(1 * SLOW)
    assert on_screen() is None, outputs()
    # Hyprland arranges no hidden tab.
    rextile("show mirrored")
    wait_laid_out("mirrored")

with subtest("back returns a pane moved to another workspace to its tab, shown"):
    rextile("show mirrored")
    wait_for(lambda: pane(left).tab == home("mirrored"), "the pane at home")
    take_out(block_class(left))
    wait_for(lambda: pane(left).tab is None and pane(left).focused, "the pane to stray")
    rextile("back")
    wait_for(lambda: pane(left).tab == home("mirrored") and pane(left).focused, "the pane to be back")
    assert on_screen() == home("mirrored"), outputs()
    wait_laid_out("mirrored")
    rextile("kill mirrored")
    wait_panes(2)


def agree(session, block, what):
    """Until the block has the focus here and in Rex, for good."""

    def same():
        in_rex = rex_call("session.view", session)["windows"][0].get("focused_block_id")
        return (at := pane(block)) and at.focused and in_rex == block

    wait_for(same, what, 30)
    # What follows changes nothing.
    time.sleep(1 * SLOW)
    assert same(), (what, panes())


with subtest("a tab opens, and comes back, on the pane Rex has focused"):
    lands = new("lands", split("horizontal", SHELL, split("vertical", SHELL, SHELL)))
    side, middle, last = blocks("lands")
    rex_call("session.focus_block", lands | {"block_id": middle})
    rextile("show lands")
    wait_panes(5)
    agree(lands, middle, "the tab to open on Rex's pane")

    rextile("hide lands")
    rex_call("session.focus_block", lands | {"block_id": side})
    rextile("toggle lands")
    agree(lands, side, "the tab to come back on Rex's pane")

    split_last = lands | {"anchor_id": last, "direction": "horizontal", "side": "after", "layout": SHELL}
    rex_call("session.new_split", split_last)
    wait_panes(6)
    agree(lands, side, "a split without the focus to leave it")
    [made] = rex_call("session.new_split", split_last | {"focus": True})["block_ids"]
    wait_panes(7)
    agree(lands, made, "a split with the focus to take it")
    rextile("kill lands")
    wait_panes(2)

with subtest("the focused window and Rex's focused block follow each other"):
    aims = new("aims", split("horizontal", SHELL, SHELL))
    left, right = blocks("aims")
    rextile("show aims")
    wait_panes(4)

    for block in (left, right, left):
        focus(block_class(block))
        agree(aims, block, "Rex to follow the window")
    rex_call("session.focus_direction", aims | {"direction": "right"})
    agree(aims, right, "the window to follow Rex")
    for block in [left, right] * 5 + [left]:
        focus(block_class(block))
    agree(aims, left, "quick changes to settle")

    rex_call("session.float_block", aims | {"block_id": right, "bounds": [0.5, 0.2, 0.4, 0.4]})
    wait_float(right, [0.5, 0.2, 0.4, 0.4], "the block to float")
    # In front of the other, it is on no side of it.
    rex_call("session.focus_next_pane", aims)
    agree(aims, right, "a floating window to follow Rex")
    focus(block_class(left))
    agree(aims, left, "Rex to leave a floating pane")

    # Another client's doing, maybe.
    rextile("show work")
    wait_for(lambda: any(pane(b).focused for b in blocks("work")), "the other tab's focus")
    [looked_at] = [b for b in blocks("work") if pane(b).focused]
    rex_call("session.focus_block", aims | {"block_id": right})
    time.sleep(1 * SLOW)
    assert pane(looked_at).focused and on_screen() == home("work"), (panes(), outputs())
    rextile("kill aims")
    wait_panes(2)

with subtest("a block floated in Rex floats where Rex has it, minimizes, and tiles again"):
    floats = new("floats", split("horizontal", SHELL, SHELL))
    stays, floated = blocks("floats")
    rextile("show floats")
    wait_panes(4)
    wait_laid_out("floats")
    window = pane(floated).id
    rex_call("session.float_block", floats | {"block_id": floated, "bounds": [0.2, 0.2, 0.5, 0.5]})
    wait_float(floated, [0.2, 0.2, 0.5, 0.5], "the block to float")
    wait_laid_out("floats")

    layer = rex_call("session.new_layer", floats | {"bounds": [0.4, 0.4, 0.5, 0.4], "layout": SHELL})
    [front] = layer["block_ids"]
    wait_float(front, [0.4, 0.4, 0.5, 0.4], "the new layer")
    rextile("hide floats")
    rex_call("session.resize_layer", floats | {"layer_id": layer["layer_id"], "bounds": [0.0, 0.5, 0.5, 0.4]})
    wait_float(front, [0.0, 0.5, 0.5, 0.4], "the layer to move, hidden")
    assert pane(front).tab == home("floats") and on_screen() is None, (panes(), outputs())
    rextile("show floats")
    rex_call("session.close_layer", floats | {"layer_id": layer["layer_id"]})
    wait_for(lambda: pane(front) is None, "the layer to close")

    focus(block_class(floated))
    wait_focus(floated, "the floating pane")
    rextile("minimize")
    wait_for(lambda: pane(floated).tab == SHELF and not pane(floated).focused, "it to minimize")
    assert on_screen() == home("floats"), outputs()
    rextile("restore")
    wait_float(floated, [0.2, 0.2, 0.5, 0.5], "it to be where it was")
    wait_focus(floated, "it")
    assert pane(floated).id == window, "a new window"

    rex_call("session.move_block", floats | {
        "block_id": floated, "anchor_block_id": stays, "direction": "vertical", "side": "after",
    })
    wait_laid_out("floats")
    rextile("kill floats")
    wait_panes(2)

with subtest("a pane swapped into the tab on screen gets the focus"):
    rex_call("session.create", {"label": "pair", "initial_windows": [{"layout": SHELL}, {"layout": SHELL}]})
    wait_for(lambda: listed("pair"), "the session pair")
    here, there = [w["blocks"][0]["block_id"] for w in listed("pair")["windows"]]
    for w in reversed(listed("pair")["windows"]):
        rextile(f"show {w['window_id']}")
    wait_panes(4)
    wait_focus(here, "the pane")
    for comes, goes in [(there, here), (here, there)]:
        rex_call("session.swap_blocks", {
            "session_id": session_id("pair"), "block_id": here, "other_block_id": there,
        })
        wait_for(lambda: pane(comes).tab == home("pair"), "the pane to come")
        assert on_screen() == home("pair"), outputs()
        wait_focus(comes, "the pane that came")
    rextile("kill pair")
    wait_panes(2)

with subtest("a window of another program goes into a tab and out, and outlives the tab"):
    new("guest")
    rextile("show guest")
    wait_panes(3)
    wait_focus(blocks("guest")[0], "its pane")
    rextile("hide guest")
    launch("foot --app-id native")
    wait_for(lambda: (native := windows().get("native")) and native.focused, "the window", 30)

    menu("guest", command="send")
    wait_for(lambda: windows()["native"].tab == home("guest") and windows()["native"].focused, "it to go in")
    assert on_screen() == home("guest"), outputs()
    [guest] = blocks("guest")
    wait_for(lambda: apart(windows()["native"].area, pane(guest).area), "it to be beside the pane")
    menu("Out of this tab", command="send")
    wait_for(lambda: windows()["native"].tab is None and windows()["native"].focused, "it to come out")
    assert on_screen() is None, outputs()

    rextile("send guest")
    wait_for(lambda: windows()["native"].tab == home("guest"), "it to go in again")
    rextile("kill guest")
    wait_for(lambda: windows()["native"].tab is None, "it to come back")
    wait_panes(2)

with subtest("a tab on another output is focused, hidden and shown there"):
    rextile("hide work")
    [here] = outputs()
    add_output()
    wait_for(lambda: len(outputs()) == 2, "the second output")
    [side] = [o for o in outputs() if o != here]

    focus_output(side)
    rextile("show work")
    assert outputs() == {here: (None, False), side: (home("work"), True)}, outputs()
    focus_output(here)
    rextile("show work")
    assert outputs() == {here: (None, False), side: (home("work"), True)}, outputs()
    focus_output(here)
    rextile("hide work")
    assert outputs() == {here: (None, True), side: (None, False)}, outputs()

    focus_output(side)
    rextile("show work")
    focus_output(here)
    rextile("toggle work")
    assert outputs() == {here: (None, True), side: (None, False)}, outputs()
    rextile("toggle work")
    assert outputs() == {here: (home("work"), True), side: (None, False)}, outputs()
    remove_output(side)
    wait_for(lambda: len(outputs()) == 1, "the second output to go")

if TERMINAL == "rextile-term":
    LEADER, BOUND_TWICE, CANCEL = "meta_l-spc", "meta_l-t", "esc"
    REX_BINDS = """
        local function put(ctx, text)
          rex.block(ctx.block_id):input { parts = { { text = text } } }
        end
        rex.action { name = "note", title = "Note", run = function(ctx) put(ctx, "note ") end }
        rex.bind("super+t", "note")
        rex.bind("ctrl+b>u", "note")
        rex.bind("ctrl+k", function(ctx) put(ctx, "function ") return true end)
        rex.bind("ctrl+j", "client.mode.enter", { mode = "resize" })
    """

    def set_binds():
        machine.succeed(f"cat > /tmp/rex/init.lua <<'EOF'\n{REX_BINDS}\nEOF")
        rex_call("server.config_reload", {})

    def lead():
        machine.send_key(LEADER)
        wait_for(lambda: not binds_are_on(), "the binds to be off")

    def by_wm():
        """How often the window manager's own bind ran."""
        return machine.execute("cat /tmp/wm-key")[1].count("x")

    def typed(block):
        """What the pane's cat was given, without the prompt before it."""
        return rex(f"capture -b {block}").split("cat -v", 1)[-1].strip()

    keyed = new("keyed", split("horizontal", SHELL, SHELL))
    left, right = blocks("keyed")
    set_binds()
    rextile("show keyed")
    wait_panes(4)
    focus(block_class(left))
    wait_focus(left, "the pane")
    rex(f"send -b {left} --submit 'stty raw -echo; cat -v'")
    wait_for(lambda: "cat -v" in rex(f"capture -b {left}"), "cat")

    with subtest("Rex's keys work after the leader, once"):
        machine.send_key(BOUND_TWICE)
        wait_for(lambda: by_wm() == 1, "the window manager's bind")

        lead()
        machine.send_key(BOUND_TWICE)
        wait_for(lambda: typed(left) == "note", "Rex's action")
        wait_for(binds_are_on, "the binds")
        assert by_wm() == 1

        machine.send_key(BOUND_TWICE)
        wait_for(lambda: by_wm() == 2, "the window manager's bind again")

        lead()
        machine.send_key("ctrl-b")
        time.sleep(1 * SLOW)
        assert not binds_are_on(), "a sequence goes on"
        machine.send_key("u")
        wait_for(lambda: typed(left) == "note note", "Rex's action by a sequence")
        lead()
        machine.send_key("ctrl-k")
        wait_for(lambda: typed(left) == "note note function", "Rex's function")
        wait_for(binds_are_on, "the binds")

    with subtest("a key cancels the leader, and goes nowhere"):
        # One bound to nothing, and one to what rextile lacks.
        for key in [CANCEL, "x", "ctrl-j"]:
            lead()
            machine.send_key(key)
            wait_for(binds_are_on, f"the binds after {key}")
        machine.send_key("y")
        wait_for(lambda: typed(left) == "note note function y", "the key after")

    with subtest("the window manager's binds come back whatever happens"):
        lead()
        focus(block_class(right))
        wait_for(binds_are_on, "the binds, with the focus elsewhere")

        lead()
        launch("foot --app-id intruder")
        wait_for(lambda: "intruder" in windows(), "a window that opens", 30)
        wait_for(binds_are_on, "the binds, behind a new window")
        machine.succeed("pkill foot")
        wait_for(lambda: "intruder" not in windows(), "it to go")
        focus(block_class(right))

        lead()
        reload()
        machine.send_key(CANCEL)
        wait_for(binds_are_on, "the binds after a reload")
        wait_for_daemon()

        lead()
        rex_call("block.close", keyed | {"block_id": right})
        wait_for(binds_are_on, "the binds, with the pane gone")
        focus(block_class(left))

        lead()
        machine.succeed("pkill -9 -x rextile-term")
        wait_for(binds_are_on, "the binds, with the terminal gone")
        rextile("show keyed")
        wait_for(lambda: pane(left), "the pane again", 60)
        focus(block_class(left))
        machine.wait_until_succeeds("as-user rextile rex-key", timeout=30 * PATIENCE)
        wait_for(lambda: not binds_are_on(), "the new window to lead")

        machine.succeed("as-user systemctl --user kill -s KILL rextile")
        wait_for(binds_are_on, "the binds, with the daemon gone")
        machine.succeed("as-user systemctl --user restart rextile")
        wait_for_daemon()

        # The daemon and the window at once.
        machine.wait_until_succeeds("as-user rextile rex-key", timeout=30 * PATIENCE)
        wait_for(lambda: not binds_are_on(), "the window to lead")
        machine.succeed("as-user systemctl --user stop rextile; pkill -9 -x rextile-term || true")
        machine.succeed("as-user systemctl --user start rextile")
        wait_for_daemon()
        wait_for(binds_are_on, "the binds, with a new daemon")

    rextile("kill keyed")
    wait_for(lambda: pane(left) is None, "it to close")

# rextile-term holds every pane in one process, which is never killed.
if TERMINAL == "ghostty":
    with subtest("a frozen terminal goes with its session"):
        new("frozen")
        [frozen] = blocks("frozen")
        rextile("show frozen")
        wait_for(lambda: pane(frozen), "the pane to freeze", 60)
        machine.succeed(f"kill -STOP {pane(frozen).pid}")
        rextile("kill frozen")
        wait_for(lambda: pane(frozen) is None, "the frozen window to go", 20)
        machine.succeed("as-user journalctl --user -u rextile | grep -q 'ignored being closed'")

with subtest("killing the shown session leaves no windows, and gives the screen back"):
    rextile("show work")
    rextile("kill work")
    wait_panes(0)
    wait_for(lambda: on_screen() is None, "the user's workspace")
