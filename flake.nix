{
  inputs = {
    nixpkgs.url = "github:nixos/nixpkgs/nixos-unstable";
    flake-utils.url = "github:numtide/flake-utils";
    rust-overlay = {
      url = "github:oxalica/rust-overlay";
      inputs.nixpkgs.follows = "nixpkgs";
    };
    # Its sources only: its flake's own inputs are for its development.
    crate2nix = {
      url = "github:nix-community/crate2nix/0.16.0";
      flake = false;
    };
    flake-compat = {
      url = "github:edolstra/flake-compat";
      flake = false;
    };
    # Zig for building libghostty-vt (ghostty-vt crate); see nix/ghostty.nix.
    zig = {
      url = "github:mitchellh/zig-overlay";
      inputs.nixpkgs.follows = "nixpkgs";
    };
    # Rex beta, snapshot channel. Lock pins the immutable release URL.
    rex = {
      url = "https://pkgs.superlogical.com/rex/nix/snapshot.tar.gz";
      inputs.nixpkgs.follows = "nixpkgs";
    };
    # Only for checks.hm-module.
    home-manager = {
      url = "github:nix-community/home-manager";
      inputs.nixpkgs.follows = "nixpkgs";
    };
    nargs = {
      url = "github:JRMurr/nargs";
      inputs.nixpkgs.follows = "nixpkgs";
    };
    # Only for `dev fuzz`. The released binary, which is static: its flake would build it.
    bombadil = {
      url = "file+https://github.com/antithesishq/bombadil/releases/download/v0.9.0/bombadil-x86_64-linux";
      flake = false;
    };
  };

  outputs =
    {
      self,
      nixpkgs,
      flake-utils,
      rust-overlay,
      crate2nix,
      zig,
      nargs,
      rex,
      home-manager,
      bombadil,
      ...
    }:
    {
      nixosModules.default = import ./nix/modules/nixos.nix { inherit self; };
      homeManagerModules.default = import ./nix/modules/home-manager.nix { inherit self; };
    }
    // flake-utils.lib.eachDefaultSystem (
      system:
      let
        overlays = [ (import rust-overlay) ];
        /**
          type: pkgs :: Pkgs
        */
        pkgs = import nixpkgs { inherit system overlays; };
        ghostty = import ./nix/ghostty.nix {
          inherit pkgs;
          zig = zig.packages.${system}."0.17.1";
        };
        rustAttrs = import ./nix/rust.nix {
          inherit
            pkgs
            crate2nix
            ghostty
            ;
          rex = rex.packages.${system}.rex;
        };
        docs = import ./nix/docs.nix {
          inherit pkgs;
          inherit (rustAttrs) binary;
        };
      in
      {
        formatter = pkgs.nixfmt;

        devShells.default = pkgs.mkShell ({
          # `packages` (nativeBuildInputs) puts dev's share/ on XDG_DATA_DIRS,
          # which is how shells find its completions under direnv.
          packages = [
            (nargs.lib.mkCli pkgs {
              name = "dev";
              file = "scripts/commands.nix";
            })
          ];
          buildInputs = [
            rustAttrs.rust-shell
            pkgs.cargo-nextest
            # For `dev crates`: it hashes the crates that come from git.
            pkgs.nix-prefetch-git
            pkgs.nixfmt
          ]
          ++ ghostty.inputs.nativeBuildInputs
          ++ ghostty.inputs.buildInputs
          ++ rustAttrs.gpui.libraries;

          # tix stubs for scripts/commands.nix, pinned to the locked nargs (see tix.toml).
          shellHook = ''
            mkdir -p .nargs
            ln -sfn ${nargs}/nargs.tix .nargs/nargs.tix
          '';
        });

        packages.default = import ./nix/package.nix {
          inherit pkgs;
          inherit (rustAttrs) binary;
        };
        packages.crate2nix = rustAttrs.crate2nix;
        packages.docs = docs.site;
        packages.mount = rustAttrs.mount;
        packages.term = rustAttrs.term;
        # Not a check, which `dev vm` would run too.
        packages.vm-fuzz = import ./nix/vm/fuzz.nix {
          inherit pkgs bombadil;
          inherit (rustAttrs) term;
          rex = rex.packages.${system}.rex;
          module = self.nixosModules.default;
        };

        checks =
          rustAttrs.checks
          // {
            docs = docs.check;
            live-vm-tests = pkgs.runCommand "live-vm-tests" { nativeBuildInputs = [ pkgs.python3 ]; } ''
              cd ${./nix/vm/live}
              python3 -B -m unittest
              touch $out
            '';
          }
          // pkgs.lib.optionalAttrs pkgs.stdenv.isLinux (
            import ./nix/vm {
              inherit pkgs;
              inherit (rustAttrs) mountTests wmTests;
              rex = rex.packages.${system}.rex;
              module = self.nixosModules.default;
            }
            // {
              hm-module = import ./nix/modules/home-manager-test.nix {
                inherit pkgs home-manager;
                module = self.homeManagerModules.default;
              };
            }
          );
      }
    );
}
