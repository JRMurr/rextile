# NixOS VM test: panes and the daemon while Rex servers come and go, here and on other machines. Run
# with `nix build .#checks.x86_64-linux.vm-hosts -L`.
{
  pkgs,
  rex,
  module,
  terminal,
}:
let
  base = import ./hyprland-base.nix {
    inherit
      pkgs
      rex
      module
      terminal
      ;
  };
  inherit (base)
    runtimeDir
    rexSocket
    menuConfig
    atticSocket
    ;

  # A second server, as another machine's would be; reached over its socket.
  atticServer = pkgs.writeShellScriptBin "attic-server" ''
    mkdir -p /tmp/attic/state
    : > /tmp/attic/init.lua
    exec rex server run --listen "${atticSocket}" --state-dir /tmp/attic/state \
      --extra-listen http://127.0.0.1:${toString atticHttpPort} --allow-anonymous \
      --config /tmp/attic/init.lua
  '';
  # Actions of the local server's file that work on panes of the host.
  actions = pkgs.writeText "init.lua" ''
    rex.action {
      name = "open_beside",
      title = "Open Beside",
      run = function(ctx)
        local _, err = rex.session.new_split{
          anchor_id = ctx.block_id,
          direction = "horizontal",
          side = "after",
          focus = true,
          layout = rex.layout.block{
            flavor = "com.superlogical.terminal.shell",
            options = { command = { "top" } },
          },
        }
        if err then error(err) end
      end,
    }
    rex.action {
      name = "make_on_attic",
      title = "Make on Attic",
      run = function()
        local attic = assert(rex.server("attic"))
        local _, err = attic.session.create{ label = "made-by-action" }
        if err then error(err) end
      end,
    }
  '';
  # Its plain HTTP listener behind TLS, as Tailscale Serve puts a tailnet server.
  atticHttpPort = 8080;
  atticTlsPort = 8443;
  atticName = "attic.test";
  atticCerts = pkgs.runCommand "attic-certs" { nativeBuildInputs = [ pkgs.openssl ]; } ''
    mkdir $out
    openssl req -x509 -newkey rsa:2048 -nodes -keyout ca.key -out $out/ca.pem -days 3650 \
      -subj /CN=rextile-test-ca
    openssl req -newkey rsa:2048 -nodes -keyout $out/key.pem -out server.csr -subj /CN=${atticName}
    printf 'subjectAltName=DNS:${atticName}\n' > ext
    openssl x509 -req -in server.csr -CA $out/ca.pem -CAkey ca.key -CAcreateserial \
      -out $out/cert.pem -days 3650 -extfile ext
  '';
  atticTls = pkgs.writeShellScriptBin "attic-tls" ''
    exec socat OPENSSL-LISTEN:${toString atticTlsPort},cert=${atticCerts}/cert.pem,key=${atticCerts}/key.pem,verify=0,fork,reuseaddr \
      TCP:127.0.0.1:${toString atticHttpPort}
  '';
