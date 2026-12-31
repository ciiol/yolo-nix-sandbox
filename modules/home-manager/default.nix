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
    ../.
    ./host/git.nix
    ./host/jujutsu.nix
    ./host/nix.nix
    ./host/time-zone.nix
  ];

  options.programs.yolo = {
    enable = lib.mkEnableOption "yolo sandbox";
    package = lib.mkOption {
      type = lib.types.package;
      description = "The yolo package to install.";
    };
    settings = lib.mkOption {
      inherit (tomlFormat) type;
      default = { };
      example = lib.literalExpression ''
        {
          mounts."~/.cache/sccache" = "rw";
          state."~/.config/tool" = "tool";
          commands.tool = [ "tool" "--no-sandbox" ];
          under."~/dev/nix".mounts."~/dev" = "ro";
        }
      '';
      description = ''
        The content of {file}`$XDG_CONFIG_HOME/yolo/config.toml`. An entry
        replaces the whole entry with the same name in the configuration that
        yolo comes with, and `false` disables it. Yolo also reads the `*.toml`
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
