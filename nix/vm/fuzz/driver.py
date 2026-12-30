"""Drives the panes of a running session for `bombadil external`: it does what panes.spec.ts asks
for, and tells what the windows and Rex show after it. Runs as the session's user."""

import glob
import json
import os
import re
import shutil
import signal
import socket
import sys
import threading
import time
from concurrent.futures import ThreadPoolExecutor

import desk
from desk import Refused, log, rex, run, wait

PROTOCOL = 0
# Above the slowest action, which waits for Rex to be back and then for the panes to settle.
STALL_MS = 90_000
LABEL = "fuzz"
HERE = os.path.dirname(os.path.abspath(__file__))
PROGRAMS = os.path.join(HERE, "programs.sh")
REX_KEYS = os.path.join(HERE, "keys.lua")
REX_CONFIG = "/tmp/rex/init.lua"
OPENED = "/tmp/opened"
# Pictures of panes that didn't look the same once opened again.
ODD = "/tmp/traces/odd"

SHELL = {"block": {"flavor": "com.superlogical.terminal.shell"}}
PAIR = {"split": {"direction": "horizontal", "ratio": 0.5, "before": SHELL, "after": SHELL}}

# Each look asks several programs, all at once.
LOOKERS = ThreadPoolExecutor(16)
# Unchanged for this many looks in a row, the panes have settled.
CALM_LOOKS = 4
SETTLE_SECS = 5
RESET_SECS = 30
# For what shows no change that a look would see.
BEAT_SECS = 0.3
# Past the wait until a key repeats, 0.6 s.
HOLD_SECS = 0.9
# From this long a freeze on, rextile-term takes its connection for lost, and drops what is typed.
# TODO: it needn't, as Rex was there all along.
LOST_SECS = 5
ICON_AREA = (0, 0, 40, 40)

# As a comment, so that it runs nothing. Without its first key it is none.
MARK = re.compile(r"#mark-(\d{4})x")
LINK = "https://rex.example/docs"
# In place of a pane, for a mark that no pane may get.
NOWHERE = -1

COPY, SEARCH, CONFIRM = "copy", "search", "confirm"
# These stay until Ctrl+C.
STAYING = {"cat", "mouse", "full", "busy", "moving", "blink"}
# Never twice the same.
RESTLESS = {"busy", "moving", "blink"}

FONT_KEYS = {"bigger": "ctrl+equal", "smaller": "ctrl+minus", "usual": "ctrl+0"}
SCROLL_KEYS = {"up": "shift+pageup", "down": "shift+pagedown", "top": "shift+home", "bottom": "shift+end"}
STEP_KEYS = {"older": "enter", "newer": "shift+enter", "up": "up", "down": "down"}
# In copy mode. Each is chords, or texts after a colon.
MOVES = (
    "h j k l w b e W B E 0 ^ $ H M L g G { } % n N ; , o v V "
    "home end pageup pagedown ctrl+u ctrl+d ctrl+b ctrl+f ctrl+y ctrl+e ctrl+v "
    "shift+left shift+right shift+up shift+down shift+home shift+end shift+pageup shift+pagedown "
    "alt+shift+left alt+shift+right ctrl+equal ctrl+0"
).split() + [
    "f :e", "F :l", "t :(", "T :o", "f escape", "1 2 j", "5 k", "3 w",
    "/ :line enter", "? :mark enter", "/ :nowhere enter", "/ escape", "v % $",
]  # fmt: skip
USUAL_SCALE = 1
# The next window's border shines in.
EDGE = 3
# Its own exit, and an end that was asked for.
FINE = {0, 128 + signal.SIGKILL}


class Doubles:
    """Notes each window that opens for a pane that has one, from Hyprland's events: the daemon may
    close it before anyone looks."""

    def __init__(self):
        self.open = {w["address"].removeprefix("0x"): w["class"] for w in desk.windows()}
        self.found = []
        self.events = socket.socket(socket.AF_UNIX)
        [path] = glob.glob(os.environ["XDG_RUNTIME_DIR"] + "/hypr/*/.socket2.sock")
        self.events.connect(path)
        threading.Thread(target=self.follow, daemon=True).start()

    def follow(self):
        for line in self.events.makefile(errors="replace"):
            event, _, data = line.strip().partition(">>")
            if event == "closewindow":
                self.open.pop(data, None)
            if event != "openwindow":
                continue
            address, _, name, _ = data.split(",", 3)
            if name.startswith(desk.CLASS) and name in self.open.values():
                self.found.append(name)
            self.open[address] = name


