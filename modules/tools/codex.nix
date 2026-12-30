{ config, lib, ... }:
{
  programs.yolo = lib.mkIf config.programs.yolo.tools.codex.enable {
    modules = [ ../../sandbox/modules/codex.nix ];
    baseConfig = {
      commands.codex = [
        "codex"
        "--yolo"
      ];
      state."~/.codex" = "codex";
    };
  };
}
