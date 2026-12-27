# Runs the ignored tests that drive a real Hyprland. The build sandbox has no GPU, which Hyprland
# needs even without a screen; the VM's is virtual.
{
  pkgs,
  rex,
  module,
  # Those of rextile-wm.
  wmTests,
}:
let
  base = import ./base.nix {
    inherit pkgs rex module;
    terminal = "ghostty";
  };
in
pkgs.testers.runNixOSTest {
  name = "rextile-hypr-client";

  nodes.machine = {
    imports = [ base.machine ];
    environment.systemPackages = [ pkgs.foot ];
  };

  testScript = ''
    ${base.prelude}
    machine.wait_until_succeeds("as-user hyprctl monitors | grep Monitor", timeout=30 * PATIENCE)

    # A case takes seconds here: fewer than on sway.
    ran = machine.succeed(
        "for tests in ${wmTests}/tests/*; do as-user env HEGEL_TEST_CASES=60 $tests --ignored hypr:: 2>&1 || exit 1; done"
    )
    assert "1 passed" in ran, ran
  '';
}
