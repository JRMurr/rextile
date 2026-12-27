# Options the NixOS and home-manager modules share, and what they make of them.
{
  self,
  lib,
  pkgs,
  # The module's `services.rextile`.
  cfg,
}:
let
  toml = pkgs.formats.toml { };

  termCommand = lib.escapeShellArgs (
    [ (lib.getExe' cfg.term.package "rextile-term") ]
    ++ lib.optionals (cfg.term.font != null) [
      "--font"
      cfg.term.font
    ]
    ++ [
      "--font-size"
      (toString cfg.term.fontSize)
      "--themes"
      "${cfg.terminal}/share/ghostty/themes"
    ]
    ++ lib.optionals (cfg.term.theme != null) [
      "--theme"
      cfg.term.theme
    ]
  );
  defaults = {
    terminal = lib.getExe cfg.terminal;
  }
  // lib.optionalAttrs cfg.term.enable { term = termCommand; };
in
{
  options = {
    enable = lib.mkEnableOption "the rextile daemon";

    package = lib.mkOption {
      type = lib.types.package;
      default = self.packages.${pkgs.stdenv.hostPlatform.system}.default;
      description = "rextile. Its `share/rextile/binds.lua` holds Rex-aware Hyprland binds; its `rex-or` makes them for sway.";
    };

    terminal = lib.mkPackageOption pkgs "ghostty" {
      extraDescription = "It must be a Ghostty: `rextile-term` takes its themes, and without `term.enable` each Rex block opens in it.";
    };

    term = {
      enable =
        lib.mkEnableOption "rextile's own terminal for every pane and question, in place of Ghostty"
        // {
          default = true;
        };

      package = lib.mkOption {
        type = lib.types.package;
        default = self.packages.${pkgs.stdenv.hostPlatform.system}.term;
        description = "The package that has `rextile-term`.";
      };

      font = lib.mkOption {
        type = lib.types.nullOr lib.types.str;
        default = null;
        example = "Fira Code";
        description = "Its font's family; `null` for the system's monospace font.";
      };

      fontSize = lib.mkOption {
        type = lib.types.numbers.positive;
        default = 14;
        description = "Its font's size, in pixels.";
      };

      theme = lib.mkOption {
        type = lib.types.nullOr lib.types.str;
        default = null;
        example = "light:Catppuccin Latte,dark:Catppuccin Mocha";
        description = "A theme of Ghostty's, as its `theme` setting takes it; `null` for the colors of your Ghostty config.";
      };
    };

    mount = {
      enable = lib.mkEnableOption "dragging files out of another machine's folders, which mounts them with FUSE";

      package = lib.mkOption {
        type = lib.types.package;
        default = self.packages.${pkgs.stdenv.hostPlatform.system}.mount;
        description = "The package that has `rextile-mount`.";
      };
    };

    settings = lib.mkOption {
      inherit (toml) type;
      default = { };
      example = {
        server = "unix:///run/rex/server.sock";
      };
      description = "config.toml settings besides `terminal` and `term`: `server` (Rex endpoint), `menu`, `rex`, `hook`, `spawn_timeout_secs` and `programs`.";
    };
  };

  # The daemon's config.toml.
  configFile = toml.generate "rextile.toml" (lib.recursiveUpdate defaults cfg.settings);
}
