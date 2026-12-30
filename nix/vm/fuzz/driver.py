"""Drives the panes of a running session for `bombadil external`: it does what panes.spec.ts asks
for, and tells what the windows and Rex show after it. Runs as the session's user."""

import glob
import json
import os
import re
import socket
import subprocess
import sys
import threading
import time
from concurrent.futures import ThreadPoolExecutor

PROTOCOL = 0
# Above the slowest action, which waits for Rex to be back and then for the panes to settle.
STALL_MS = 60_000
LABEL = "fuzz"
CLASS = "dev.rextile.b"
TERM = "rextile-term"

SHELL = {"block": {"flavor": "com.superlogical.terminal.shell"}}
PAIR = {"split": {"direction": "horizontal", "ratio": 0.5, "before": SHELL, "after": SHELL}}

POLL_SECS = 0.1
# Each look asks several programs, all at once.
LOOKERS = ThreadPoolExecutor(16)
# Unchanged for this many looks in a row, the panes have settled.
CALM_LOOKS = 4
SETTLE_SECS = 5
RESET_SECS = 30

CRASH = r"panicked at|dumped core"
MARK = re.compile(r"mark-(\d{4})x")

COPY, SEARCH = "copy", "search"
CTRL_SHIFT = ("-M", "ctrl", "-M", "shift")
FONT_KEYS = {"bigger": "equal", "smaller": "minus", "usual": "0"}


class Refused(Exception):
    """The action couldn't be done."""


def log(text):
    print(text, file=sys.stderr, flush=True)


def run(*command, check=True):
    done = subprocess.run(command, capture_output=True, text=True)
    if check and done.returncode != 0:
        raise Refused(f"{command[0]}: {(done.stderr or done.stdout).strip()}")
    return done.stdout


def rex(method, args):
    return json.loads(run("rex", "-S", os.environ["REX_SOCKET"], "--autostart=false", "api", "call", method, json.dumps(args)))


def dispatch(lua):
    run("hyprctl", "dispatch", lua)


def asked(what):
    return json.loads(run("hyprctl", what, "-j"))


def windows():
    return [c for c in asked("clients") if c["class"].startswith(CLASS)]


def block_of(window):
    return "block:" + window["class"].removeprefix(CLASS)


def signal(name):
    run("pkill", f"-{name}", "-x", TERM, check=False)


def wait(check, what, secs=RESET_SECS):
    deadline = time.monotonic() + secs
    while not check():
        if time.monotonic() > deadline:
            raise TimeoutError(f"timed out waiting for {what}")
        time.sleep(POLL_SECS)


def sessions():
    return rex("session.list", {})["sessions"]


class Doubles:
    """Notes each window that opens for a pane that has one, from Hyprland's events: the daemon may
    close it before anyone looks."""

    def __init__(self):
        self.open = {w["address"].removeprefix("0x"): w["class"] for w in windows()}
        self.found = []
        self.events = socket.socket(socket.AF_UNIX)
        [path] = glob.glob(os.environ["XDG_RUNTIME_DIR"] + "/hypr/*/.socket2.sock")
        self.events.connect(path)
        threading.Thread(target=self.follow, daemon=True).start()

    def follow(self):
        for line in self.events.makefile(errors="replace"):
            event, _, data = line.strip().partition(">>")
            if event in ("openwindow", "closewindow"):
                log(f"{time.monotonic():.1f} {event} {data}")
            if event == "closewindow":
                self.open.pop(data, None)
            if event != "openwindow":
                continue
            address, _, name, _ = data.split(",", 3)
            if name.startswith(CLASS) and name in self.open.values():
                self.found.append(name)
            self.open[address] = name


