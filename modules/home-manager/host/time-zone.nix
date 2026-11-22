{ config, lib, ... }@args:
{
  options.programs.yolo.host.timeZone.enable = lib.mkOption {
    type = lib.types.bool;
    default = config.programs.yolo.host.enable;
    defaultText = lib.literalExpression "config.programs.yolo.host.enable";
    description = ''
      Whether to set {option}`time.timeZone` in the sandbox to the host's
      value. This option has an effect only when Home Manager runs as a NixOS
      module.
    '';
  };

  config.programs.yolo.modules = lib.mkIf config.programs.yolo.host.timeZone.enable [
    {
      # Below mkDefault: equal-priority definitions of this option conflict
      # unless equal, and shared NixOS modules often set it with mkDefault.
      # Only Home Manager running as a NixOS module passes osConfig.
      time.timeZone = lib.mkOverride 1100 (args.osConfig.time.timeZone or null);
    }
  ];
}