in
pkgs.testers.runNixOSTest {
  name = "rextile-vm-hosts-${terminal}";

  nodes.machine = {
    imports = [ base.machine ];

    security.pki.certificateFiles = [ "${atticCerts}/ca.pem" ];
    networking.hosts."127.0.0.1" = [ atticName ];

    environment.systemPackages = [
      pkgs.socat
      atticServer
      atticTls
      pkgs.iptables
      pkgs.openssl
    ];
  };

  testScript = ''
    ${base.prelude}
    start_session()
    wait_for_daemon()

    DISCONNECTED = "[disconnected] "

    def our_clients(field):
        """A field of each of our windows, by block."""
        clients = json.loads(machine.succeed("as-user hyprctl clients -j"))
        return {
            "block:" + c["class"].removeprefix("dev.rextile.b"): c[field]
            for c in clients
            if c["class"].startswith("dev.rextile.b")
        }

    def daemon_pid():
        return machine.succeed("as-user systemctl --user show -p MainPID --value rextile").strip()

    def connected():
        return listing()["connected"]

    with subtest("a Rex restart keeps the daemon and its windows, and the panes come back"):
        rex("new survivor")
        machine.wait_until_succeeds("as-user rextile ls | grep -q survivor", timeout=10 * PATIENCE)
        rextile("show survivor")
        block = tab("survivor")["blocks"][0]
        wait_for(lambda: block in our_clients("address"), "the pane", 30)
        windows, daemon = our_clients("address"), daemon_pid()

        machine.succeed("as-user systemctl --user stop rex-server")
        wait_for(lambda: our_clients("title")[block].startswith(DISCONNECTED), "the pane to show it's disconnected")
        wait_for(lambda: not connected(), "the daemon to notice")
        assert "survivor" in rextile("ls")
        assert our_clients("address") == windows, (our_clients("address"), windows)
        # Typed while away: dropped, not held for whatever runs once Rex is back.
        focus(block)
        machine.send_chars("echo typed-while-away\n")

        machine.succeed("as-user systemd-run --user --unit=rex-server rex-server")
        wait_for(connected, "the daemon to reconnect", 30)
        wait_for(lambda: not our_clients("title")[block].startswith(DISCONNECTED), "the pane to reconnect", 30)
        assert our_clients("address") == windows, (our_clients("address"), windows)
        assert daemon_pid() == daemon, (daemon_pid(), daemon)
        # It claimed its block again, so its size applies.
        size = rex_call("com.superlogical.terminal.size", {
            "session_id": session_id("survivor"), "block_id": block, "args": {},
        })
        assert size.get("owner"), size

        focus(block)
        machine.send_chars("echo typed-once-back\n")
        machine.wait_until_succeeds(f"as-user rex -S ${rexSocket} --autostart=false capture -b {block} | grep -q '^typed-once-back'", timeout=10 * PATIENCE)
        assert "typed-while-away" not in rex(f"capture -b {block}")

        rex("kill survivor")
        wait_for(lambda: block not in our_clients("address"), "the pane to close")

    with subtest("a host's sessions show beside local ones, and outlast it going away"):
        machine.succeed("as-user systemd-run --user --unit=attic attic-server")
        machine.wait_until_succeeds("test -S ${runtimeDir}/attic.sock", timeout=30 * PATIENCE)
        host = rex_call("hosts.put", {"host": {"label": "attic", "endpoints": ["${atticSocket}"]}})["host"]
        attic("new upstairs")
        wait_for(lambda: (listed("upstairs") or {}).get("host") == "attic", "the host's session", 30)
        wait_for(lambda: hosts() == {"attic": True}, "the host to connect")
        assert "upstairs @ attic" in rextile("ls"), rextile("ls")

        # Sessions and tabs made through rextile land on the host.
        rextile("new made --host attic")
        assert listed("made")["host"] == "attic", listed("made")
        assert "made" in attic("ls"), attic("ls")
        rextile("new-tab made")
        assert len(listed("made")["windows"]) == 2, listed("made")
        rextile("kill made")
        wait_for(lambda: listed("made") is None, "the host's session to go")
        machine.fail("as-user rextile new lost --host nowhere")

        # A block the local server runs on the host comes through the local server.
        rex("new relayed --host attic")
        wait_for(lambda: listed("relayed") is not None, "the relayed session", 30)
        assert listed("relayed")["host"] == "attic" and listed("relayed")["relayed"], listed("relayed")
        assert "relayed @ attic" in rextile("ls"), rextile("ls")
        rextile("show relayed")
        relayed = listed("relayed")["windows"][0]["blocks"][0]["block_id"]
        wait_for(lambda: relayed in our_clients("address"), "the relayed pane", 30)
        wait_for(lambda: not our_clients("title")[relayed].startswith(DISCONNECTED), "the relayed pane to connect", 30)

        # Its new tabs and splits run on the host too.
        rextile("new-tab relayed")
        tabbed = listed("relayed")["windows"][1]["blocks"][0]["block_id"]
        wait_for(lambda: tabbed in our_clients("address"), "the new tab's pane", 30)
        focus(tabbed)
        rextile("split")
        view = rex_call("session.view", {"session_id": session_id("relayed")})
        placed = [b.get("host") for w in view["windows"] for l in w["layers"] for b in l["blocks"]]
        assert len(placed) == 3 and len(set(placed)) == 1 and placed[0], placed
        rex("kill relayed")
        wait_for(lambda: relayed not in our_clients("address"), "the relayed pane to close")

        rextile("show upstairs")
        block = listed("upstairs")["windows"][0]["blocks"][0]["block_id"]
        wait_for(lambda: block in our_clients("address"), "the host's pane", 30)
        window = our_clients("address")[block]
        size = json.loads(attic(f"api call com.superlogical.terminal.size '{json.dumps({'session_id': listed('upstairs')['session_id'], 'block_id': block, 'args': {}})}'"))
        assert size.get("owner"), size

        # An action of the local server's file, on the host's pane.
        machine.succeed("cp ${actions} /tmp/rex/init.lua")
        rex("config reload")
        focus(block)
        rextile("run open_beside")
        wait_for(lambda: len(listed("upstairs")["windows"][0]["blocks"]) == 2, "the pane beside it")
        beside = next(b["block_id"] for b in listed("upstairs")["windows"][0]["blocks"] if b["block_id"] != block)
        wait_for(lambda: beside in our_clients("address"), "its window", 30)
        machine.wait_until_succeeds(f"as-user rex -S ${atticSocket} --autostart=false capture -b {beside} | grep -q Tasks:", timeout=10 * PATIENCE)
        focus(block)
        rextile("run make_on_attic")
        assert "made-by-action" in attic("ls"), attic("ls")
        focus(beside)
        rextile("close")
        wait_for(lambda: beside not in our_clients("address"), "its window to close")
        focus(block)

        machine.succeed("as-user systemctl --user stop attic")
        wait_for(lambda: our_clients("title")[block].startswith(DISCONNECTED), "the host's pane to show it's disconnected")
        wait_for(lambda: hosts() == {"attic": False}, "the daemon to notice")
        assert connected(), "the local server is still there"
        machine.wait_until_succeeds("as-user journalctl --user -u rextile -o cat | grep -q \"can't reach attic\"", timeout=10 * PATIENCE)

        # Started again while the host is away, the daemon keeps the host's window.
        machine.succeed("as-user systemctl --user restart rextile")
        wait_for(connected, "the daemon to reconnect", 30)
        time.sleep(3 * SLOW)
        assert our_clients("address").get(block) == window, our_clients("address")

        machine.succeed("as-user systemd-run --user --unit=attic attic-server")
        wait_for(lambda: hosts() == {"attic": True}, "the host to reconnect", 30)
        wait_for(lambda: not our_clients("title")[block].startswith(DISCONNECTED), "the host's pane to reconnect", 30)
        assert our_clients("address").get(block) == window, our_clients("address")

        rex_call("hosts.remove", {"id": host["id"]})
        wait_for(lambda: block not in our_clients("address"), "the removed host's pane to close")
        assert listed("upstairs") is None
        machine.succeed("as-user systemctl --user stop attic")

    TLS_PORT = ${toString atticTlsPort}

    def drop_network(action):
        """Packets to and from the TLS port vanish, as when a network goes; nothing closes."""
        machine.succeed(f"iptables -{action} INPUT -p tcp --dport {TLS_PORT} -j DROP")
        machine.succeed(f"iptables -{action} OUTPUT -p tcp --sport {TLS_PORT} -j DROP")

    with subtest("a host over TLS stays up while idle, and comes back after the network drops"):
        machine.succeed("as-user systemd-run --user --unit=attic attic-server")
        machine.succeed("as-user systemd-run --user --unit=attic-tls attic-tls")
        machine.wait_until_succeeds(f"as-user sh -c 'echo | timeout 2 openssl s_client -connect ${atticName}:{TLS_PORT} -verify_return_error' 2>/dev/null | grep -q 'Verify return code: 0'", timeout=30 * PATIENCE)
        host = rex_call("hosts.put", {"host": {"label": "attic", "endpoints": [f"${atticName}:{TLS_PORT}"]}})["host"]
        attic("new overtls")
        wait_for(lambda: (listed("overtls") or {}).get("host") == "attic", "the host's session", 30)
        wait_for(lambda: hosts() == {"attic": True}, "the host to connect")

        rextile("show overtls")
        block = listed("overtls")["windows"][0]["blocks"][0]["block_id"]
        wait_for(lambda: block in our_clients("address"), "the host's pane", 30)
        wait_for(lambda: not our_clients("title")[block].startswith(DISCONNECTED), "the pane to connect", 30)

        # Longer than a connection may stay silent: Rex's pongs keep it up.
        time.sleep(20)
        assert hosts() == {"attic": True}, hosts()
        assert not our_clients("title")[block].startswith(DISCONNECTED), our_clients("title")

        drop_network("I")
        wait_for(lambda: our_clients("title")[block].startswith(DISCONNECTED), "the pane to notice", 40)
        wait_for(lambda: hosts() == {"attic": False}, "the daemon to notice", 40)
        drop_network("D")
        wait_for(lambda: hosts() == {"attic": True}, "the host to reconnect", 30)
        wait_for(lambda: not our_clients("title")[block].startswith(DISCONNECTED), "the pane to reconnect", 30)

        rex_call("hosts.remove", {"id": host["id"]})
        wait_for(lambda: block not in our_clients("address"), "the removed host's pane to close")
        machine.succeed("as-user systemctl --user stop attic attic-tls")

    with subtest("without the daemon the menu says offline at once"):
        machine.succeed("as-user systemd-run --user --unit=watch rextile watch")
        machine.succeed("as-user systemctl --user stop rextile")
        started = time.monotonic()
        # The daemon's settings went with it.
        menu("Rex offline", flags="--config ${menuConfig}")
        elapsed = time.monotonic() - started
        assert elapsed < 5 * SLOW, elapsed
        assert "Rex offline" in machine.succeed("cat /tmp/menu-entries")
        # A reader learns that the daemon is gone, and can start it again.
        machine.wait_until_fails("as-user systemctl --user is-active watch", timeout=10 * PATIENCE)

    with subtest("a pane window that never opens is logged with its command"):
        machine.succeed(
            "printf 'server = \"${rexSocket}\"\\nterminal = \"no-such-terminal\"\\nspawn_timeout_secs = 2\\n' > /tmp/broken.toml"
        )
        machine.succeed("as-user systemd-run --user --unit=broken rextile daemon --config /tmp/broken.toml")
        wait_for_daemon()
        rextile("new never-opens")
        machine.wait_until_succeeds(
            "as-user journalctl --user -u broken -o cat | grep \"window didn't open\" | grep -q no-such-terminal",
            timeout=30 * PATIENCE,
        )
        machine.succeed("as-user systemctl --user stop broken")
  '';
}
