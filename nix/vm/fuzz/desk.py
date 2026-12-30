"""The machine that the fuzzer acts on: programs, windows, Rex, and a keyboard and mouse."""

import json
import os
import signal
import subprocess
import sys
import time

from evdev import AbsInfo, UInput, ecodes as e

CLASS = "dev.rextile.b"
TERM = "rextile-term"
# Where its wrapper, in fuzz.nix, writes what it says and how it ends.
SAID = "/tmp/term/said"
ENDED = "/tmp/term/ended"

POLL_SECS = 0.1
MOTION_SECS = 0.02
# For Hyprland to take in a new keyboard and mouse.
PLUG_IN_SECS = 0.5
FULL = 0x7FFF


class Refused(Exception):
    """The action couldn't be done."""


def log(text):
    print(text, file=sys.stderr, flush=True)


def run(*command, check=True):
    done = subprocess.run(command, capture_output=True, text=True, errors="replace")
    if check and done.returncode != 0:
        raise Refused(f"{command[0]}: {(done.stderr or done.stdout).strip()}")
    return done.stdout


def wait(check, what, secs):
    deadline = time.monotonic() + secs
    while not check():
        if time.monotonic() > deadline:
            raise TimeoutError(f"timed out waiting for {what}")
        time.sleep(POLL_SECS)


def rex(method, args):
    api = ("rex", "-S", os.environ["REX_SOCKET"], "--autostart=false", "api", "call")
    return json.loads(run(*api, method, json.dumps(args)))


def signal_rex(name):
    run("systemctl", "--user", "kill", "--kill-whom=main", "-s", name, "rex-server")


def dispatch(lua):
    run("hyprctl", "dispatch", lua)


def asked(what):
    return json.loads(run("hyprctl", what, "-j"))


def windows():
    return [c for c in asked("clients") if c["class"].startswith(CLASS)]


def block_of(window):
    return "block:" + window["class"].removeprefix(CLASS)


def class_of(block):
    return CLASS + block.removeprefix("block:")


def scale():
    return asked("monitors")[0]["scale"]


def set_scale(to):
    lua = f'hl.monitor({{ output = "", mode = "1280x800", position = "auto", scale = {to} }})'
    run("hyprctl", "eval", lua)


def terms():
    """The processes of rextile-term, without its wrapper's."""
    pids = []
    for pid in run("pgrep", "-x", TERM, check=False).split():
        try:
            if os.path.basename(os.readlink(f"/proc/{pid}/exe")) == TERM:
                pids.append(int(pid))
        except FileNotFoundError:
            pass
    return pids


def signal_terms(which):
    for pid in terms():
        try:
            os.kill(pid, which)
        except ProcessLookupError:
            pass
        if which == signal.SIGKILL:
            log(f"killed {pid}")


def hide_pointer():
    """Pictures would have it."""
    run("hyprctl", "eval", "hl.config({ cursor = { invisible = true } })")


def picture(area=None):
    """The screen, or part of it, as a PNG."""
    part = ["-g", "{},{} {}x{}".format(*area)] if area else []
    return subprocess.run(["grim", *part, "-"], capture_output=True).stdout


def copy(what, primary=False, kind=None):
    if isinstance(what, str):
        what = what.encode()
    where = ["--primary"] if primary else []
    typed = ["--type", kind] if kind else []
    # It stays, to serve the text: with a pipe, that would be waited for.
    quiet = {"stdout": subprocess.DEVNULL, "stderr": subprocess.DEVNULL}
    subprocess.run(["wl-copy", *where, *typed], input=what, **quiet)


def copied():
    return run("wl-paste", "--no-newline", check=False)


