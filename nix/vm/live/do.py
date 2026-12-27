"""Runs subtests in the VM of `dev vm live`, with the working copy's binaries and test script."""

import json
import os
import pathlib
import socket
import subprocess
import sys

import script

LIVE_DIR = pathlib.Path(os.environ["LIVE_DIR"])
# Baked into the packages the VM booted with, and not swapped.
UNSWAPPED = ["share", "nix/modules", "nix/package.nix"]


def output(*command):
    return subprocess.run(command, check=True, stdout=subprocess.PIPE, text=True).stdout


def build(binaries):
    """Builds them, each by the crate of its name, and puts them where the VM finds them."""
    if not binaries:
        return
    subprocess.run(["cargo", "build", "-q", *(arg for name in binaries for arg in ("-p", name))], check=True)
    for name, packaged in binaries.items():
        built = pathlib.Path("target/debug") / name
        shared = LIVE_DIR / "shared-xchg" / name
        if shared.exists() and shared.stat().st_mtime > built.stat().st_mtime:
            continue
        fresh = shared.with_suffix(".new")
        subprocess.run(["objcopy", "--strip-debug", built, fresh], check=True)
        # Where the packaged one finds the libraries that it opens by name.
        subprocess.run(["patchelf", "--add-rpath", output("patchelf", "--print-rpath", packaged).strip(), fresh], check=True)
        fresh.rename(shared)


def warn_unswapped():
    since = (LIVE_DIR / "booted.py").stat().st_mtime
    files = (file for path in map(pathlib.Path, UNSWAPPED) for file in [path, *path.rglob("*")])
    changed = [str(file) for file in files if file.is_file() and file.stat().st_mtime > since]
    if changed:
        print(f"warning: the VM has these as they were; start dev vm live again: {' '.join(changed)}", file=sys.stderr)


def main(subtests):
    connection = socket.socket(socket.AF_UNIX)
    try:
        connection.connect(str(LIVE_DIR / "sock"))
    except OSError:
        sys.exit("no live VM; start one with dev vm live TEST")

    test = (LIVE_DIR / "name").read_text().strip()
    binaries = json.loads((LIVE_DIR / "binaries.json").read_text())
    build(binaries)

    now = output("nix", "eval", "--raw", f".#checks.x86_64-linux.{test}.driver.testScript")
    try:
        text, replaced = script.rebase(now, (LIVE_DIR / "booted.py").read_text())
    except script.Unbuilt as unbuilt:
        sys.exit(str(unbuilt))
    (LIVE_DIR / "test.py").write_text(text)

    warn_unswapped()
    swapped = {path.split("/")[3][33:] for path in binaries.values()}
    if stale := replaced - swapped:
        print(f"warning: the VM has these as they were; start dev vm live again: {' '.join(sorted(stale))}", file=sys.stderr)

    connection.sendall((json.dumps({"subtests": subtests, "binaries": binaries}) + "\n").encode())
    last = ""
    for line in connection.makefile():
        print(line, end="", flush=True)
        last = line.strip()
    sys.exit(last != "passed")


main(sys.argv[1:])
