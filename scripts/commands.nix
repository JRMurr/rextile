# Dev commands, run with `dev <command> [args]` (see github.com/JRMurr/nargs).
# Toolchain commands (cargo, nix) come from the dev shell's PATH.
{
  inputs,
  pkgs,
  command,
  ...
}:
let
  # Pinned by flake.lock; `rex` on PATH stays the user's own, for their real server.
  rex = "${inputs.rex.packages.${pkgs.stdenv.hostPlatform.system}.rex}/bin/rex";
  jq = "${pkgs.jq}/bin/jq";

  # Throwaway Rex server, isolated from the user's own: own socket, state and empty config.
  devRexDir = "target/dev-rex";
  devRexSocket = "unix://$PWD/${devRexDir}/server.sock";
  rexSetup = ''
    mkdir -p ${devRexDir}/state
    : > ${devRexDir}/init.lua
  '';
  rexServer = "${rex} server run --listen \"${devRexSocket}\" --state-dir ${devRexDir}/state --restore=false --config ${devRexDir}/init.lua";

  # Nested Hyprland, isolated from the host session. Its own XDG_RUNTIME_DIR keeps its sockets
  # and the daemon's apart from the host's, and puts the host's systemd user manager out of
  # reach. The name is short: Hyprland's socket paths under it must fit in 108 bytes.
  hyprland = "${pkgs.hyprland}/bin/Hyprland";
  nestRuntime = "\${XDG_RUNTIME_DIR:?}/rxt";
  nestDir = "target/dev-nest";

  # Runs inside the nest: Rex if asked, Hyprland, then the daemon in the foreground. The nest
  # ends when the daemon does, and the daemon ends when Hyprland does.
  insideNest = pkgs.writeShellScript "inside-nest" ''
    set -euo pipefail
    if [[ $NEST_REX == start ]]; then
      ${rexSetup}
      # Nothing answered on it: left by a server that died. The wait below must not see it.
      rm -f ${devRexDir}/server.sock
      ${rexServer} > ${nestDir}/rex.log 2>&1 &
    fi
    ${hyprland} -c ${nestDir}/hyprland.lua > ${nestDir}/hyprland.log 2>&1 &
    hyprland=$!

    until sig=$(ls "$XDG_RUNTIME_DIR/hypr" 2>/dev/null) && [[ -S $XDG_RUNTIME_DIR/hypr/$sig/.socket.sock ]]
    do
      kill -0 $hyprland 2>/dev/null || { echo "Hyprland exited; see ${nestDir}/hyprland.log" >&2; exit 1; }
      sleep 0.1
    done
    until [[ -S ${devRexDir}/server.sock ]]; do sleep 0.1; done

    export HYPRLAND_INSTANCE_SIGNATURE=$sig
    exec target/debug/rextile --server "${devRexSocket}" daemon
  '';

  # Points the environment at the running nest.
  enterNest = ''
    nest=${nestRuntime}
    sig=$(ls -t "$nest/hypr" 2>/dev/null | head -1)
    display=$(cd "$nest" 2>/dev/null && ls -t wayland-* | grep -v '\.lock$' | head -1)
    [[ -n $sig && -n $display ]] || { echo "no nested Hyprland; start one with dev nest" >&2; exit 1; }
    export XDG_RUNTIME_DIR=$nest HYPRLAND_INSTANCE_SIGNATURE=$sig WAYLAND_DISPLAY=$display
    unset DBUS_SESSION_BUS_ADDRESS
  '';

  # Each VM has 4 cores and up to 4 GB. On 16 cores and 31 GB, six at once finish sooner than four.
  maxVms = "6";

  vmChecks = ".#checks.x86_64-linux";
  vmLiveDir = "$PWD/target/dev-vm";
  liveEnv = "env PYTHONDONTWRITEBYTECODE=1 PYTHONPATH=nix/vm/live LIVE_DIR=\"${vmLiveDir}\"";
  # The packaged binaries that a test's machine has, by name.
  vmBinaries = pkgs.writeText "vm-binaries.nix" ''
    nodes:
    let
      cfg = nodes.machine.services.rextile;
      from = package: name: { ''${name} = "''${package}/bin/''${name}"; };
    in
    if !cfg.enable then
      { }
    else
      from cfg.package "rextile"
      // (if cfg.term.enable then from cfg.term.package "rextile-term" else { })
      // (if cfg.mount.enable then from cfg.mount.package "rextile-mount" else { })
  '';

  fuzzDir = "target/dev-fuzz";
  # Where nix/vm/fuzz.nix puts the trace it is given.
  fuzzTrace = "/tmp/earlier.bin";
  runFuzz = ''
    # What Bombadil is to do, and a trace of an earlier run.
    fuzz() {
      local out=$PWD/${fuzzDir}
      mkdir -p "$out"
      nix build .#vm-fuzz.driver -o "$out/driver"
      local state
      state=$(mktemp -d)
      trap "rm -rf '$state'" EXIT
      unset DISPLAY WAYLAND_DISPLAY
      env XDG_RUNTIME_DIR="$state" FUZZ_ARGS="$1" ''${2:+FUZZ_TRACE="$(realpath "$2")"} \
        "$out/driver/bin/nixos-test-driver" -o "$out" > "$out/vm.log" 2>&1 || local failed=$?
      cat "$out/traces/log"
      return "''${failed:-0}"
    }
  '';
