# The VM tests, by the name of their flake check.
{
  pkgs,
  rex,
  module,
  # Those of rextile-mount, for the drags.
  mountTests,
  # Those of rextile-wm, for the one with a real Hyprland.
  wmTests,
}:
let
  inherit (pkgs) lib;

  compositors = [
    "hyprland"
    "sway"
  ];

  # By what the names of their checks end with.
  tests = {
    arrange = ./arrange.nix;
    # Of DMS's own surfaces.
    dms = ./dms.nix;
    dms-menus = ./dms-menus.nix;
    drag = ./drag.nix;
    hosts = ./hosts.nix;
    hypr-client = ./hypr-client.nix;
    hyprland = ./hyprland.nix;
    mouse = ./mouse.nix;
    open = ./open.nix;
    rexkit = ./rexkit.nix;
    ssh = ./ssh.nix;
    sway = ./sway.nix;
    # What only a terminal does.
    term = ./term.nix;
    viewer = ./viewer.nix;
  };

  vmTest =
    file: args:
    let
      all = {
        inherit
          pkgs
          rex
          module
          mountTests
          wmTests
          ;
      }
      // args;
    in
    import file (builtins.intersectAttrs (lib.functionArgs (import file)) all);

  common = lib.genAttrs' compositors (
    compositor:
    lib.nameValuePair "vm-common-${compositor}" (vmTest ./common.nix { inherit compositor; })
  );
in
lib.mapAttrs' (end: file: lib.nameValuePair "vm-${end}" (vmTest file { })) tests // common
