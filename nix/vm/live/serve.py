# Given to the VM test driver in place of a test's script, by `dev vm live`. Boots the test's VMs,
# runs in them what `dev vm do` asks for, and boots them afresh for the next.
import json
import os
import pathlib
import signal
import socket
import sys
import time
import traceback

import script

LIVE_DIR = pathlib.Path(os.environ["LIVE_DIR"])
TEST = LIVE_DIR / "test.py"
IDLE_SECS = 3600
BOOT_SECS = 120

# A run gets the names that the driver gives a test, and none of an earlier run's.
driver_names = driver.test_symbols()


def boot():
    for one in machines:
        one.crash()
        for disk in one.state_dir.glob("*.qcow2"):
            disk.unlink()
    start_all()
    for one in machines:
        one.wait_for_unit("multi-user.target")


def swap(binaries):
    """Puts cargo's binaries over the packaged ones, wherever those are used."""
    for name, packaged in binaries.items():
        machine.succeed(
            f"install -m755 /tmp/shared/{name} /run/live-{name}",
            f"mount --bind /run/live-{name} $(readlink -f {packaged})",
        )
    if "rextile" in binaries:
        # Its session may still be starting.
        machine.wait_until_succeeds("as-user systemctl --user try-restart rextile", timeout=BOOT_SECS)


def run(want, say):
    # Before the VM is touched: a mistyped name then costs nothing.
    statements = script.pick(TEST.read_text(), want["subtests"])
    swap(want["binaries"])

    names = dict(driver_names)
    for statement in statements:
        start = time.monotonic()
        exec(compile(script.ast.Module([statement], []), str(TEST), "exec"), names)
        for name in script.subtests(statement):
            say(f"ok {time.monotonic() - start:5.1f}s  {name}")


def answer(connection):
    """Whether the VMs were used."""
    def say(line):
        connection.sendall(f"{line}\n".encode())

    want = json.loads(connection.makefile().readline())
    try:
        run(want, say)
        say("passed")
    except script.Unknown as unknown:
        say(f"{unknown}\nfailed")
        return False
    except Exception as error:
        say(traceback.format_exc().rstrip())
        if want["subtests"]:
            say("only the subtests named were run: it may need an earlier one, so name that too")
        if isinstance(error, NameError):
            for name in script.setters(TEST.read_text(), error.name):
                say(f"{error.name} is set by: {name}")
        say("failed")
    return True


# The driver ends its VMs only when Python exits by itself.
for ending in (signal.SIGTERM, signal.SIGHUP):
    signal.signal(ending, lambda *_: sys.exit(1))
# It would end them after an hour, used or not.
driver.race_timer.cancel()

listener = socket.socket(socket.AF_UNIX)
listener.bind(str(LIVE_DIR / "sock"))
listener.listen()
listener.settimeout(IDLE_SECS)

boot()
while True:
    print("ready: dev vm do [SUBTEST ...]", flush=True)
    try:
        connection, _ = listener.accept()
    except TimeoutError:
        print("unused for an hour: ending")
        break

    with connection:
        try:
            used = answer(connection)
        except OSError:
            # `dev vm do` was interrupted.
            used = True
    if used:
        boot()