in
{
  # Commands run in the caller's cwd; these all need the repo root.
  /**
    type: _wrapper :: Wrapper
  */
  _wrapper =
    { script, ... }:
    ''
      cd "$(git rev-parse --show-toplevel)"
      exec ${script} "$@"
    '';

  build = command "build" { } ''cargo build "$@"'' // {
    release = command "build-release" { } ''cargo build --release "$@"'';
  };

  run = command "run" {
    description = "run rextile from source";
  } ''cargo run --bin rextile -- "$@"'';

  pane =
    command "pane"
      {
        description = "show a throwaway-server block here: dev pane <session label or ID> [block]";
      }
      ''
        api() { ${rex} -S "${devRexSocket}" --autostart=false api call "$@"; }
        session=''${1:?usage: dev pane <session label or ID> [block]}
        block=''${2:-}

        if [[ $session != session:* ]]; then
          label=$session
          session=$(api session.list '{}' | ${jq} -r --arg label "$label" \
            '.sessions[] | select(.label == $label) | .session_id' | head -1)
          [[ -n $session ]] || { echo "no session labeled $label" >&2; exit 1; }
        fi

        # Default to the first block in the session's layout.
        if [[ -z $block ]]; then
          block=$(api session.view "{\"session_id\":\"$session\"}" | ${jq} -r \
            '[.. | .block_id? // empty] | first // empty')
          [[ -n $block ]] || { echo "$session has no blocks" >&2; exit 1; }
        fi

        exec cargo run -q --bin rextile -- --server "${devRexSocket}" pane "$session" "$block"
      '';

  test = command "test" { } ''cargo nextest run "$@"'';

  fmt = command "fmt" { } ''
    cargo fmt "$@"
    nixfmt flake.nix scripts/commands.nix nix/*.nix nix/*/*.nix
  '';

  lint = command "lint" {
    description = "what the pre-commit hook checks, which jj doesn't run";
  } ''exec .githooks/pre-commit "$@"'';

  clippy = command "clippy" { } ''cargo clippy "$@"'';

  docs = command "docs" {
    description = "serve the docs, built again at each change";
  } ''${pkgs.mdbook}/bin/mdbook serve docs "$@"'';

  dist = command "dist" {
    description = "cargo-dist, which packs releases: dev dist generate, dev dist plan";
  } ''${pkgs.cargo-dist}/bin/dist "$@"'';

  release = command "release" {
    description = "commit a new version, not tagged or pushed: dev release 0.2.0";
  } ''exec scripts/release "$@"'';

  crates = command "crates" {
    description = "write crates/Cargo.nix again, after Cargo.lock changed";
  } "nix run .#crate2nix -- generate --no-embed-lib -o crates/Cargo.nix";

  rex =
    command "rex" { description = "run a throwaway Rex server in the foreground"; } ''
      ${rexSetup}
      exec ${rexServer} "$@"
    ''
    // {
      cli = command "rex-cli" { description = "run rex against the throwaway server"; } ''
        exec ${rex} -S "${devRexSocket}" --autostart=false "$@"
      '';
    };

  vm =
    command "vm" { description = "run VM tests by name, or all: dev vm [vm-arrange ...]"; } ''
      if (($# == 0)); then
        mapfile -t names < <(nix eval ${vmChecks} --json --apply builtins.attrNames |
          ${jq} -r '.[] | select(test("^vm(-|$)"))')
        set -- "''${names[@]}"
      fi
      (($# > 0)) || { echo "found no VM tests" >&2; exit 1; }
      exec nix build -L --no-link --keep-going --max-jobs ${maxVms} "''${@/#/${vmChecks}.}"
    ''
    // {
      live =
        command "vm-live"
          {
            description = "keep a VM test's VM running for dev vm do: dev vm live vm-arrange";
          }
          ''
            test=''${1:?usage: dev vm live TEST}
            dir=${vmLiveDir}
            mkdir -p "$dir"
            exec 9> "$dir.lock"
            ${pkgs.util-linux}/bin/flock -n 9 || { echo "a live VM is already running" >&2; exit 1; }
            rm -rf "$dir"
            mkdir -p "$dir/out"

            echo "$test" > "$dir/name"
            nix eval --json "${vmChecks}.$test.nodes" --apply "$(cat ${vmBinaries})" > "$dir/binaries.json"
            nix eval --raw "${vmChecks}.$test.driver.testScript" > "$dir/booted.py"
            nix build "${vmChecks}.$test.driver" -o "$dir/driver"

            # Its machines' files go in the runtime dir, by names that another driver's may have.
            # Without a display, QEMU opens no window.
            unset DISPLAY WAYLAND_DISPLAY
            exec ${liveEnv} XDG_RUNTIME_DIR="$dir" \
              "$dir/driver/bin/nixos-test-driver" --test-script nix/vm/live/serve.py -o "$dir/out"
          '';
      "do" = command "vm-do" {
        description = "run subtests in the live VM, by part of their names, or all: dev vm do [SUBTEST ...]";
      } ''exec ${liveEnv} ${pkgs.python3}/bin/python3 nix/vm/live/do.py "$@"'';
      shell =
        command "vm-shell" { description = "start the VM test's Python driver, VM kept running"; }
          ''
            nix run .#checks.x86_64-linux.vm-hyprland.driverInteractive -- "$@"
          '';
    };

  fuzz =
    command "fuzz"
      {
        description = "have Bombadil do random things to rextile-term in a VM: dev fuzz [5m]; traces go to ${fuzzDir}";
      }
      ''
        ${runFuzz}
        fuzz "fuzz --exit-on-violation --time-limit-run 60s --time-limit-fuzz ''${1:-5m}"
      ''
    // {
      reproduce =
        command "fuzz-reproduce" { description = "do what a trace did: dev fuzz reproduce TRACE"; }
          ''
            ${runFuzz}
            fuzz "test --reproduce ${fuzzTrace}" "''${1:?usage: dev fuzz reproduce TRACE}"
          '';
      shrink =
        command "fuzz-shrink" { description = "find a shorter way to a violation: dev fuzz shrink TRACE"; }
          ''
            ${runFuzz}
            fuzz "shrink --trace ${fuzzTrace}" "''${1:?usage: dev fuzz shrink TRACE}"
          '';
    };

  nest =
    command "nest"
      {
        description = "build, then run a nested Hyprland with the daemon, isolated from this session";
      }
      ''
        # Shells Rex starts don't inherit the compositor's WAYLAND_DISPLAY: find its socket.
        host_display=''${WAYLAND_DISPLAY:-}
        if [[ -z $host_display ]]; then
          sockets=()
          for socket in "$XDG_RUNTIME_DIR"/wayland-*; do
            [[ -S $socket ]] && sockets+=("$socket")
          done
          [[ ''${#sockets[@]} == 1 ]] || {
            echo "set WAYLAND_DISPLAY: found ''${#sockets[@]} Wayland sockets in $XDG_RUNTIME_DIR" >&2
            exit 1
          }
          host_display=''${sockets[0]}
        fi
        [[ $host_display == /* ]] || host_display=$XDG_RUNTIME_DIR/$host_display
        nest=${nestRuntime}

        # Held until everything in the nest is gone, which makes clearing its runtime dir safe.
        exec 9> "$nest.lock"
        ${pkgs.util-linux}/bin/flock -n 9 || { echo "a nest is already running" >&2; exit 1; }
        rm -rf "$nest"
        mkdir -m 700 "$nest"

        cargo build --bin rextile
        mkdir -p ${nestDir}
        { printf 'local rextile = "%s"\n' "$PWD/target/debug/rextile"
          printf 'local binds = "%s"\n' "$PWD/share/binds.lua"
          cat nix/nested/hyprland.lua; } > ${nestDir}/hyprland.lua

        # A `dev rex` already running is used; otherwise the nest runs its own.
        rex=start
        ${rex} -S "${devRexSocket}" --autostart=false ls > /dev/null 2>&1 && rex=reuse
        echo "logs: ${nestDir}/hyprland.log, ${nestDir}/rex.log; Ctrl-C ends the nest"

        # A clean environment and a private D-Bus: nothing reaches the host's session services.
        # Its own PID namespace: whatever the nest starts dies with it.
        exec ${pkgs.util-linux}/bin/unshare --user --map-current-user --pid --fork --kill-child \
          --mount --mount-proc \
          env -i HOME="$HOME" USER="$USER" PATH="${pkgs.ghostty}/bin:$PATH" LANG="''${LANG:-}" \
          XDG_DATA_DIRS="''${XDG_DATA_DIRS:-}" XDG_RUNTIME_DIR="$nest" WAYLAND_DISPLAY="$host_display" \
          NEST_REX="$rex" \
          ${pkgs.dbus}/bin/dbus-run-session --config-file=nix/nested/dbus.conf -- ${insideNest}
      ''
    // {
      run = command "nest-run" { description = "run a command inside the nested Hyprland"; } ''
        ${enterNest}
        exec "$@"
      '';
    };

  check = command "check" {
    description = "fmt, clippy, tests; sandboxed (nix flake check)";
  } ''nix flake check --max-jobs ${maxVms} "$@"'';
}
