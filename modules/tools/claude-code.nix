{
  programs.yolo.baseConfig = {
    commands.claude = [
      "claude"
      "--dangerously-skip-permissions"
    ];
    state."~/.claude" = "claude";
  };
}
