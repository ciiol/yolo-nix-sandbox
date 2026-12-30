{ config, lib, ... }:
{
  programs.yolo = lib.mkIf config.programs.yolo.tools.pi-coding-agent.enable {
    modules = [ { programs.pi-coding-agent.enable = true; } ];
    baseConfig = {
      commands.pi = [ "pi" ];
      state."~/.pi" = "pi";
    };
  };
}
