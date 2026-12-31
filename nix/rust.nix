# The Rust crates, each a derivation of its own by way of crate2nix: a build redoes only the
# crates that changed. `dev crates` writes crates/Cargo.nix again after Cargo.lock changes.
{
  /**
    type: pkgs :: Pkgs
  */
  pkgs,
  crate2nix,
  # Offline libghostty-vt inputs (nix/ghostty.nix).
  ghostty,
  # The pinned Rex, which its stand-in is held against.
  rex,
}:

let
  lib = pkgs.lib;
  toolchain = pkgs.rust-bin.fromRustupToolchainFile ../rust-toolchain.toml;
  tools = import "${crate2nix}/tools.nix" { inherit pkgs; };

  gpui = import ./gpui.nix { inherit pkgs; };

  # A crate's tests, with the other files that they read.
  withFiles = crate: files: {
    test.build.src = lib.fileset.toSource {
      root = ../.;
      fileset = lib.fileset.unions ([ (../crates + "/${crate}") ] ++ files);
    };
    test.build.workspaceMember = "crates/${crate}";
  };

  workspace = pkgs.callPackage ../crates/Cargo.nix {
    crate2nixLib = tools;
    crate2nixConfig = {
      baseConfig = "0.16";
      # A member gets the features it needs, whatever the others turn on.
      featureUnification = "package";
      toolchain.package = _: toolchain;

      localCrates.checks = {
        # Below: the tests need a process each.
        tests.enable = false;
        fmt.enable = true;
        clippy.enable = true;
        clippy.tests = true;
      };

      crates.ghostty-vt-sys = ghostty.inputs;
      # It looks for Lua's source where it was compiled itself, which is gone by then.
      crates.lua-src = {
        preConfigure = ''
          substituteInPlace src/lib.rs \
            --replace-fail 'env!("CARGO_MANIFEST_DIR")' "\"$lib/share\""
        '';
        postInstall = "mkdir -p $lib/share && cp -r lua-* $lib/share/";
      };
      # For `rng_seed` in the daemon's simulated tests.
      crates.tokio.test.build.extraRustcOpts = [
        "--cfg"
        "tokio_unstable"
      ];
      # For cargo, which can't tell tests apart.
      dotCargoConfig = false;
      # Its random order gives exr another hash each build, and crates of two builds, as CI's cache
      # may hold, don't fit together.
      crates.multiversion-macros.preConfigure = ''
        substituteInPlace src/dispatcher.rs --replace-fail HashMap BTreeMap
      '';
      crates.yeslogic-fontconfig-sys = {
        nativeBuildInputs = [ pkgs.pkg-config ];
        buildInputs = [ pkgs.fontconfig ];
      };
      crates.rextile-term.buildInputs = gpui.libraries;
      crates.rextile = withFiles "rextile" [
        ../docs/config.md
        ../docs/config.schema.json
        ../docs/types
      ];
      crates.rextile-vt = withFiles "rextile-vt" [ ../fixtures ];
      crates.rextile-wm = withFiles "rextile-wm" [ ../fixtures ];
    };
  };
  members = workspace.workspaceMembers;

  tests =
    crate: args:
    import ./rust-tests.nix (
      {
        inherit pkgs;
        name = "${crate}-tests";
        member = members.${crate};
        attrs.HEGEL_TEST_CASES = "10000";
      }
      // args
    );
in
{
  inherit gpui;
  rust-shell = toolchain.override {
    extensions = [
      "rust-src"
      "rust-analyzer"
    ];
  };
  # Writes crates/Cargo.nix.
  crate2nix = tools.internal.crate2nix;
  binary = members.rextile.build;
  mount = members.rextile-mount.build;
  # With where to find what it loads, which the build would strip as unused.
  term = pkgs.runCommand "rextile-term" { nativeBuildInputs = [ pkgs.patchelf ]; } ''
    install -Dm755 -t $out/bin ${members.rextile-term.build}/bin/rextile-term
    patchelf --add-rpath ${lib.makeLibraryPath gpui.loaded} $out/bin/rextile-term
  '';
  mountTests = members.rextile-mount.testBuildOnly;
  wmTests = members.rextile-wm.testBuildOnly;
  checks =
    workspace.checks
    // {
      rex-client-tests = tests "rex-client" { };
      rextile-mount-tests = tests "rextile-mount" { };
      rextile-ipc-tests = tests "rextile-ipc" { };
      rextile-term-tests = tests "rextile-term" { };
      rextile-tests = tests "rextile" { };
      rextile-vt-tests = tests "rextile-vt" { };
      rextile-wm-tests = tests "rextile-wm" { };
    }
    // lib.optionalAttrs pkgs.stdenv.isLinux {
      rextile-rex = tests "rextile" {
        name = "rextile-rex";
        select = "--ignored";
        attrs = {
          nativeBuildInputs = [ rex ];
          # They set their own number of cases.
          preRun = "export HOME=$TMPDIR";
        };
      };
      term-rex = tests "rextile-term" {
        name = "term-rex";
        select = "--ignored";
        attrs = {
          nativeBuildInputs = [ rex ];
          preRun = "export HOME=$TMPDIR";
        };
      };
      sway-client = tests "rextile-wm" {
        name = "sway-client";
        select = "--ignored sway::";
        # One sway for all of them: one after another.
        jobs = "1";
        attrs = import ./sway-client.nix { inherit pkgs; };
      };
    };
}
