{
  programs.yolo.baseConfig = {
    commands.codex = [
      "codex"
      "--yolo"
    ];
    state."~/.codex" = "codex";
  };
}
