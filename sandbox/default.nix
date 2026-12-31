{
  nixpkgs,
  system,
  modules ? [ ],
}:
let
  pkgs = nixpkgs.legacyPackages.${system};
  nixos = nixpkgs.lib.nixosSystem {
    modules = [
      { nixpkgs.hostPlatform = system; }
      ./modules/claude-code.nix
      ./configuration.nix
    ]
    ++ modules;
  };
  entrypoint = pkgs.writeShellApplication {
    name = "sandbox-entrypoint";
    text = builtins.readFile ./entrypoint.bash;
  };
in
{
  inherit (nixos) config;
  env = {
    SANDBOX_PROFILE = "${nixos.config.system.path}";
    SANDBOX_ETC = "${nixos.config.system.build.etc}";
    SANDBOX_ENTRYPOINT = "${entrypoint}/bin/sandbox-entrypoint";
    SANDBOX_USRBINENV =
      if nixos.config.environment.usrbinenv == null then "" else nixos.config.environment.usrbinenv;
    SANDBOX_BINSH =
      if nixos.config.environment.binsh == null then "" else nixos.config.environment.binsh;
  };
}