class Tail:
    """The new lines of a file that others write to."""

    def __init__(self, path):
        self.path = path
        self.read()

    def read(self):
        try:
            with open(self.path, errors="replace") as file:
                lines = file.read().splitlines()
        except FileNotFoundError:
            lines = []
        new = lines[getattr(self, "seen", 0) :]
        self.seen = len(lines)
        return new


class Pane:
    def __init__(self, number):
        self.number = number
        # What runs in the shell until Ctrl+C.
        self.program = None
        # What has the keyboard instead of that.
        self.mode = None
        # What a new window wouldn't show.
        self.scrolled = False
        self.selected = False
        self.resized = False
        self.marks = set()
        # As copy mode began: that has a copy of its own.
        self.kept_text = ""


class Panes:
    def __init__(self):
        self.reset()
        desk.hide_pointer()
        shutil.copyfile(REX_KEYS, REX_CONFIG)
        rex("server.config_reload", {})
        self.doubles = Doubles()
        # Panes are told apart by when they were first seen: Rex's IDs differ in each run.
        self.known = {}
        self.typed = []
        self.crashes = []
        self.copied = []
        self.redrawn = []
        self.opened = []
        self.clicked_links = 0
        self.moves = 0
        self.thaw = None
        self.loses_typing = False
        # Since the panes were last compared with new windows.
        self.was_frozen = False
        self.said = Tail(desk.SAID)
        self.ended = Tail(desk.ENDED)
        self.opens = Tail(OPENED)
        self.hands = desk.Hands()

    def reset(self):
        """A session with two panes, and nothing else."""
        desk.signal_terms(signal.SIGCONT)
        desk.signal_rex("CONT")
        if desk.scale() != USUAL_SCALE:
            desk.set_scale(USUAL_SCALE)
        for old in self.sessions():
            rex("session.destroy", {"session_id": old["session_id"]})
        try:
            wait(lambda: not desk.windows(), "the old windows to close", SETTLE_SECS)
        except TimeoutError:
            log("killing what an earlier run left")
            desk.signal_terms(signal.SIGKILL)
            wait(lambda: not desk.windows(), "the killed windows to go", RESET_SECS)

        rex("session.create", {"label": LABEL, "initial_windows": [{"layout": PAIR}]})
        self.session = next(s["session_id"] for s in self.sessions() if s["label"] == LABEL)
        wait(lambda: self.tries("rextile", "show", LABEL), "the daemon to know the session", RESET_SECS)
        wait(lambda: len(desk.windows()) == 2 and self.focused_block(), "two windows", RESET_SECS)

    def sessions(self):
        return rex("session.list", {})["sessions"]

    def tries(self, *command):
        try:
            run(*command)
        except Refused:
            return False
        return True

    # What there is to see.

    def focused_block(self):
        active = desk.asked("activewindow")
        return desk.block_of(active) if active.get("class", "").startswith(desk.CLASS) else None

    def pane(self, block):
        return self.known.setdefault(block, Pane(len(self.known)))

    def block(self, number):
        return next(block for block, pane in self.known.items() if pane.number == number)

    def layout(self):
        """The blocks Rex has in the session, in the order of its layout."""
        view = rex("session.view", {"session_id": self.session})
        layers = [layer for window in view["windows"] for layer in window["layers"]]
        return [
            (block["block_id"], layer["kind"], layer.get("state") == "minimized")
            for layer in layers
            for block in layer["blocks"]
        ]

    def of_block(self, block, method, args={}):
        ids = {"session_id": self.session, "block_id": block}
        return rex("block.method", ids | {"method": method, "args": args})

    def text(self, block):
        return self.of_block(block, "format", {"unwrap": True})["content"]

    def seen(self, block, kind, minimized, shown):
        size = LOOKERS.submit(self.of_block, block, "size")
        text = self.text(block)
        size = size.result()
        pane = self.known[block]
        # They may scroll away later, or be cleared.
        pane.marks |= {int(mark) for mark in MARK.findall(text)}
        mine = [window for window in shown if desk.block_of(window) == block]
        return {
            "pane": pane.number,
            "kind": kind,
            "minimized": minimized,
            "windows": len(mine),
            "columns": size["columns"],
            "rows": size["rows"],
            "cell": [size.get("cell_width_px"), size.get("cell_height_px")],
            "window": mine[0]["size"] if mine else None,
            "marks": sorted(pane.marks),
            "program": pane.program,
            "mode": pane.mode,
            "selected": pane.selected,
            "has_link": any(LINK in line for line in text.split("\n")[-size["rows"] :]),
        }

    def look(self):
        asks = (desk.windows, self.layout, self.focused_block, desk.scale)
        shown, layout, focused, scale = (a.result() for a in [LOOKERS.submit(ask) for ask in asks])
        blocks = [block for block, _, _ in layout]
        # In order: a pane gets its number here.
        for block in blocks:
            self.pane(block)
        # Not by LOOKERS, whose threads each pane needs.
        with ThreadPoolExecutor(max(len(blocks), 1)) as each:
            panes = list(each.map(lambda one: self.seen(*one, shown), layout))
        self.note_ends()
        self.opened += self.opens.read()
        return {
            "panes": panes,
            "strays": sorted({w["class"] for w in shown if desk.block_of(w) not in blocks}),
            "focused": self.pane(focused).number if focused in blocks else None,
            "frozen": self.is_frozen(),
            "was_frozen": self.was_frozen,
            "scale": scale,
            "typed": self.typed,
            "crashes": self.crashes,
            "doubles": list(self.doubles.found),
            "copied": self.copied,
            "redrawn": self.redrawn,
            "clicked_links": self.clicked_links,
            "opened": self.opened,
        }

    def note_ends(self):
        self.crashes += [line for line in self.said.read() if "panicked at" in line]
        for line in self.ended.read():
            pid, status = map(int, line.split())
            if status not in FINE:
                self.crashes.append(f"{desk.TERM} ended with {status}")

    def settle(self):
        """What there is to see once it stops changing, and whether it did."""
        deadline = time.monotonic() + SETTLE_SECS
        last, calm = None, 0
        while calm < CALM_LOOKS and time.monotonic() < deadline:
            time.sleep(desk.POLL_SECS)
            try:
                now = json.dumps(self.look())
            except Refused as gone:
                # A block that closed between two calls.
                log(f"looking again: {gone}")
                last, calm = None, 0
                continue
            calm = calm + 1 if now == last else 1
            last = now
            # A window yet to open moves the others.
            if not self.is_frozen() and any(pane["windows"] == 0 for pane in json.loads(now)["panes"]):
                calm = 0
        return json.loads(last) if last else self.look(), calm >= CALM_LOOKS

    def is_frozen(self):
        return self.thaw is not None and self.thaw.is_alive()

    # What the user does.

    def act(self, action):
        if isinstance(action, str):
            action = {action: {}}
        [(name, args)] = action.items()
        getattr(self, "do_" + name.lower())(**args)

    def focused(self):
        block = self.focused_block()
        if block not in self.known:
            raise Refused("no pane has the focus")
        return self.known[block]

    def mark(self):
        """A new text to type or paste, which tells where it goes."""
        self.typed.append({"mark": len(self.typed), "pane": None, "may_be_lost": False})
        return self.typed[-1], f"#mark-{len(self.typed) - 1:04}x"

    def went(self, typed, before):
        """The mark is for the pane that had the focus all along; if it moved, either may have it."""
        after = self.focused_block()
        if self.known.get(after) is before:
            typed["pane"] = before.number
        typed["may_be_lost"] = self.is_frozen() and self.loses_typing
        # Which shows the end of the text.
        before.scrolled = False

    def do_type(self):
        pane = self.focused()
        typed, text = self.mark()
        self.hands.type(text + "\n")
        self.went(typed, pane)
        pane.selected = False

    def do_focus(self, pane):
        desk.dispatch(f'hl.dsp.focus({{ window = "class:{desk.class_of(self.block(pane))}" }})')

    def do_split(self, side):
        run("rextile", "split", side)

    def do_close(self):
        run("rextile", "close")

    def do_undo(self):
        run("rextile", "undo-close")

    def do_border(self, to):
        desk.dispatch(f'hl.dsp.layout("resize {to} 0.1")')

    def do_float(self):
        run("rextile", "float")

    def do_zoom(self):
        run("rextile", "zoom")

    def do_minimize(self):
        run("rextile", "minimize")

    def do_restore(self):
        run("rextile", "restore")

    def do_toggle(self):
        run("rextile", "toggle")

    def do_scale(self, to):
        desk.set_scale(to)

    def do_font(self, to):
        self.focused().resized = to != "usual"
        self.hands.press(FONT_KEYS[to])

    def do_run(self, program, pane):
        """In a shell, whatever was typed there before."""
        block = self.block(pane)
        self.of_block(block, "write", {"data": f"\x15sh {PROGRAMS} {program}\r"})
        if program in STAYING:
            self.known[block].program = program
        self.clicked_links += program == "opens"

    def do_quit(self):
        pane = self.focused()
        self.hands.press("ctrl+c")
        pane.program = None
        pane.scrolled = pane.selected = False

    def do_copy(self):
        pane = self.focused()
        pane.kept_text = self.text(self.block(pane.number))
        run("rextile", "copy-mode")
        pane.mode = COPY
        pane.selected = False

    def do_move(self, moves):
        """In copy mode, by number."""
        for number in moves:
            keys = MOVES[number % len(MOVES)]
            log(f"moves by {keys}")
            for key in keys.split(" "):
                self.hands.type(key[1:]) if key[0] == ":" else self.hands.press(key)

    def do_yank(self, key):
        pane = self.focused()
        self.take_copy(pane, key)
        pane.mode = None

    def do_yanklines(self, key):
        """Those on the screen, from wherever the cursor is to the top."""
        self.hands.type("VH")
        self.do_yank(key)

    def do_copyout(self):
        self.take_copy(self.focused(), "ctrl+shift+c")

    def take_copy(self, pane, key):
        """Copied text must be the pane's."""
        nothing = "nothing copied"
        desk.copy(nothing)
        block = self.block(pane.number)
        before = self.text(block)
        self.hands.press(key)
        time.sleep(BEAT_SECS)
        text = desk.copied()
        if text == nothing:
            return
        bare = lambda text: "".join(text.split())
        there = bare(pane.kept_text) + bare(before) + bare(self.text(block))
        missing = [line for line in text.splitlines() if bare(line) not in there]
        self.copied.append({"pane": pane.number, "size": len(text), "missing": missing[:3]})

    def do_search(self):
        pane = self.focused()
        self.hands.press("ctrl+shift+f")
        pane.mode = SEARCH

    def do_find(self, text, pasted):
        if pasted:
            desk.copy(text)
            self.hands.press("ctrl+shift+v")
        else:
            self.hands.type(text)
        self.focused().scrolled = True

    def do_step(self, to):
        self.hands.press(STEP_KEYS[to])

    def do_escape(self):
        pane = self.focused()
        if pane.mode == CONFIRM:
            self.pasted["pane"] = NOWHERE
        self.hands.press("escape")
        pane.mode = None

    def do_scroll(self, to):
        self.focused().scrolled = to != "bottom"
        self.hands.press(SCROLL_KEYS[to])

    def in_view(self):
        """Where each pane on screen is, and those that another covers a part of."""
        tab = desk.asked("monitors")[0]["specialWorkspace"]["name"]
        shown = [w for w in desk.windows() if w["workspace"]["name"] == tab]
        areas = {desk.block_of(w): (*w["at"], *w["size"]) for w in shown}

        def is_covered(block):
            left, top, width, height = areas[block]
            return any(
                left < x + w and x < left + width and top < y + h and y < top + height
                for other, (x, y, w, h) in areas.items()
                if other != block
            )

        return areas, {block for block in areas if is_covered(block)}

    def spot(self, pane, x, y):
        """A place in a pane's window, in percent."""
        areas, covered = self.in_view()
        block = self.block(pane)
        if block not in areas or block in covered and block != self.focused_block():
            raise Refused("it is out of reach")
        left, top, width, height = areas[block]
        return left + (width - 1) * x / 100, top + (height - 1) * y / 100

    def do_wheel(self, pane, x, y, lines, up):
        self.hands.move(*self.spot(pane, x, y))
        self.hands.wheel(lines if up else -lines)
        self.known[self.block(pane)].scrolled = True

    def do_click(self, pane, x, y, button, times):
        self.hands.click(self.spot(pane, x, y), button, times)
        # Two clicks take a word, three a line.
        self.known[self.block(pane)].selected = times > 1

    def do_drag(self, pane, x, y, to_x, to_y):
        self.hands.drag(self.spot(pane, x, y), self.spot(pane, to_x, to_y))
        self.known[self.block(pane)].selected = True

    def do_link(self, held):
        """Click on the link on the focused pane's screen."""
        pane = self.focused()
        block = self.block(pane.number)
        size = self.of_block(block, "size")
        area = {"from": {"tag": "active", "x": 0, "y": 0}}
        lines = self.of_block(block, "format", {"area": area})["content"].split("\n")
        rows = [row for row, line in enumerate(lines) if LINK in line]
        if pane.scrolled or not rows:
            raise Refused("no link in view")
        column = lines[rows[-1]].index(LINK) + len(LINK) / 2
        at = self.spot(pane.number, 100 * column / size["columns"], 100 * (rows[-1] + 0.5) / size["rows"])
        self.hands.click(at, held=["ctrl"] if held else [])
        self.clicked_links += held

    def do_hold(self):
        """A key that does nothing at an empty prompt, for as long as it takes to repeat."""
        self.focused().scrolled = False
        self.hands.hold("backspace", HOLD_SECS)

    def do_paste(self, lines, by):
        pane = self.focused()
        middle = self.spot(pane.number, 50, 50)
        typed, text = self.mark()
        desk.copy("\n".join([text] * lines), primary=by != "ctrl+shift+v")
        self.hands.click(middle, "middle") if by == "middle" else self.hands.press(by)
        # A program that doesn't expect pastes could run a line at once: the window asks first.
        if pane.program == "cat" and lines > 1:
            self.pasted = typed
            pane.mode = CONFIRM
            return
        time.sleep(BEAT_SECS)
        self.went(typed, pane)

    def do_pasteother(self, what):
        """Files copied in a file manager, or a picture: programs get a path."""
        self.focused().scrolled = False
        if what == "files":
            desk.copy(f"file://{PROGRAMS}\r\nfile://{REX_KEYS}\r\n", kind="text/uri-list")
        else:
            desk.copy(desk.picture(ICON_AREA), kind="image/png")
        self.hands.press("ctrl+shift+v")
        time.sleep(BEAT_SECS)

    def do_bound(self, key):
        """A key of the user's Ghostty config."""
        pane = self.focused()
        self.hands.press(key)
        pane.scrolled = pane.scrolled or key == "ctrl+shift+u"
        pane.resized = pane.resized or key == "ctrl+shift+b"

    def do_lead(self, keys):
        """Keys of Rex's config, after the leader key."""
        pane = self.focused()
        pane.kept_text = self.text(self.block(pane.number))
        run("rextile", "rex-key")
        time.sleep(BEAT_SECS)
        for key in keys.split(" "):
            self.hands.press(key)
        if keys == "/":
            pane.mode = COPY
            pane.selected = False

    def do_confirm(self):
        pane = self.focused()
        self.hands.press("enter")
        pane.mode = None
        self.went(self.pasted, pane)

    def do_reopen(self):
        """A pane looks the same in a new window: it had drawn what Rex has."""
        time.sleep(BEAT_SECS)
        # A new pane may get the focus late.
        focused, before = self.focused_block(), self.pictures()
        while (now := self.focused_block()) != focused:
            focused, before = now, self.pictures()
        self.do_kill()
        wait(self.all_open, "the windows to open again", RESET_SECS)
        if focused:
            self.do_focus(self.pane(focused).number)
        self.settle()

        for number, old in before.items():
            deadline = time.monotonic() + SETTLE_SECS
            while (new := self.pictures().get(number)) != old and time.monotonic() < deadline:
                time.sleep(BEAT_SECS)
            if new is None:
                continue
            self.redrawn.append({"pane": number, "same": new == old})
            if new == old:
                continue
            os.makedirs(ODD, exist_ok=True)
            for name, image in (("before", old), ("after", new)):
                at = f"{ODD}/run{os.environ.get('BOMBADIL_RUN_ID', '')}-{len(self.redrawn)}-{name}.png"
                with open(at, "wb") as file:
                    file.write(image)

    def all_open(self):
        shown = {desk.block_of(window) for window in desk.windows()}
        return shown >= {block for block, _, _ in self.layout()}

    def wraps(self, block):
        """Whether the shell's line takes several rows: as windows open, panes pass through other
        widths, and bash draws such a line again in the wrong place."""
        last = self.text(block).rstrip("\n").rpartition("\n")[2]
        return len(last) >= self.of_block(block, "size")["columns"]

    def pictures(self):
        """Of the panes that a new window would show the same way, by number."""
        areas, covered = self.in_view()

        def is_plain(block):
            pane = self.known.get(block)
            changed = pane is None or pane.scrolled or pane.selected or pane.resized
            return not changed and pane.mode is None and pane.program not in RESTLESS and not self.wraps(block)

        plain = [block for block in areas if is_plain(block) and block not in covered]
        
        def inside(block):
            left, top, width, height = areas[block]
            return left + EDGE, top + EDGE, width - 2 * EDGE, height - 2 * EDGE

        return {self.known[block].number: desk.picture(inside(block)) for block in plain}

    def do_kill(self):
        """The panes run on in Rex, and open again."""
        desk.signal_terms(signal.SIGKILL)
        self.was_frozen = False
        for pane in self.known.values():
            pane.scrolled = pane.selected = pane.resized = False
            pane.mode = None

    def do_moveto(self):
        """The tab goes to a session of its own, and is shown there."""
        view = rex("session.view", {"session_id": self.session})
        [tab] = [window["window_id"] for window in view["windows"]]
        self.moves += 1
        label = f"{LABEL}-{self.moves}"
        rex("session.create", {"label": label, "initial_windows": [{"layout": SHELL}]})
        there = next(s["session_id"] for s in self.sessions() if s["label"] == label)
        [filler] = rex("session.view", {"session_id": there})["windows"]
        cli = ("rex", "-S", os.environ["REX_SOCKET"], "--autostart=false", "window")
        run(*cli, "move", "-s", self.session, tab, "--to", there, "--focus")
        run(*cli, "close", "-s", there, filler["window_id"])
        self.session = there
        # It may know the session before the tab.
        shown = lambda: self.tries("rextile", "show", label) and self.focused_block()
        wait(shown, "the tab to show in its new session", RESET_SECS)

    def do_restart(self):
        """The daemon's, as after an update."""
        run("systemctl", "--user", "reset-failed", "rextile", check=False)
        run("systemctl", "--user", "restart", "rextile")

    def do_freeze(self, secs):
        """As when the machine is too busy for it. The next actions go on meanwhile."""
        desk.signal_terms(signal.SIGSTOP)
        self.loses_typing = secs >= LOST_SECS
        self.was_frozen = True
        self.thaw = threading.Timer(secs, desk.signal_terms, [signal.SIGCONT])
        self.thaw.start()

    def do_stall(self, secs):
        """Rex doesn't answer, as when the network goes."""
        desk.signal_rex("STOP")
        time.sleep(secs)
        desk.signal_rex("CONT")

    def do_wait(self):
        time.sleep(1)


