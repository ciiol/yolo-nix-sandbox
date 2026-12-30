{ config, lib, ... }:
let
  cfg = config.programs.yolo.state;

  toggle =
    description:
    lib.mkOption {
      type = lib.types.bool;
      default = cfg.enable;
      defaultText = lib.literalExpression "config.programs.yolo.state.enable";
      inherit description;
    };
in
{
  options.programs.yolo.state = {
    enable = lib.mkOption {
      type = lib.types.bool;
      default = true;
      description = ''
        Whether to keep the sandbox's own state between runs. Each
        `programs.yolo.state.<name>.enable` option uses this value as its
        default. The state of the bundled tools is not affected: it belongs to
        `programs.yolo.tools.<name>.enable`.
      '';
    };
    containers.enable = toggle "Whether to keep the sandbox's container storage between runs.";
    gh.enable = toggle "Whether to keep the sandbox's GitHub CLI configuration between runs.";
    git.enable = toggle "Whether to keep the sandbox's own {file}`~/.config/git` between runs.";
    sops.enable = toggle "Whether to keep the sandbox's age keys for sops between runs.";
    ssh.enable = toggle "Whether to keep the sandbox's own {file}`~/.ssh` between runs.";
  };

  config.programs.yolo.baseConfig.state = lib.mkMerge [
    (lib.mkIf cfg.containers.enable { "~/.local/share/containers" = "containers"; })
    (lib.mkIf cfg.gh.enable { "~/.config/gh" = "gh"; })
    (lib.mkIf cfg.git.enable { "~/.config/git" = "git"; })
    (lib.mkIf cfg.sops.enable { "~/.config/sops/age" = "sops-age"; })
    (lib.mkIf cfg.ssh.enable { "~/.ssh" = "ssh"; })
  ];
}
