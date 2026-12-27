# What the VM tests of the daemon on Hyprland share: base.nix, with the daemon's settings and
# helpers that look at its windows.
{
  pkgs,
  rex,
  module,
  terminal,
}:
let
  base = import ./base.nix {
    inherit
      pkgs
      rex
      module
      terminal
      ;
  };

  shellBlock = {
    block.flavor = "com.superlogical.terminal.shell";
  };
in
base
// {
  inherit shellBlock;

  machine = {
    imports = [ base.machine ];
    services.rextile = {
      enable = true;
      settings = {
        server = base.rexSocket;
        menu = "${base.stubPicker}";
        # Room for Ghostty under QEMU without KVM; see SLOW.
        spawn_timeout_secs = 300;
      };
    };
  };

  prelude = ''
    ${base.prelude}
    def tab(label):
        window = listed(label)["windows"][0]
        window["panes"] = window["blocks"]
        window["blocks"] = [pane["block_id"] for pane in window["panes"]]
        return window

    def panes():
        """Our windows, as (block class, workspace)."""
        clients = json.loads(machine.succeed("as-user hyprctl clients -j"))
        return sorted(
            (c["class"], c["workspace"]["name"]) for c in clients if c["class"].startswith("dev.rextile.b")
        )

    def wait_panes(count, timeout=30):
        machine.wait_until_succeeds(
            f"as-user hyprctl clients -j | jq -e '[.[] | select(.class | startswith(\"dev.rextile.b\"))] | length == {count}'",
            timeout=timeout * PATIENCE,
        )

    def geometry():
        """Our windows' rectangles, (x, y, width, height), by block."""
        clients = json.loads(machine.succeed("as-user hyprctl clients -j"))
        return {
            "block:" + c["class"].removeprefix("dev.rextile.b"): (*c["at"], *c["size"])
            for c in clients
            if c["class"].startswith("dev.rextile.b")
        }

    def rex_layout(label):
        """The tab's tiled layout, as session.view gives it."""
        view = rex_call("session.view", {"session_id": session_id(label)})
        return next(l for l in view["windows"][0]["layers"] if l["kind"] == "tiled")["layout"]

    def rex_leaves(node):
        if "block_id" in node:
            return [node["block_id"]]
        return rex_leaves(node["split"]["before"]) + rex_leaves(node["split"]["after"])

    def focus(block):
        dispatch(f'hl.dsp.focus({{ window = "class:{block_class(block)}" }})')

    def focused_class():
        """The class of the focused window."""
        return json.loads(machine.succeed("as-user hyprctl activewindow -j")).get("class")

    def wait_share(block, share):
        """Until the block's window takes `share` of the width."""
        machine.wait_until_succeeds(
            f"as-user hyprctl clients -j | jq -e '.[] | select(.class == \"{block_class(block)}\")"
            f" | (.size[0] / {MONITOR_WIDTH} - {share}) | fabs < 0.03'",
            timeout=10 * PATIENCE,
        )

    SHELL = json.loads("""${builtins.toJSON shellBlock}""")

    def shown_special():
        monitors = json.loads(machine.succeed("as-user hyprctl monitors -j"))
        return monitors[0]["specialWorkspace"]["name"]
  '';
}
