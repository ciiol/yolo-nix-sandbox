{
  programs.yolo.baseConfig = {
    commands.pi = [ "pi" ];
    state."~/.pi" = "pi";
  };
}
