# Bombadil doing random things to rextile-term's windows, in a VM. No check: it finds what it finds.
# Run with `dev fuzz`.
{
  pkgs,
  rex,
  module,
  bombadil,
  # The package of rextile-term.
  term,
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
  python = pkgs.python3.withPackages (ps: [ ps.evdev ]);

  # rextile-term, writing down what it says and how it ends. Its options come from the module.
  watched =
    term:
    pkgs.writeShellScriptBin "rextile-term" ''
      ${pkgs.lib.getExe' term "rextile-term"} "$@" 2>> /tmp/term/said &
      pid=$!
      wait $pid
      echo "$pid $?" >> /tmp/term/ended
    '';
in
pkgs.testers.runNixOSTest {
  name = "rextile-vm-fuzz";
  # In seconds. The default of an hour would end the nightly run before its traces are copied.
  globalTimeout = 2 * 60 * 60;

  nodes.machine = {
    imports = [ base.machine ];
    services.rextile = {
      enable = true;
      term.package = watched term;
      settings = {
        server = base.rexSocket;
        # Past it the daemon launches a pane again, which a busy host alone can bring about.
        spawn_timeout_secs = 60;
      };
    };
    # Rex takes no uploads when the disk has little room left.
    virtualisation.diskSize = 4096;
    # For the driver's keyboard and mouse.
    hardware.uinput.enable = true;
    users.users.${user}.extraGroups = [ "uinput" ];
    environment.systemPackages = [
      bombadilBin
      pkgs.grim
      pkgs.procps
      python
      pkgs.wl-clipboard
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
    machine.succeed("as-user mkdir -p /tmp/traces /tmp/term /home/alice/.config/ghostty")
    machine.succeed("as-user cp ${./fuzz}/ghostty-config /home/alice/.config/ghostty/config")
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
