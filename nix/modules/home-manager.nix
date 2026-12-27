# Home-manager module: the rextile daemon as a systemd user service in the
# compositor's session, and the config file the daemon and the CLI share.
{ self }:
{
  config,
  lib,
  pkgs,
  # `null` without NixOS, or when home-manager runs by itself.
  nixosConfig,
  ...
}:
let
  cfg = config.services.rextile;
  shared = import ./options.nix {
    inherit
      self
      lib
      pkgs
      cfg
      ;
  };
in
{
  options.services.rextile = shared.options // {
    target = lib.mkOption {
      type = lib.types.str;
      default = config.wayland.systemd.target;
      defaultText = lib.literalExpression "config.wayland.systemd.target";
      description = "The systemd user target that starts the daemon.";
    };
  };

  config = lib.mkIf cfg.enable {
    warnings =
      lib.optional (cfg.mount.enable && nixosConfig != null && !nixosConfig.programs.fuse.enable)
        "services.rextile.mount.enable needs `fusermount3`, as from `programs.fuse.enable = true` in your NixOS configuration.";

    home.packages = [ cfg.package ] ++ lib.optional cfg.mount.enable cfg.mount.package;

    xdg.configFile."rextile/config.toml".source = shared.configFile;

    systemd.user.services.rextile = {
      Unit = {
        Description = "Rex blocks as Hyprland or sway windows";
        PartOf = [ cfg.target ];
        After = [ cfg.target ];
        X-Restart-Triggers = [ config.xdg.configFile."rextile/config.toml".source ];
      };
      Service = {
        ExecStart = "${lib.getExe' cfg.package "rextile"} daemon";
        Restart = "on-failure";
        RestartSec = 2;
      };
      Install.WantedBy = [ cfg.target ];
    };
  };
}
