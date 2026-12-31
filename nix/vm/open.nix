# NixOS VM test: `rex open` in panes of this machine and of another, the menu's forwards and hosts,
# and the questions Rex's actions ask. Run with
# `nix build .#checks.x86_64-linux.vm-open -L`.
{
  pkgs,
  rex,
  module,
}:
let
  base = import ./base.nix {
    inherit
      pkgs
      rex
      module
      ;
  };
  inherit (base) atticSocket;
  # Actions that ask, each failing unless the answer is the one the test gives.
  actions = pkgs.writeText "init.lua" ''
    rex.action {
      name = "branch", title = "New branch",
      run = function(ctx)
        local name, reason = rex.ui.input { title = "Branch name", value = "fix/", confirm = "Create" }
        if name ~= "fix/login" then error("got " .. tostring(name) .. ", " .. tostring(reason)) end
        if not ctx.block_id then error("no focused pane") end
      end,
    }
    rex.action {
      name = "stage", title = "Stage files",
      run = function()
        return rex.ui.pick {
          title = "Files to stage", placeholder = "Filter files", confirm = "Stage", multiple = true,
          items = {
            { id = "a", title = "src/main.rs", subtitle = "crates/rextile", detail = "M", selected = true },
            { id = "b", title = "README.md", detail = "M" },
            { id = "c", title = "docs/ipc.md", detail = "??" },
          },
        }
      end,
    }
    local function session(label)
      return rex.session.create {
        label = label,
        initial_windows = {
          { layout = rex.layout.block { flavor = "com.superlogical.terminal.shell" } },
        },
      }
    end
    rex.action {
      name = "project", title = "Open project",
      run = function(ctx)
        if ctx.origin ~= "palette" then error("run from " .. ctx.origin) end
        local label = rex.ui.pick { title = "Project", items = { { id = "picked", title = "picked" } } }
        rex.client.queue("session.select", { session_id = session(label).session_id })
      end,
    }
    rex.action {
      name = "beside", title = "Split after asking",
      run = function()
        if rex.ui.input { title = "Go on" } then rex.client.queue("pane.split.right") end
      end,
    }
    rex.action {
      name = "slow", title = "Take a while",
      run = function() rex.exec { "sleep", "15" } end,
    }
    rex.action {
      name = "perform", title = "Show at once",
      run = function()
        local made = session("performed")
        local done, err = rex.client.perform {
          action = "session.select", args = { session_id = made.session_id },
        }
        if not done then error(err) end
      end,
    }
  '';
