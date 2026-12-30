{ config, lib, ... }:
{
  programs.yolo = lib.mkIf config.programs.yolo.tools.ralphex.enable {
    modules = [
      (
        { pkgs, ... }:
        {
          programs.claude-code.plugins = [ pkgs.ralphex-plugin ];
          environment.systemPackages = [ pkgs.ralphex ];
        }
      )
    ];
    baseConfig = {
      commands.ralphex = [ "ralphex" ];
      state."~/.config/ralphex" = "ralphex";
    };
  };
}