def send(message, blob=b""):
    sys.stdout.buffer.write(json.dumps(message).encode() + b"\n" + blob)
    sys.stdout.buffer.flush()


def tell(panes, refusal=None, at_once=False):
    state, settled = (panes.look(), True) if at_once else panes.settle()
    picture = desk.picture()
    message = {"type": "state", "state": state, "settled": settled}
    if refusal:
        message["not_applied"] = refusal
    if picture:
        message["blobs"] = [{"name": "screenshot", "media_type": "image/png", "bytes": len(picture)}]
    send(message, picture)


def main():
    start = time.monotonic()
    panes = Panes()
    log(f"reset in {time.monotonic() - start:.1f}s")
    send({"type": "initialized", "protocol": PROTOCOL, "name": "rextile", "stall_timeout_ms": STALL_MS})
    tell(panes)

    for line in sys.stdin:
        message = json.loads(line)
        if message["type"] == "terminate":
            break
        start = time.monotonic()
        refusal = None
        try:
            panes.act(message["action"])
        except Refused as why:
            refusal = str(why)
        # A freeze changes nothing by itself, and is short.
        tell(panes, refusal, at_once="Freeze" in message["action"])
        log(f"{time.monotonic() - start:4.1f}s {json.dumps(message['action'])} {refusal or ''}")

    if panes.thaw:
        panes.thaw.cancel()
    desk.signal_terms(signal.SIGCONT)


main()
