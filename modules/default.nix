{ lib, pkgs, ... }:
{
  imports = [
    ./state.nix
    ./tools
  ];

  options.programs.yolo = {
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
    baseConfig = lib.mkOption {
      inherit (pkgs.formats.toml { }) type;
      default = { };
      internal = true;
      description = ''
        The config that the yolo package comes with, in the format of
        {file}`config.toml`. The user's config files override it.
      '';
    };
  };
}
