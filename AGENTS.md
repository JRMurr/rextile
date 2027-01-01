# Rex's API

Ask the pinned Rex itself. In the dev shell, start a throwaway server with `dev rex`, then:

- `dev rex cli api list`: every method
- `dev rex cli api describe METHOD`: its schemas and examples
- `dev rex cli api call block_creator.list '{}'`: block types and their flavors
- `curl -s --unix-socket target/dev-rex/server.sock http://rex/llms.txt`: the full guide, events included

# Testing

- While iterating, run the narrowest test: `cargo nextest run NAME`, or one VM test, `dev vm vm-arrange`.
- To try change after change against a VM test, keep its VM: `dev vm live vm-arrange` in the background, then `dev vm do "part of a subtest's name"` after each edit. It swaps in cargo's debug binaries, and boots a clean VM for each run. Name the earlier subtests that yours needs too. After an edit to `share/` or to a VM's Nix, start `dev vm live` again.
- Run several VM tests in one `dev vm`, not in calls of their own: it keeps too many from running at once.
- `dev fuzz 5m` has Bombadil do random things to rextile-term in a VM; `nix/vm/fuzz/panes.spec.ts` has what must hold. Run it after changes to how windows open, draw or take input. `dev fuzz reproduce TRACE` does again what a trace in `target/dev-fuzz/*/traces` did. No part of handing over: what it finds may be older than your change.
- Before handing over, run `dev lint`, `cargo nextest run --workspace` and `dev vm` once each. `dev vm do` doesn't stand in for them.
- When a test needs the daemon to be done with something, wait for that, not for a while: `rig.settle()` in the daemon's tests, `at_rest()` in a VM test. The daemon tells it once nothing is on its way from Rex or the window manager, and a fresh look at both finds nothing to do.
- Send long output to a file and search that. Don't run a test again to see more of it.
- Don't sit waiting on CI: watch it in the background, and go on.
