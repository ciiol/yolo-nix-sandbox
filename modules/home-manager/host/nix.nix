{ config, lib, ... }@args:
let
  mirroredSettings = [
    "extra-platforms"
    "system-features"
    "extra-system-features"
  ];
in
{
  options.programs.yolo.host.nix.enable = lib.mkOption {
    type = lib.types.bool;
    default = config.programs.yolo.host.enable;
    defaultText = lib.literalExpression "config.programs.yolo.host.enable";
    description = ''
      Whether to copy the host's `extra-platforms`, `system-features` and
      `extra-system-features` Nix settings into the sandbox. Nix in the
      sandbox sends builds to the host's daemon. These settings make the
      sandbox's {file}`nix.conf` list what that daemon can build, for example
      `aarch64-linux` from the host's {option}`boot.binfmt.emulatedSystems`.
      This option has an effect only when Home Manager runs as a NixOS module.
    '';
  };

  config.programs.yolo.modules = lib.mkIf config.programs.yolo.host.nix.enable [
    {
      # NixOS also defines system-features at normal priority in its config,
      # so a plain definition would be appended to the sandbox's list instead
      # of replacing it. Priority 90 rather than mkForce lets a mkForce in
      # programs.yolo.modules replace the host's values.
      # Only Home Manager running as a NixOS module passes osConfig.
      nix.settings = lib.mapAttrs (_: lib.mkOverride 90) (
        lib.filterAttrs (name: _: lib.elem name mirroredSettings) (args.osConfig.nix.settings or { })
      );
    }
  ];
}
