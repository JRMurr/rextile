# NixOS VM test: blocks that people wrote in Lua, made with RexKit: their pictures, clicks, keys and
# files. Run with `nix build .#checks.x86_64-linux.vm-rexkit -L`.
{
  pkgs,
  rex,
  module,
}:
let
  inherit (pkgs) lib;

  base = import ./base.nix {
    inherit
      pkgs
      rex
      module
      ;
  };

  kit = pkgs.fetchFromGitHub {
    owner = "ZBGC";
    repo = "rexkit";
    rev = "3d4534eb173c8e8055ab1290d6bee0ed7e28d7b9";
    hash = "sha256-/JqLE7f11+vGNx3NcoLkOz7UITrs3hcMlL2q9gM7lKo=";
  };
  examples = pkgs.fetchFromGitHub {
    owner = "ZBGC";
    repo = "rexkit-examples";
    rev = "948f8f962d5d810f2600b12d1eda5d6e0aa4d904";
    hash = "sha256-EpNHzHUToE20i6GN2n7e30PtKq7PjqJ9837rOZZa2Vk=";
  };
  kitTests = "${kit}/crates/rexkit-cli/tests";

  project = "/tmp/project";
  # Of the Git panel's button.
  buttonColor = "#6C5CE7";
  # Of a picture that nothing else on screen has.
  pictureColor = "#FF00C8";

  # Takes files, shows the last, and lets it be dragged on.
  box = pkgs.writeText "box.lua" ''
    local kit = require("block_box.rexkit")

    kit.block{
      name = "local.box.block",
      title = "Box",
      drops = { "file" },
      on_open = function(self, items)
        self.cache.item = items[items.index]
      end,
      drags = function(self)
        return self.cache.item and { self.cache.item.path }
      end,
      draw = function(self, frame)
        local item = self.cache.item
        frame:print(1, 1, item and "holds " .. item.path or "empty")
        if item and item.path:match("%.png$") then
          kit.image(self, frame, item.path, { x = 1, y = 3, width = 20, height = 10 })
        end
      end,
    }
  '';

  blocks = {
    graphics = "${kitTests}/graphics.lua";
    git_panel = "${examples}/lua/git-panel/block.lua";
    feed = "${examples}/lua/feed/block.lua";
    notes = "${examples}/lua/notes/block.lua";
    inherit box;
  };
  rexConfig = pkgs.runCommand "rexkit-config" { } ''
    mkdir $out
    ${lib.concatStrings (
      lib.mapAttrsToList (name: source: ''
        mkdir $out/block_${name}
        cp ${source} $out/block_${name}/block.lua
        cp ${kit}/crates/rexkit-cli/src/rexkit.lua $out/block_${name}/
        cat >> $out/init.lua <<'LUA'
        require("block_${name}.rexkit").plugin{ name = "${name}", module = "block_${name}.block" }
        require("block_${name}.rexkit").setup()
        LUA
      '') blocks
    )}
    substituteInPlace $out/block_graphics/block.lua \
      --replace-fail CLIP_GIF ${kitTests}/clip.gif --replace-fail CLIP_MP4 ${kitTests}/clip.mp4
    substituteInPlace $out/block_git_panel/block.lua \
      --replace-fail /path/to/your/project ${project}
  '';

  picture = pkgs.runCommand "picture.png" { nativeBuildInputs = [ pkgs.imagemagick ]; } ''
    magick -size 200x200 'xc:${pictureColor}' PNG24:$out
  '';
