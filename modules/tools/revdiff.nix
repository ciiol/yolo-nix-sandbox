{ config, lib, ... }:
{
  programs.yolo = lib.mkIf config.programs.yolo.tools.revdiff.enable {
    modules = [
      (
        { pkgs, ... }:
        {
          programs.claude-code.plugins = [ pkgs.revdiff-plugin ];
          environment.systemPackages = [ pkgs.revdiff ];
        }
      )
    ];
    baseConfig = {
      state."~/.config/revdiff" = "revdiff";
    };
  };
}
