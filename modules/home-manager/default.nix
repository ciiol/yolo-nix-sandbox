{
  config,
  lib,
  pkgs,
  ...
}:
let
  cfg = config.programs.yolo;
  tomlFormat = pkgs.formats.toml { };
in
{
  imports = [
    ./host/git.nix
    ./host/nix.nix
    ./host/time-zone.nix
  ];

  options.programs.yolo = {
    enable = lib.mkEnableOption "yolo sandbox";
    package = lib.mkOption {
      type = lib.types.package;
      description = "The yolo package to install.";
    };
    modules = lib.mkOption {
      type = lib.types.listOf lib.types.deferredModule;
      default = [ ];
      example = lib.literalExpression ''
        [
          ./sandbox.nix
          ({ pkgs, ... }: { environment.systemPackages = [ pkgs.htop ]; })
        ]
      '';
      description = ''
        NixOS modules to add to the sandbox's system configuration. If one of
        these modules sets an option that a {option}`programs.yolo.host`
        integration also sets, disable that integration. Otherwise the result
        is undefined.

        The sandbox does not boot or activate this system, so systemd services
        and activation scripts do not run. On each run, yolo also replaces some
        files in {file}`/etc`, for example {file}`/etc/passwd` and
        {file}`/etc/hosts`. Options that write a replaced file have no effect.
      '';
    };
    settings = lib.mkOption {
      inherit (tomlFormat) type;
      default = { };
      example = lib.literalExpression ''
        {
          mounts = {
            "~/.cache/sccache" = "rw";
            "$XDG_RUNTIME_DIR/pipewire-0" = "rw";
          };
          under."~/dev/nix".mounts = {
            "~/dev" = "ro";
          };
        }
      '';
      description = ''
        Configuration written to {file}`$XDG_CONFIG_HOME/yolo/config.toml`.
        With the default, no file is written. Yolo also reads the `*.toml`
        files in {file}`$XDG_CONFIG_HOME/yolo/config.d/`, where hand-written
        settings go.
      '';
    };
    host.enable = lib.mkOption {
      type = lib.types.bool;
      default = true;
      description = ''
        Whether to copy host configuration into the sandbox. Each
        `programs.yolo.host.<name>.enable` option uses this value as its
        default. With `false`, only the integrations that you enable explicitly
        are active, so integrations that later versions add stay disabled.
      '';
    };
  };

  config = lib.mkIf cfg.enable {
    home.packages = [ cfg.package ];
    xdg.configFile."yolo/config.toml" = lib.mkIf (cfg.settings != { }) {
      source = tomlFormat.generate "yolo-config" cfg.settings;
    };
  };
}
