{ config, lib, ... }:
{
  programs.yolo = lib.mkIf config.programs.yolo.tools.claude-code.enable {
    modules = [ { programs.claude-code.enable = true; } ];
    baseConfig = {
      commands.claude = [
        "claude"
        "--dangerously-skip-permissions"
      ];
      state."~/.claude" = "claude";
    };
  };
}