SIGNS = {
    " ": "SPACE", "\n": "ENTER", "-": "MINUS", "=": "EQUAL", "[": "LEFTBRACE", "]": "RIGHTBRACE",
    ";": "SEMICOLON", "'": "APOSTROPHE", "`": "GRAVE", "\\": "BACKSLASH", ",": "COMMA", ".": "DOT",
    "/": "SLASH",
}  # fmt: skip
SHIFTED = dict(zip('_+{}:"~|<>?!@#$%^&*()', "-=[];'`\\,./1234567890"))
MODS = {"ctrl": e.KEY_LEFTCTRL, "shift": e.KEY_LEFTSHIFT, "alt": e.KEY_LEFTALT}
NAMES = {"escape": "ESC"}
BUTTONS = {"left": e.BTN_LEFT, "right": e.BTN_RIGHT, "middle": e.BTN_MIDDLE}


def keys_of(char):
    """The keys to hold and to press for a character, on a US keyboard."""
    if char.isupper() or char in SHIFTED:
        return [e.KEY_LEFTSHIFT], keys_of(SHIFTED.get(char, char.lower()))[1]
    return [], e.ecodes["KEY_" + SIGNS.get(char, char.upper())]


class Hands:
    def __init__(self):
        axis = AbsInfo(value=0, min=0, max=FULL, fuzz=0, flat=0, resolution=0)
        self.keyboard = UInput({e.EV_KEY: [k for k in e.keys if k < e.BTN_MISC]}, name="fuzz-keyboard")
        self.mouse = UInput(
            {
                e.EV_KEY: list(BUTTONS.values()),
                e.EV_ABS: [(e.ABS_X, axis), (e.ABS_Y, axis)],
                e.EV_REL: [e.REL_WHEEL],
            },
            name="fuzz-mouse",
        )
        time.sleep(PLUG_IN_SECS)

    def _key(self, key, down):
        self.keyboard.write(e.EV_KEY, key, int(down))
        self.keyboard.syn()

    def _press(self, held, key):
        for mod in held:
            self._key(mod, True)
        self._key(key, True)
        self._key(key, False)
        for mod in reversed(held):
            self._key(mod, False)

    def type(self, text):
        for char in text:
            self._press(*keys_of(char))

    def press(self, chord):
        """Such as ctrl+shift+c."""
        *mods, name = chord.split("+")
        held, key = keys_of(name) if len(name) == 1 else ([], e.ecodes["KEY_" + NAMES.get(name, name.upper())])
        self._press([MODS[mod] for mod in mods] + held, key)

    def hold(self, name, secs):
        """Until it repeats."""
        self._key(e.ecodes["KEY_" + name.upper()], True)
        time.sleep(secs)
        self._key(e.ecodes["KEY_" + name.upper()], False)

    def move(self, x, y):
        [monitor] = asked("monitors")
        size = (monitor["width"] / monitor["scale"], monitor["height"] / monitor["scale"])
        for axis, at, along in zip((e.ABS_X, e.ABS_Y), (x, y), size):
            self.mouse.write(e.EV_ABS, axis, min(FULL, max(0, round(at * FULL / along))))
        self.mouse.syn()
        time.sleep(MOTION_SECS)

    def _button(self, name, down):
        self.mouse.write(e.EV_KEY, BUTTONS[name], int(down))
        self.mouse.syn()
        time.sleep(MOTION_SECS)

    def click(self, at, button="left", times=1, held=()):
        self.move(*at)
        for mod in held:
            self._key(MODS[mod], True)
        # It is another device's: at once, it can be overtaken.
        time.sleep(POLL_SECS if held else 0)
        for _ in range(times):
            self._button(button, True)
            self._button(button, False)
        time.sleep(POLL_SECS if held else 0)
        for mod in held:
            self._key(MODS[mod], False)

    def drag(self, start, end, steps=5):
        self.move(*start)
        self._button("left", True)
        for step in range(1, steps + 1):
            self.move(*(a + (b - a) * step / steps for a, b in zip(start, end)))
        self._button("left", False)

    def wheel(self, lines):
        for _ in range(abs(lines)):
            self.mouse.write(e.EV_REL, e.REL_WHEEL, 1 if lines > 0 else -1)
            self.mouse.syn()
            time.sleep(MOTION_SECS)
