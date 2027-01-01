# Hyprland, as scenarios.py asks of a window manager.
SPECIAL = "special:"
PLAIN = "1"
SIDE = "side"
ZOOMS = True


def asked(what):
    return json.loads(machine.succeed(f"as-user hyprctl {what} -j"))


def tab_name(workspace):
    return workspace.removeprefix(SPECIAL) if workspace.startswith(SPECIAL) else None


def asked_at_once(*what):
    """The answers to several questions, as of one moment."""
    answers = machine.succeed(f"as-user hyprctl -j --batch '{' ; '.join(what)}'")
    decoder, at, read = json.JSONDecoder(), 0, []
    for _ in what:
        answer, at = decoder.raw_decode(answers, len(answers) - len(answers[at:].lstrip()))
        read.append(answer)
    return read


def windows():
    monitors, active, clients = asked_at_once("monitors", "activewindow", "clients")
    monitors = {m["id"]: m for m in monitors}
    active = active.get("address")

    def window(client):
        of = monitors[client["monitor"]]
        (x, y), (width, height) = client["at"], client["size"]
        return Window(
            id=client["address"],
            pid=client["pid"],
            tab=tab_name(client["workspace"]["name"]),
            focused=client["address"] == active,
            floats=client["floating"],
            area=(
                (x - of["x"]) / of["width"],
                (y - of["y"]) / of["height"],
                width / of["width"],
                height / of["height"],
            ),
        )

    return {c["class"]: window(c) for c in clients}


def outputs():
    return {m["name"]: (tab_name(m["specialWorkspace"]["name"]), m["focused"]) for m in asked("monitors")}


def focus(window):
    dispatch(f'hl.dsp.focus({{ window = "class:{window}" }})')


def take_out(window):
    dispatch(f'hl.dsp.window.move({{ workspace = "{PLAIN}", window = "class:{window}" }})')
    focus(window)


def launch(command):
    dispatch(f'hl.dsp.exec_cmd("{command}")')


def binds_are_on():
    return "rex-key" not in machine.succeed("as-user hyprctl submap")


def reload():
    hyprctl("reload")


def add_output():
    machine.succeed(f"as-user hyprctl output create headless {SIDE}")


def remove_output(name):
    machine.succeed(f"as-user hyprctl output remove {name}")


def focus_output(name):
    dispatch(f'hl.dsp.focus({{ monitor = "{name}" }})')
