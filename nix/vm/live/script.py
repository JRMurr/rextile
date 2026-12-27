"""What the live VM makes of a VM test's script."""

import ast
import os
import re

STORE_PATH = re.compile(r"/nix/store/[0-9a-z]{32}-([\w.+?=-]+)")


class Unknown(Exception):
    pass


class Unbuilt(Exception):
    pass


def subtests(statement):
    """The names of the subtests in a statement."""
    calls = (item.context_expr for node in ast.walk(statement) if isinstance(node, ast.With) for item in node.items)
    return [
        ast.literal_eval(call.args[0])
        for call in calls
        if isinstance(call, ast.Call) and getattr(call.func, "id", None) == "subtest"
    ]


def pick(source, wanted):
    """The statements that run the subtests whose names have a text of `wanted`, or all of them if
    it is empty: with what stands around the subtests, up to the last one picked."""
    statements = ast.parse(source).body
    if not wanted:
        return statements

    names = [name for statement in statements for name in subtests(statement)]
    for text in wanted:
        if not any(text in name for name in names):
            raise Unknown(f"no subtest has {text!r} in its name; there are:\n  " + "\n  ".join(names))

    picked = []
    last = 0
    for statement in statements:
        inside = subtests(statement)
        matches = any(text in name for text in wanted for name in inside)
        if inside and not matches:
            continue
        picked.append(statement)
        if matches:
            last = len(picked)
    return picked[:last]


def setters(source, name):
    """The subtests that set a name."""
    return [
        subtest
        for statement in ast.parse(source).body
        if any(
            isinstance(node, ast.Name) and isinstance(node.ctx, ast.Store) and node.id == name
            for node in ast.walk(statement)
        )
        for subtest in subtests(statement)
    ]


def rebase(text, booted, exists=os.path.exists):
    """`text`, with what isn't built replaced by what the VM booted with, by name, as `booted` has
    it: an edit to Rust gives its packages new paths, which only a Nix build would fill. Also the
    names of what was replaced."""
    had = {found[1]: found[0] for found in STORE_PATH.finditer(booted)}
    replaced = set()

    def settle(found):
        path, name = found[0], found[1]
        if exists(path):
            return path
        if name not in had:
            raise Unbuilt(f"{path} isn't built: start dev vm live again")
        replaced.add(name)
        return had[name]

    return STORE_PATH.sub(settle, text), replaced
