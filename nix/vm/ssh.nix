# NixOS VM test: the sessions of another machine, reached over SSH. Run with
# `nix build .#checks.x86_64-linux.vm-ssh -L`.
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
  keys = import "${pkgs.path}/nixos/tests/ssh-keys.nix" pkgs;
in
pkgs.testers.runNixOSTest {
  name = "rextile-vm-ssh";

  nodes.machine = {
    imports = [ base.machine ];
    services.rextile = {
      enable = true;
      settings = {
        server = base.rexSocket;
        spawn_timeout_secs = 300;
      };
    };
  };

  nodes.studio = {
    services.openssh.enable = true;
    environment.systemPackages = [
      rex
      pkgs.python3
    ];
    users.users.alice = {
      isNormalUser = true;
      # Its Rex server outlives each login.
      linger = true;
      openssh.authorizedKeys.keys = [ keys.snakeOilEd25519PublicKey ];
    };
  };

  testScript = ''
    import shlex

    ${base.prelude}
    STUDIO = "ssh://alice@studio"

    def studio_rex(args):
        return machine.succeed(f"as-user rex -S {STUDIO} --autostart=false {args}")

    def logged(text):
        machine.wait_until_succeeds(f"journalctl -b | grep -F {shlex.quote(text)}", timeout=30 * PATIENCE)

    def titled(window, disconnected):
        test = 'test("disconnected"; "i")' + ("" if disconnected else " | not")
        machine.wait_until_succeeds(
            f"as-user hyprctl clients -j | jq -e '.[] | select(.class == \"{window}\")"
            f" | select(.title | test(\"rextile pane\") | not) | select(.title | {test})'",
            timeout=60 * PATIENCE,
        )

    def typed(command, file):
        """Types in the focused window until the command has written `file` on the other machine."""
        def ran():
            machine.send_chars(command + "\n")
            time.sleep(2)
            return studio.execute(f"test -s {file}")[0] == 0
        wait_for(ran, file, 30)

    start_session()
    wait_for_daemon()
    studio.wait_for_unit("sshd.service")
    machine.succeed(
        "as-user mkdir -m 700 -p /home/alice/.ssh",
        "install -o alice -m 600 ${keys.snakeOilEd25519PrivateKey} /home/alice/.ssh/id_ed25519",
    )
    put = json.dumps({"host": {"label": "studio", "endpoints": [STUDIO]}})
    rex(f"api call hosts.put '{put}'")

    with subtest("an unknown host key is refused, and the reason logged"):
        logged("can't reach studio: ")
        logged("Host key verification failed.")

    with subtest("a machine without a running server is said to have none, and isn't given one"):
        machine.succeed("as-user ssh -o StrictHostKeyChecking=accept-new studio true")
        logged("no Rex server is running")

    with subtest("its sessions show once its server runs"):
        machine.succeed("as-user ssh studio rex server start")
        studio_rex("new upstairs")
        wait_for(lambda: listed("upstairs") is not None, "upstairs", 30)
        rextile("show upstairs")
        block = listed("upstairs")["windows"][0]["blocks"][0]["block_id"]
        window = block_class(block)
        titled(window, disconnected=False)

    with subtest("what is typed runs there"):
        typed("hostname > /tmp/ran", "/tmp/ran")
        assert studio.succeed("cat /tmp/ran").strip() == "studio"

    with subtest("its localhost is forwarded"):
        serve = "python3 -m http.server 3000 --bind 127.0.0.1 -d /etc & sleep 2"
        studio_rex(f"send -b {block} --submit {shlex.quote(serve)}")
        studio.wait_for_open_port(3000, "127.0.0.1")
        opening = "rex open http://localhost:3000/hostname"
        studio_rex(f"send -b {block} --submit {shlex.quote(opening)}")
        machine.wait_until_succeeds("grep -Fx http://localhost:3000/hostname /tmp/opened", timeout=30 * PATIENCE)
        assert machine.succeed("curl -sS --max-time 5 http://localhost:3000/hostname").strip() == "studio"

    with subtest("its windows outlast a lost network"):
        studio.block()
        titled(window, disconnected=True)
        studio.unblock()
        titled(window, disconnected=False)
        typed("hostname > /tmp/again", "/tmp/again")

    with subtest("its windows outlast its sshd's sessions"):
        studio.succeed("pkill -f 'sshd.*: alice'")
        typed("hostname > /tmp/later", "/tmp/later")
        titled(window, disconnected=False)
  '';
}
