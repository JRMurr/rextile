# Bombadil doing random things to rextile-term's windows, in a VM. No check: it finds what it finds.
# Run with `dev fuzz`.
{
  pkgs,
  rex,
  module,
  bombadil,
}:
let
  base = import ./base.nix {
    inherit pkgs rex module;
    terminal = "rextile-term";
  };

  bombadilBin = pkgs.runCommand "bombadil" { } ''
    install -Dm755 ${bombadil} $out/bin/bombadil
  '';

  user = "alice";
in
pkgs.testers.runNixOSTest {
  name = "rextile-vm-fuzz";

  nodes.machine = {
    imports = [ base.machine ];
    services.rextile = {
      enable = true;
      settings = {
        server = base.rexSocket;
        # Past it the daemon launches a pane again, which a busy host alone can bring about.
        spawn_timeout_secs = 60;
      };
    };
    # Tells of crashes in the journal, which the driver reads.
    systemd.coredump.enable = true;
    users.users.${user}.extraGroups = [ "systemd-journal" ];
    environment.systemPackages = [
      bombadilBin
      pkgs.grim
      pkgs.procps
      pkgs.python3
      pkgs.wtype
    ];
  };

  testScript = ''
    import os

    ${base.prelude}

    # From `dev fuzz`: what Bombadil is to do, and the trace of an earlier run that it is to go by.
    ARGS = os.environ["FUZZ_ARGS"]
    TRACE = os.environ.get("FUZZ_TRACE")
    VIOLATED = 2

    start_session()
    wait_for_daemon()
    machine.succeed("as-user mkdir -p /tmp/traces")
    if TRACE:
        machine.copy_from_host(TRACE, "/tmp/earlier.bin")
        machine.succeed("chmod a+r /tmp/earlier.bin")
    status, _ = machine.execute(
        "as-user env REX_SOCKET=${base.rexSocket} bombadil external"
        f" {ARGS} --specification ${./fuzz}/panes.spec.ts --output-path /tmp/traces/run.bin"
        " -- python3 ${./fuzz}/driver.py > /tmp/traces/log 2>&1",
        timeout=None,
    )
    print(machine.succeed("cat /tmp/traces/log"))
    machine.copy_from_machine("/tmp/traces")
    assert status in (0, VIOLATED), f"bombadil ended with {status}"
    assert status != VIOLATED, "a property was violated"
  '';
}
