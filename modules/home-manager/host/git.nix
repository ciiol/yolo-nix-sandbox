{ config, lib, ... }:
let
  cfg = config.programs.yolo.host.git;
  hmGit = config.programs.git;
  # Home Manager renders list-form settings (26.05+) after iniContent instead
  # of merging them into it, so their values override iniContent's. The
  # settings option only exists since 25.11, and iniContent has no value while
  # programs.git is disabled.
  hmGitFragments = lib.optionals hmGit.enable (
    [ hmGit.iniContent ] ++ lib.optionals (lib.isList (hmGit.settings or { })) hmGit.settings
  );
  hmGitIdentity = lib.foldl' (
    identity: fragment:
    identity
    // lib.filterAttrs (
      name: _:
      lib.elem name [
        "name"
        "email"
      ]
    ) (fragment.user or { })
  ) { } hmGitFragments;
in
{
  options.programs.yolo.host.git = {
    enable = lib.mkOption {
      type = lib.types.bool;
      default = config.programs.yolo.host.enable;
      defaultText = lib.literalExpression "config.programs.yolo.host.enable";
      description = ''
        Whether to write the other `programs.yolo.host.git.*` options to the
        sandbox's Git configuration.
      '';
    };
    settings = lib.mkOption {
      type =
        with lib.types;
        let
          gitini = attrsOf (attrsOf anything);
        in
        either gitini (listOf gitini);
      default = lib.optionalAttrs (hmGitIdentity != { }) {
        user = hmGitIdentity;
      };
      defaultText = lib.literalMD "`user.name` and `user.email` from {option}`programs.git`";
      example = lib.literalExpression ''
        {
          inherit (config.programs.git.iniContent) user gpg commit tag init pull;
        }
      '';
      description = ''
        Git configuration to write to the sandbox's {file}`/etc/gitconfig`.
        Git reads this file before the sandbox's {file}`~/.config/git/config`.
        For a key that takes one value, Git uses the last value that it reads.

        A value that you set replaces the default. If the value is a list, each
        item becomes a separate block in the file, in list order, and the items
        do not merge.
      '';
    };
    ignores = lib.mkOption {
      type = lib.types.listOf lib.types.str;
      default = lib.optionals hmGit.enable hmGit.ignores;
      defaultText = lib.literalExpression "lib.optionals config.programs.git.enable config.programs.git.ignores";
      description = ''
        Ignore patterns for Git in the sandbox. If the list is not empty,
        {file}`/etc/gitconfig` sets `core.excludesFile` to a file that holds
        these patterns. That setting replaces Git's default ignore file,
        {file}`$XDG_CONFIG_HOME/git/ignore`.
      '';
    };
    attributes = lib.mkOption {
      type = lib.types.listOf lib.types.str;
      default = lib.optionals hmGit.enable hmGit.attributes;
      defaultText = lib.literalExpression "lib.optionals config.programs.git.enable config.programs.git.attributes";
      description = "Git attributes to write to the sandbox's {file}`/etc/gitattributes`.";
    };
  };

  config.programs.yolo.modules = lib.mkIf cfg.enable [
    (
      { pkgs, ... }:
      {
        programs.git = {
          config = lib.filter (fragment: fragment != { }) (
            lib.toList cfg.settings
            ++ lib.optional (cfg.ignores != [ ]) {
              core.excludesFile = "${pkgs.writeText "gitignore" (lib.concatLines cfg.ignores)}";
            }
          );
          attributes = lib.concatStringsSep "\n" cfg.attributes;
        };
      }
    )
  ];
}
