{ config, lib, ... }:
let
  toggle =
    name:
    lib.mkOption {
      type = lib.types.bool;
      default = config.programs.yolo.tools.enable;
      defaultText = lib.literalExpression "config.programs.yolo.tools.enable";
      description = "Whether to include ${name} in the sandbox.";
    };
in
{
  imports = [
    ./claude-code.nix
    ./codex.nix
  ];

  options.programs.yolo.tools = {
    enable = lib.mkOption {
      type = lib.types.bool;
      default = true;
      description = ''
        Whether to include the bundled tools. The `enable` option of each tool
        uses this value as its default.
      '';
    };
    claude-code.enable = toggle "Claude Code";
    codex.enable = toggle "Codex";
  };
}
