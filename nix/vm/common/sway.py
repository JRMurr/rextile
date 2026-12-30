# Sway, as scenarios.py asks of a window manager.
PLAIN = "main"
ZOOMS = False


def sway(command):
    machine.succeed(f"as-user swaymsg '{command}'")


def asked(what):
    return json.loads(machine.succeed(f"as-user swaymsg -r -t {what}"))


def tab_name(workspace):
    return workspace if workspace.startswith("rex-") else None


def windows():
    found = {}

    def walk(node, workspace):
        if node["type"] == "workspace":
            workspace = node
        if node.get("pid") and node["type"] != "root":
            of, rect, title = workspace["rect"], node["rect"], node["deco_rect"]["height"]
            found[node.get("app_id")] = Window(
                id=node["id"],
                pid=node["pid"],
                tab=tab_name(workspace["name"]),
                focused=node["focused"],
                floats=node["type"] == "floating_con",
                area=(
                    (rect["x"] - of["x"]) / of["width"],
                    (rect["y"] - title - of["y"]) / of["height"],
                    rect["width"] / of["width"],
                    (rect["height"] + title) / of["height"],
                ),
            )
        for child in node["nodes"] + node["floating_nodes"]:
            walk(child, workspace)

    walk(asked("get_tree"), None)
    return found


def outputs():
    return {w["output"]: (tab_name(w["name"]), w["focused"]) for w in asked("get_workspaces") if w["visible"]}


def focus(window):
    sway(f'[app_id="{window}"] focus')


def take_out(window):
    sway(f'[app_id="{window}"] move container to workspace {PLAIN}; workspace {PLAIN}; [app_id="{window}"] focus')


def launch(command):
    sway(f"exec {command}")


def binds_are_on():
    return asked("get_binding_state")["name"] == "default"


def reload():
    sway("reload")


def add_output():
    sway("create_output")


def remove_output(name):
    sway(f"output {name} unplug")


def focus_output(name):
    sway(f"focus output {name}")
