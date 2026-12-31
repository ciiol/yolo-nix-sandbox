{
  config,
  lib,
  pkgs,
  ...
}:
let
  cfg = config.programs.yolo.host.jujutsu;
  hmJujutsu = config.programs.jujutsu;
  tomlFormat = pkgs.formats.toml { };
  hmJujutsuIdentity = lib.optionalAttrs hmJujutsu.enable (
    lib.filterAttrs (
      name: _:
      lib.elem name [
        "name"
        "email"
      ]
    ) (hmJujutsu.settings.user or { })
  );
in
{
  options.programs.yolo.host.jujutsu = {
    enable = lib.mkOption {
      type = lib.types.bool;
      default = config.programs.yolo.host.enable;
      defaultText = lib.literalExpression "config.programs.yolo.host.enable";
      description = ''
        Whether to write {option}`programs.yolo.host.jujutsu.settings` to the
        sandbox's Jujutsu configuration. This option does not add Jujutsu to
        the sandbox.
      '';
    };
    settings = lib.mkOption {
      inherit (tomlFormat) type;
      default = lib.optionalAttrs (hmJujutsuIdentity != { }) {
        user = hmJujutsuIdentity;
      };
      defaultText = lib.literalMD "`user.name` and `user.email` from {option}`programs.jujutsu`";
      example = lib.literalExpression ''
        {
          inherit (config.programs.jujutsu.settings) user aliases;
        }
      '';
      description = ''
        Jujutsu configuration to write to the sandbox's
        {file}`/etc/jj/config.toml`. The user configuration in the sandbox
        overrides it.

        A value that you set replaces the default.
      '';
    };
  };

  config.programs.yolo.modules = lib.mkIf (cfg.enable && cfg.settings != { }) [
    {
      environment.etc."jj/config.toml".source = tomlFormat.generate "jj-config.toml" cfg.settings;
    }
  ];
}
