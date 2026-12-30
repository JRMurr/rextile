# The VM tests, by the name of their flake check: most run with every terminal.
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

  # By what the names of its checks start with.
  terminals = {
    vm = "ghostty";
    vm-term = "rextile-term";
  };

  compositors = [
    "hyprland"
    "sway"
  ];

  # By what the names of their checks end with.
  tests = {
    arrange = ./arrange.nix;
    drag = ./drag.nix;
    hosts = ./hosts.nix;
    hyprland = ./hyprland.nix;
    mouse = ./mouse.nix;
    open = ./open.nix;
    rexkit = ./rexkit.nix;
    ssh = ./ssh.nix;
    sway = ./sway.nix;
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

  matrix = lib.concatMapAttrs (
    start: terminal:
    lib.mapAttrs' (
      end: file: lib.nameValuePair "${start}-${end}" (vmTest file { inherit terminal; })
    ) tests
    // lib.genAttrs' compositors (
      compositor:
      lib.nameValuePair "${start}-common-${compositor}" (
        vmTest ./common.nix { inherit compositor terminal; }
      )
    )
  ) terminals;
in
matrix
// {
  # Of DMS's own surfaces, which no terminal changes.
  vm-dms = vmTest ./dms.nix { terminal = terminals.vm; };
  vm-dms-menus = vmTest ./dms-menus.nix { terminal = terminals.vm; };
  vm-hypr-client = vmTest ./hypr-client.nix { };
  # What only rextile-term does.
  vm-term = vmTest ./term.nix { };
}