in
pkgs.testers.runNixOSTest {
  name = "rextile-vm-open";

  nodes.machine = {
    imports = [ base.machine ];
    services.rextile = {
      enable = true;
      settings = {
        server = base.rexSocket;
        menu = "${base.stubPicker}";
        spawn_timeout_secs = 300;
      };
    };
    environment.systemPackages = [ pkgs.python3 ];
  };

  testScript = ''
    import shlex

    ${base.prelude}
    start_session()
    wait_for_daemon()

    def show(label):
        """Shows a session; its only pane's block."""
        wait_for(lambda: listed(label) is not None, f"{label}", 30)
        rextile(f"show {label}")
        block = listed(label)["windows"][0]["blocks"][0]["block_id"]
        window = block_class(block)
        machine.wait_until_succeeds(
            f"as-user hyprctl clients -j | jq -e '.[] | select(.class == \"{window}\")"
            " | select(.title | test(\"Disconnected\"; \"i\") | not)'",
            timeout=60 * PATIENCE,
        )
        return block

    def type_in(server, block, command):
        server(f"send -b {block} --submit {shlex.quote(command)}")

    def rex_open(server, socket, block, target, reach="rex -S {}"):
        """`rex open` in a pane: its exit code and what it said, and what opened here."""
        machine.succeed("rm -f /tmp/opened /tmp/said /tmp/code")
        command = f"{reach.format(socket)} open {shlex.quote(target)} > /tmp/said 2>&1; echo $? > /tmp/code"
        type_in(server, block, command)
        machine.wait_until_succeeds("test -s /tmp/code", timeout=30 * PATIENCE)
        code, said = machine.succeed("cat /tmp/code").strip(), machine.succeed("cat /tmp/said")
        if code == "0":
            machine.wait_until_succeeds("test -s /tmp/opened", timeout=20 * PATIENCE)
        _, opened = machine.execute("cat /tmp/opened 2>/dev/null")
        print(f"rex open {target}: [{code}] {said!r}, opened {opened!r}")
        return code, said, opened.strip()

    def opens(target):
        code, said, opened = rex_open(attic, "${atticSocket}", upstairs, target)
        assert code == "0", said
        return opened

    def page(url):
        return machine.succeed(f"curl -sS --max-time 5 '{url}'").strip()

    def forwards():
        return attic("forward ls -A")

    machine.succeed("as-user sh -c 'mkdir /tmp/web && echo from-the-attic > /tmp/web/index.html'")
    SERVE = "(cd /tmp/web && exec python3 -m http.server {port} --bind 127.0.0.1) & sleep 2"

    with subtest("a link in a pane opens here"):
        rex("new downstairs")
        block = show("downstairs")
        for target in ["https://example.com/a?b='c'&d=$(id)", "http://localhost:3000/"]:
            assert rex_open(rex, "${base.rexSocket}", block, target) == ("0", "", target), target

    with subtest("a link in a tab never shown opens here"):
        rex("new unseen")
        wait_for(lambda: listed("unseen") is not None, "the unseen session", 30)
        unseen = listed("unseen")["windows"][0]["blocks"][0]["block_id"]
        target = "https://example.com/unseen"
        # As in a pane of the default server: with -S, Rex can't tell which pane asks.
        reach = "REX_SERVER={} rex"
        assert rex_open(rex, "${base.rexSocket}", unseen, target, reach) == ("0", "", target)

    def start(name, command):
        """Runs a command as the user meanwhile; its output and exit code go to files."""
        script = f"{command} > /tmp/{name}.out 2>&1; echo $? > /tmp/{name}.code"
        machine.succeed(f"as-user sh -c {shlex.quote(f'({script}) > /dev/null 2>&1 &')}")

    def ended(name):
        machine.wait_until_succeeds(f"test -s /tmp/{name}.code", timeout=30 * PATIENCE)
        return machine.succeed(f"cat /tmp/{name}.code").strip(), machine.succeed(f"cat /tmp/{name}.out")

    def prompts():
        clients = json.loads(machine.succeed("as-user hyprctl clients -j"))
        return [c for c in clients if c["class"] == "dev.rextile.prompt"]

    def asked(name):
        """Waits for a question's window, floating and focused."""
        def focused():
            active = json.loads(machine.succeed("as-user hyprctl activewindow -j"))
            return active.get("class") == "dev.rextile.prompt" and active["floating"]

        wait_for(focused, "the prompt", 30)
        time.sleep(2 * SLOW)  # The terminal takes keys once it has drawn.
        machine.screenshot(name)

    with subtest("an action asks for text in a floating window, from the menu"):
        machine.succeed("cp ${actions} /tmp/rex/init.lua")
        rex("api call server.config_reload '{}'")
        machine.succeed("as-user sh -c 'echo \"New branch\" > /tmp/picks'")
        start("branch", "rextile menu")
        asked("prompt-input")
        machine.send_chars("login\n")
        assert ended("branch") == ("0", ""), ended("branch")
        assert "New branch" in machine.succeed("cat /tmp/menu-entries")
        # A failure would have been shown in the picker.
        assert "got " not in machine.succeed("cat /tmp/menu-entries")
        wait_for(lambda: not prompts(), "the prompt to close")

    STAGE = "rex -S ${base.rexSocket} do stage --json"

    with subtest("several items are ticked with the keyboard"):
        start("stage", STAGE)
        asked("prompt-pick")
        machine.send_chars("ipc")
        machine.send_key("tab")
        machine.send_key("ret")
        code, said = ended("stage")
        assert code == "0" and json.loads(said) == ["a", "c"], said

    with subtest("escape and closing the window both cancel"):
        for name, leave in [
            ("escape", lambda: machine.send_key("esc")),
            ("closed", lambda: dispatch("hl.dsp.window.close()")),
        ]:
            start(name, "rextile run branch")
            asked(name)
            leave()
            code, said = ended(name)
            assert code == "1" and "got nil, cancelled" in said, (code, said)

    def on_screen(label):
        """Whether the session's pane has the focus, in its tab."""
        session = listed(label)
        if session is None:
            return False
        active = json.loads(machine.succeed("as-user hyprctl activewindow -j"))
        block = session["windows"][0]["blocks"][0]["block_id"]
        return active.get("class") == block_class(block)

    with subtest("an action shows the session it makes"):
        start("project", "rextile run project")
        asked("prompt-project")
        machine.send_key("ret")
        assert ended("project") == ("0", ""), ended("project")
        wait_for(lambda: on_screen("picked"), "the session picked", 60)
        time.sleep(SLOW)  # The prompt's window has closed by now.
        assert on_screen("picked")

        rextile("run perform")
        wait_for(lambda: on_screen("performed"), "the session performed", 60)

    with subtest("an action that asked splits the pane it ran on"):
        def tiled():
            [tab] = listed("performed")["windows"]
            return [block["block_id"] for block in tab["blocks"]]

        [asker] = tiled()
        start("beside", "rextile run beside")
        asked("prompt-beside")
        machine.send_key("ret")
        assert ended("beside") == ("0", ""), ended("beside")
        # The other session's pane is left alone.
        assert len(listed("picked")["windows"][0]["blocks"]) == 1
        [new] = [block for block in tiled() if block != asker]

        def left():
            """Where the windows start, by class."""
            clients = json.loads(machine.succeed("as-user hyprctl clients -j"))
            return {c["class"]: c["at"][0] for c in clients}

        wait_for(lambda: block_class(new) in left(), "the new pane", 60)
        wait_for(lambda: left()[block_class(asker)] < left()[block_class(new)], "it on the right")

    with subtest("a split waits for a slow action, and nothing else does"):
        before = tiled()
        start("slow", "rextile run slow")
        time.sleep(2 * SLOW)  # Rex is at it by now.
        start("split", "rextile split down")
        time.sleep(1)
        rextile("ls")
        rextile("show picked")
        rextile("show performed")
        # Else the split didn't have to wait, and this shows nothing.
        for name in ["slow", "split"]:
            machine.fail(f"test -s /tmp/{name}.code")
        assert tiled() == before, tiled()
        for name in ["slow", "split"]:
            assert ended(name)[0] == "0", ended(name)
        [late] = [block for block in tiled() if block not in before]
        wait_for(lambda: block_class(late) in left(), "the late pane", 60)

    with subtest("a question asked from a floating pane stays in front of the floating panes"):
        PROMPT = "dev.rextile.prompt"
        rex("new floats")
        base = show("floats")
        ids = {"session_id": session_id("floats")}
        shell = {"block": {"flavor": "com.superlogical.terminal.shell"}}

        def layer(bounds):
            """A floating pane, once it is shown: its layer and its block."""
            new = rex_call("session.new_layer", ids | {"bounds": bounds, "layout": shell})
            [block] = new["block_ids"]
            wait_for(lambda: block_class(block) in order(), "the floating pane", 60)
            return new["layer_id"], block

        def order():
            """The floating windows' classes, from back to front."""
            clients = json.loads(machine.succeed("as-user hyprctl clients -j"))
            return [
                c["class"] for c in clients
                if c["floating"] and c["workspace"]["name"] != "special:rex-minimized"
            ]

        def active():
            return json.loads(machine.succeed("as-user hyprctl activewindow -j")).get("class")

        def focus(block):
            dispatch(f'hl.dsp.focus({{ window = "class:{block_class(block)}" }})')
            wait_for(lambda: active() == block_class(block), "the focus")

        low_layer, low = layer([0.1, 0.1, 0.8, 0.8])
        _, high = layer([0.2, 0.2, 0.6, 0.6])
        focus(high)
        # Fails unless a pane is focused, and here it floats.
        start("float", "rextile run branch")
        asked("prompt-over-floats")
        assert order() == [block_class(low), block_class(high), PROMPT], order()

        rex_call("session.raise_layer", ids | {"layer_id": low_layer})
        wait_for(lambda: order() == [block_class(high), block_class(low), PROMPT], "the question to stay in front")
        assert active() == PROMPT, active()

        # Keys for floating panes leave the question be.
        machine.fail("as-user rextile float")
        machine.fail("as-user rextile minimize")
        assert order() == [block_class(high), block_class(low), PROMPT], order()

        machine.send_chars("login\n")
        assert ended("float") == ("0", ""), ended("float")
        wait_for(lambda: not prompts(), "the question to close")

    with subtest("a question outlives the floating pane it was asked from"):
        focus(high)
        start("minimized", "rextile run branch")
        asked("prompt-minimized")
        [high_layer] = [
            l["layer_id"]
            for l in rex_call("session.view", ids)["windows"][0]["layers"]
            if l["blocks"][0]["block_id"] == high
        ]
        rex_call("session.set_layer_state", ids | {"layer_id": high_layer, "state": "minimized"})
        wait_for(lambda: block_class(high) not in order(), "the pane to minimize")
        wait_for(lambda: active() == PROMPT, "the question to keep the focus")
        machine.send_chars("login\n")
        assert ended("minimized") == ("0", ""), ended("minimized")
        rextile("kill floats")

    machine.succeed("as-user systemd-run --user --unit=attic attic-isolated")
    machine.wait_until_succeeds("test -S ${base.runtimeDir}/attic.sock", timeout=30 * PATIENCE)
    put = json.dumps({"host": {"label": "attic", "endpoints": ["${atticSocket}"]}})
    rex(f"api call hosts.put '{put}'")
    attic("new upstairs")
    upstairs = show("upstairs")

    with subtest("a link in another machine's pane opens here"):
        assert opens("https://example.com/") == "https://example.com/"

    with subtest("another machine's localhost is forwarded"):
        type_in(attic, upstairs, SERVE.format(port=3000))
        machine.fail("curl -sS --max-time 5 http://localhost:3000/")
        assert opens("http://localhost:3000/index.html") == "http://localhost:3000/index.html"
        assert page("http://localhost:3000/index.html") == "from-the-attic"

        # Again, it's the same forward.
        assert opens("http://localhost:3000/") == "http://localhost:3000/"
        assert forwards().count("active") == 1, forwards()

    with subtest("a port taken here is forwarded to another"):
        machine.succeed("as-user systemd-run --user --unit=busy python3 -m http.server 4000 --bind 127.0.0.1")
        type_in(attic, upstairs, SERVE.format(port=4000))
        opened = opens("http://localhost:4000/index.html")
        assert opened != "http://localhost:4000/index.html", opened
        assert page(opened) == "from-the-attic"

    with subtest("a sign-in comes back to the program, and its forward then ends"):
        before = forwards().count("active")
        type_in(attic, upstairs, SERVE.format(port=5000))
        login = "https://id.example.com/auth?redirect_uri=http%3A%2F%2Flocalhost%3A5000%2Fback"
        assert opens(login) == login
        assert page("http://localhost:5000/index.html") == "from-the-attic"
        type_in(attic, upstairs, "kill %3")
        wait_for(lambda: forwards().count("active") == before, "the sign-in's forward to end", 20)
        machine.fail("curl -sS --max-time 5 http://localhost:5000/")

    with subtest("another machine's file opens as a copy"):
        machine.succeed("as-user sh -c 'echo secret plans > \"/tmp/web/my [1] plans.txt\"'")
        copy = opens("/tmp/web/my [1] plans.txt")
        assert copy.endswith("/my [1] plans.txt") and not copy.startswith("/tmp/web"), copy
        assert machine.succeed(f"cat {shlex.quote(copy)}") == "secret plans\n"

    with subtest("another machine's program opens as its folder"):
        machine.succeed("as-user sh -c 'printf \"#!/bin/sh\\nid\\n\" > /tmp/web/run.sh'")
        folder = opens("/tmp/web/run.sh")
        assert not folder.startswith("/tmp/web"), folder
        machine.succeed(f"test -d {shlex.quote(folder)} && test -f {shlex.quote(folder)}/run.sh")

    with subtest("another machine can't start just any app"):
        code, said, opened = rex_open(attic, "${atticSocket}", upstairs, "slack://channel")
        assert code != "0" and "slack" in said and not opened, (code, said, opened)

    with subtest("a tab this machine's server runs on another forwards from that one"):
        rex("new relayed --host attic")
        relayed = show("relayed")
        type_in(rex, relayed, SERVE.format(port=6000))
        # Rex finds no owner here for a relayed block's program, though it does outside the VM.
        size = json.dumps({"session_id": listed("relayed")["session_id"], "block_id": relayed, "args": {}})
        pane = json.loads(rex(f"api call com.superlogical.terminal.size '{size}'"))["owner"]
        code, said, opened = rex_open(rex, f"${base.rexSocket} -C {pane}", relayed, "http://localhost:6000/")
        assert (code, opened) == ("0", "http://localhost:6000/"), said
        assert page(opened) == "from-the-attic"

    with subtest("the menu opens a pane's port here, and stops its forward"):
        type_in(attic, upstairs, SERVE.format(port=7000))
        ports = json.dumps({"session_id": listed("upstairs")["session_id"], "block_id": upstairs, "args": {}})
        listening = lambda: any(p["port"] == 7000 for p in json.loads(attic(f"api call com.superlogical.terminal.ports '{ports}'"))["ports"] or [])
        wait_for(listening, "the pane's program to listen")
        machine.fail("curl -sS --max-time 5 http://localhost:7000/")
        machine.succeed("rm -f /tmp/opened")
        menu("Open port", ":7000")
        machine.wait_until_succeeds("test -s /tmp/opened", timeout=20 * PATIENCE)
        assert machine.succeed("cat /tmp/opened").strip() == "http://localhost:7000/"
        assert page("http://localhost:7000/index.html") == "from-the-attic"

        menu("Stop forward", "localhost:7000")
        machine.wait_until_fails("curl -sS --max-time 5 http://localhost:7000/", timeout=20 * PATIENCE)

    with subtest("the menu adds and removes hosts"):
        def labels():
            return [h["label"] for h in rex_call("hosts.list", {})["hosts"]]

        def connected(label):
            return hosts().get(label, False)

        menu("Add host", "den ${atticSocket}")
        assert "den" in labels(), labels()
        wait_for(lambda: connected("den"), "the daemon to follow den")
        menu("Remove host", "den", "No")
        entries = machine.succeed("cat /tmp/menu-entries")
        assert "New session on den" in entries, entries
        assert "den" in labels(), labels()
        menu("Remove host", "den", "Yes")
        assert "den" not in labels(), labels()

    with subtest("forwards end with the daemon"):
        machine.succeed("as-user systemctl --user stop rextile")
        wait_for(lambda: forwards().count("active") == 0, "the forwards to end", 20)
        machine.fail("curl -sS --max-time 5 http://localhost:3000/")
  '';
}
