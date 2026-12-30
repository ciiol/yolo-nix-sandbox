{ config, lib, ... }:
{
  programs.yolo = lib.mkIf config.programs.yolo.tools.revmux.enable {
    modules = [
      (
        { pkgs, ... }:
        {
          programs.claude-code.plugins = [ pkgs.revmux-plugin ];
          environment.systemPackages = [ pkgs.revmux ];
        }
      )
    ];
    baseConfig = {
      state."~/.config/revmux" = "revmux";
    };
  };
}