in
pkgs.testers.runNixOSTest {
  name = "rextile-vm-rexkit";

  nodes.machine = {
    imports = [ base.machine ];
    services.rextile = {
      enable = true;
      settings = {
        server = base.rexSocket;
      };
    };
    environment.systemPackages = [
      pkgs.git
      pkgs.grim
      pkgs.thunar
      # What RexKit makes pictures with.
      pkgs.ffmpeg-headless
      pkgs.imagemagick
      pkgs.librsvg
      pkgs.perl
    ];
    fonts.packages = [ pkgs.dejavu_fonts ];
  };

  testScript = ''
    ${base.prelude}
    ${base.dragging}
    import re

    OUTBOX = "/tmp/outbox"
    INBOX = "/tmp/inbox"
    # Fewer would be a stray match.
    PICTURE_PIXELS = 1000

    start_session()
    # RexKit's helpers look for Rex where it is by default.
    machine.succeed(
        "as-user mkdir -p ${base.runtimeDir}/rex",
        "as-user ln -s ../rex.sock ${base.runtimeDir}/rex/server.sock",
    )
    wait_for_daemon()
    machine.succeed("cp -r --no-preserve=mode ${rexConfig}/. /tmp/rex", "chown -R alice /tmp/rex")
    print(rex("config reload 2>&1"))
    for name in ["graphics", "git-panel", "feed", "notes", "box"]:
        machine.wait_until_succeeds(
            "as-user rex -S ${base.rexSocket} api call block_creator.list '{}'"
            f" | grep -q local.{name}.block",
            timeout=30 * PATIENCE,
        )

    rex("new kit")
    machine.wait_until_succeeds("as-user rextile ls | grep -q kit", timeout=30 * PATIENCE)
    rextile("show kit")
    shown = listed("kit")["windows"][0]["blocks"][0]["block_id"]

    def pane(block):
        return window(lambda c: c["class"] == block_class(block))

    def show(name, **options):
        """Opens a block in place of the one before."""
        global shown
        before, shown = shown, rex(f"block new -s kit local.{name}.block '{json.dumps(options)}'").strip()
        wait_for(lambda: pane(shown), f"the window of {name}", 60)
        rex(f"block close {before}")
        wait_for(lambda: not pane(before), "the last window to close")
        dispatch(f'hl.dsp.focus({{ window = "class:{block_class(shown)}" }})')

    def screen():
        return rex(f"capture -b {shown}")

    def shows(text, timeout=20):
        try:
            wait_for(lambda: text in screen(), text, timeout)
        except AssertionError:
            print(screen())
            machine.screenshot("missing")
            raise

    def area(color):
        """Where a color is on screen: its box's middle, and how many pixels have it."""
        only = f"magick /tmp/screen.png -fuzz 3% -fill black +opaque '{color}' -fill white -opaque '{color}'"
        machine.succeed("as-user grim /tmp/screen.png")
        pixels, box = machine.succeed(f"{only} -format '%[fx:round(mean*w*h)] %@' info:").split()
        width, height, x, y = map(int, re.findall(r"\d+", box))
        return (x + width // 2, y + height // 2), int(pixels)

    def on_screen(color):
        """Where a color is, once it is there and stays."""
        wait_for(lambda: area(color)[1] > PICTURE_PIXELS, f"{color} on screen", 30)
        found = None
        while found != (found := area(color)):
            time.sleep(SLOW)
        return found[0]

    def click(at):
        move(*at)
        time.sleep(SLOW)
        left_button(down=True)
        left_button(down=False)

    with subtest("a canvas, a GIF, a video and a background are drawn"):
        show("graphics")
        shows("canvas: 20 5")
        shows("clip 1: 12 3")
        shows("clip 2: 12 3")
        shows("behind: true")
        print(screen())
        time.sleep(2 * SLOW)
        machine.screenshot("graphics")

    with subtest("a canvas is on screen, and its button takes clicks"):
        machine.succeed(
            "as-user git init -q ${project}",
            "as-user sh -c 'echo a plan > ${project}/plan.txt'",
        )
        def draws():
            """Whether the block has drawn anything, as Rex has it."""
            try:
                wait_for(lambda: screen().strip(), "the block to draw", 5)
            except AssertionError:
                return False
            return True

        show("git-panel")
        # Now and then it never draws, also not in Rex: not rextile's doing.
        if not draws():
            print("the block drew nothing; opening another")
            show("git-panel")
        button = on_screen("${buttonColor}")
        machine.screenshot("git-panel")
        click(button)
        machine.wait_until_succeeds(
            "as-user git -C ${project} status --porcelain | grep -q '^A  plan.txt'", timeout=20 * PATIENCE
        )

    with subtest("a feed shows what its program prints"):
        show("feed", command=["sh", "-c", "echo build started; sleep infinity"])
        shows("build started")

    # Not a method's `keys`: Rex has those only since a later snapshot than ours.
    with subtest("a key opens a note"):
        machine.succeed("as-user mkdir -p /tmp/notes", "as-user sh -c 'echo buy milk > /tmp/notes/shopping.md'")
        show("notes", dir="/tmp/notes")
        shows("shopping")
        machine.send_key("ret")
        shows("buy milk")

    with subtest("a file is dragged from Thunar into a block, which shows its picture"):
        machine.succeed(f"as-user mkdir -p {OUTBOX} {INBOX}", f"as-user cp ${picture} {OUTBOX}/sunset.png")
        show("box")
        shows("empty")
        machine.succeed(f"as-user systemd-run --user --unit=outbox -E WAYLAND_DISPLAY thunar {OUTBOX}")
        wait_for(thunar, "Thunar", 60)
        # It doesn't tell when it has drawn its files.
        time.sleep(3 * SLOW)
        source, target = thunar(), pane(shown)
        assert source and target
        (x, y), (right, down) = source["at"], FIRST_ICON
        drag((x + right, y + down), empty_part(target))
        shows(f"holds {OUTBOX}/sunset.png")
        machine.succeed("as-user systemctl --user stop outbox")
        wait_for(lambda: not thunar(), "Thunar to close")
        on_screen("${pictureColor}")
        machine.screenshot("dropped")

    with subtest("a block's file is dragged into Thunar"):
        machine.succeed(f"as-user systemd-run --user --unit=inbox -E WAYLAND_DISPLAY thunar {INBOX}")
        wait_for(thunar, "Thunar", 60)
        time.sleep(3 * SLOW)
        source, target = pane(shown), thunar()
        assert source and target
        x, y = source["at"]
        drag((x + 80, y + 10), empty_part(target))
        machine.wait_until_succeeds(f"cmp {INBOX}/sunset.png ${picture}", timeout=20 * PATIENCE)
  '';
}
