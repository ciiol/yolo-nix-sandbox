{ pkgs, ... }:
let
  # Codex uses bwrap internally, which aborts if a non-root caller holds any
  # capabilities. In wide-UID mode every sandbox process has ambient
  # CAP_SETUID/CAP_SETGID.
  codex-wrapped = pkgs.writeShellApplication {
    name = "codex";
    text = ''
      exec ${pkgs.util-linux}/bin/setpriv --ambient-caps -all -- ${pkgs.codex}/bin/codex "$@"
    '';
  };
in
{
  environment.systemPackages = [ codex-wrapped ];
}