class Panes:
    def __init__(self):
        self.reset()
        self.doubles = Doubles()
        # Panes are told apart by when they were first seen: Rex's IDs differ in each run.
        self.blocks = []
        # What has the keyboard in a pane, other than its program.
        self.modes = {}
        self.typed = []
        self.crashes = []
        # How many windows each process had.
        self.held = {}
        self.thaw = None
        self.journal = self.journal_end()

    def reset(self):
        """A session with two panes, and nothing else."""
        signal("CONT")
        run("systemctl", "--user", "kill", "--kill-whom=main", "-s", "CONT", "rex-server")
        for old in sessions():
            rex("session.destroy", {"session_id": old["session_id"]})
        try:
            wait(lambda: not windows(), "the old windows to close", SETTLE_SECS)
        except TimeoutError:
            log("killing what an earlier run left")
            signal("KILL")
            wait(lambda: not windows(), "the killed windows to go")

        rex("session.create", {"label": LABEL, "initial_windows": [{"layout": PAIR}]})
        self.session = next(s["session_id"] for s in sessions() if s["label"] == LABEL)

        def shows():
            try:
                run("rextile", "show", LABEL)
            except Refused:
                return False
            return True

        wait(shows, "the daemon to know the session")
        wait(lambda: len(windows()) == 2 and self.focused_block(), "two windows")

    def journal_end(self):
        entries = run("journalctl", "-n1", "-o", "json").splitlines()
        return json.loads(entries[0])["__CURSOR"]

    def focused_block(self):
        active = asked("activewindow")
        return block_of(active) if active.get("class", "").startswith(CLASS) else None

    def number(self, block):
        if block not in self.blocks:
            self.blocks.append(block)
        return self.blocks.index(block)

    def layout(self):
        """The blocks Rex has in the session, in the order of its layout."""
        view = rex("session.view", {"session_id": self.session})
        layers = [layer for window in view["windows"] for layer in window["layers"]]
        return [block["block_id"] for layer in layers for block in layer["blocks"]]

    def of_block(self, block, method, args={}):
        return rex(
            "block.method",
            {"session_id": self.session, "block_id": block, "method": method, "args": args},
        )

    def pane(self, block, shown):
        size = LOOKERS.submit(self.of_block, block, "size")
        text = json.dumps(self.of_block(block, "format", {"unwrap": True}))
        size = size.result()
        mine = [window for window in shown if block_of(window) == block]
        return {
            "pane": self.number(block),
            "windows": len(mine),
            "columns": size["columns"],
            "rows": size["rows"],
            "cell": [size.get("cell_width_px"), size.get("cell_height_px")],
            "window": mine[0]["size"] if mine else None,
            "marks": sorted({int(mark) for mark in MARK.findall(text)}),
            "mode": self.modes.get(block),
        }

    def look(self):
        asked = [LOOKERS.submit(ask) for ask in (windows, self.layout, self.focused_block)]
        shown, blocks, focused = (answer.result() for answer in asked)
        self.note_ended(shown)
        # In order: a pane gets its number here.
        for block in blocks:
            self.number(block)
        # Not by LOOKERS, whose threads each pane needs.
        with ThreadPoolExecutor(max(len(blocks), 1)) as panes:
            seen = list(panes.map(lambda block: self.pane(block, shown), blocks))
        return {
            "panes": seen,
            "strays": sorted({w["class"] for w in shown if block_of(w) not in blocks}),
            "focused": self.number(focused) if focused in blocks else None,
            "frozen": self.is_frozen(),
            "typed": self.typed,
            "crashes": self.crashes,
            "doubles": list(self.doubles.found),
        }

    def note_ended(self, shown):
        """An action closes one window at most: a process that had more has no reason to end."""
        held = {}
        for window in shown:
            held[window["pid"]] = held.get(window["pid"], 0) + 1
        for pid, count in self.held.items():
            if count > 1 and not os.path.exists(f"/proc/{pid}"):
                self.crashes.append(f"a process ended with {count} windows")
        self.held = held

    def note_crashes(self):
        entries = run("journalctl", "--after-cursor", self.journal, "-o", "cat", "-g", CRASH, check=False)
        lines = [line for line in entries.splitlines() if "rextile" in line or "panicked" in line]
        self.crashes.extend(lines)
        self.journal = self.journal_end()

    def settle(self):
        """What there is to see once it stops changing, and whether it did."""
        deadline = time.monotonic() + SETTLE_SECS
        last, calm = None, 0
        while calm < CALM_LOOKS and time.monotonic() < deadline:
            time.sleep(POLL_SECS)
            try:
                now = self.look()
            except Refused as gone:
                # A block that closed between two calls.
                log(f"looking again: {gone}")
                last, calm = None, 0
                continue
            calm = calm + 1 if now == last else 1
            last = now
        self.note_crashes()
        return last or self.look(), calm >= CALM_LOOKS

    def is_frozen(self):
        return self.thaw is not None and self.thaw.is_alive()

    def act(self, action):
        if isinstance(action, str):
            action = {action: {}}
        [(name, args)] = action.items()
        getattr(self, "do_" + name.lower())(**args)

    def do_type(self):
        mark = len(self.typed)
        before = self.focused_block()
        run("wtype", f": mark-{mark:04}x", "-k", "Return")
        after = self.focused_block()
        # Rex or the daemon may move the focus meanwhile: either pane may have it then.
        sure = before == after and before is not None
        self.typed.append({"mark": mark, "pane": self.number(before) if sure else None})

    def do_focus(self, pane):
        block = self.blocks[pane]
        dispatch(f'hl.dsp.focus({{ window = "class:{CLASS}{block.removeprefix("block:")}" }})')

    def do_split(self, side):
        run("rextile", "split", side)

    def do_close(self):
        block = self.focused_block()
        run("rextile", "close")
        self.modes.pop(block, None)

    def do_undo(self):
        run("rextile", "undo-close")

    def do_border(self, to):
        dispatch(f'hl.dsp.layout("resize {to} 0.1")')

    def do_font(self, to):
        run("wtype", "-M", "ctrl", "-k", FONT_KEYS[to], "-m", "ctrl")

    def do_copy(self):
        block = self.focused_block()
        run("rextile", "copy-mode")
        self.modes[block] = COPY

    def do_search(self):
        block = self.focused_block()
        run("wtype", *CTRL_SHIFT, "-k", "f", "-m", "shift", "-m", "ctrl")
        self.modes[block] = SEARCH

    def do_escape(self):
        block = self.focused_block()
        run("wtype", "-k", "Escape")
        self.modes.pop(block, None)

    def do_freeze(self, secs):
        """As when the machine is too busy for it. The next actions go on meanwhile."""
        signal("STOP")
        self.thaw = threading.Timer(secs, signal, ["CONT"])
        self.thaw.start()

    def do_stall(self, secs):
        """Rex doesn't answer, as when the network goes."""
        kill = ("systemctl", "--user", "kill", "--kill-whom=main", "-s")
        run(*kill, "STOP", "rex-server")
        time.sleep(secs)
        run(*kill, "CONT", "rex-server")

    def do_wait(self):
        time.sleep(1)


def send(message, blob=b""):
    sys.stdout.buffer.write(json.dumps(message).encode() + b"\n" + blob)
    sys.stdout.buffer.flush()


def tell(panes, refusal=None, at_once=False):
    state, settled = (panes.look(), True) if at_once else panes.settle()
    picture = subprocess.run(["grim", "-"], capture_output=True).stdout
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
    signal("CONT")


main()
