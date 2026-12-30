{
  description = "Yolo sandbox - bubblewrap-based NixOS sandbox";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
    crane.url = "github:ipetkov/crane";
    treefmt-nix.url = "github:numtide/treefmt-nix";
    treefmt-nix.inputs.nixpkgs.follows = "nixpkgs";
  };

  outputs =
    {
      self,
      nixpkgs,
      crane,
      treefmt-nix,
      ...
    }:
    let
      systems = [
        "x86_64-linux"
        "aarch64-linux"
      ];
      forAllSystems = nixpkgs.lib.genAttrs systems;

      treefmtEval =
        pkgs:
        treefmt-nix.lib.evalModule pkgs {
          projectRootFile = "flake.nix";
          programs = {
            nixfmt.enable = true;
            shfmt = {
              enable = true;
              indent_size = 2;
              simplify = true;
            };
            shellcheck.enable = true;
            deadnix.enable = true;
            statix.enable = true;
            mdformat.enable = true;
            ruff-check.enable = true;
            ruff-format.enable = true;
            rustfmt.enable = true;
          };
        };

      perSystem = forAllSystems (
        system:
        let
          pkgs = nixpkgs.legacyPackages.${system};
          craneLib = crane.mkLib pkgs;
          commonArgs = {
            src = pkgs.lib.fileset.toSource {
              root = ./.;
              fileset = pkgs.lib.fileset.unions [
                ./Cargo.toml
                ./Cargo.lock
                ./src
              ];
            };
            strictDeps = true;
          };
          cargoArtifacts = craneLib.buildDepsOnly commonArgs;
          yolo-unwrapped = craneLib.buildPackage (
            commonArgs
            // {
              inherit cargoArtifacts;
              doCheck = false;
            }
          );
          wrapYolo =
            { modules, baseConfig, ... }:
            let
              sandbox = import ./sandbox { inherit nixpkgs system modules; };
              env = sandbox.env // {
                SANDBOX_BASE_CONFIG = "${(pkgs.formats.toml { }).generate "yolo-base-config.toml" baseConfig}";
              };
            in
            pkgs.runCommand "yolo-${yolo-unwrapped.version}"
              {
                nativeBuildInputs = [ pkgs.makeWrapper ];
                passthru = {
                  sandboxConfig = sandbox.config;
                  sandboxEnv = env;
                };
                meta = {
                  inherit (yolo-unwrapped.meta) description;
                  homepage = "https://github.com/ciiol/yolo-nix-sandbox";
                  license = pkgs.lib.licenses.asl20;
                  platforms = pkgs.lib.platforms.linux;
                  mainProgram = "yolo";
                };
              }
              ''
                makeWrapper ${yolo-unwrapped}/bin/yolo $out/bin/yolo \
                  --inherit-argv0 \
                  --prefix PATH : ${
                    pkgs.lib.makeBinPath [
                      pkgs.bubblewrap
                      pkgs.direnv
                      pkgs.util-linux
                    ]
                  } \
                  ${pkgs.lib.concatMapAttrsStringSep " " (
                    name: value: "--set ${name} ${pkgs.lib.escapeShellArg value}"
                  ) env}
              '';
          mkYolo =
            {
              modules ? [ ],
            }:
            wrapYolo
              (pkgs.lib.evalModules {
                specialArgs = { inherit pkgs; };
                modules = [
                  ./modules
                  { programs.yolo = { inherit modules; }; }
                ];
              }).config.programs.yolo;
        in
        {
          inherit
            pkgs
            craneLib
            commonArgs
            cargoArtifacts
            wrapYolo
            mkYolo
            ;
        }
      );
    in
    {
      lib.mkYolo =
        {
          system,
          modules ? [ ],
        }:
        perSystem.${system}.mkYolo { inherit modules; };

      packages = forAllSystems (system: {
        default = perSystem.${system}.mkYolo { };
      });

      formatter = forAllSystems (
        system: (treefmtEval nixpkgs.legacyPackages.${system}).config.build.wrapper
      );

      checks = forAllSystems (
        system:
        let
          inherit (perSystem.${system})
            pkgs
            craneLib
            commonArgs
            cargoArtifacts
            ;
        in
        {
          formatting = (treefmtEval nixpkgs.legacyPackages.${system}).config.build.check self;
          yolo = self.packages.${system}.default;
          yolo-test = craneLib.cargoTest (
            commonArgs
            // {
              inherit cargoArtifacts;
              nativeCheckInputs = [ pkgs.util-linux ];
            }
          );
          yolo-clippy = craneLib.cargoClippy (
            commonArgs
            // {
              inherit cargoArtifacts;
              cargoClippyExtraArgs = "--all-targets -- --deny warnings";
            }
          );
        }
      );

      tests = forAllSystems (system: import ./tests/nix { inherit self nixpkgs system; });

      devShells = forAllSystems (
        system:
        let
          inherit (perSystem.${system}) pkgs craneLib;
          pythonWithPackages = pkgs.python3.withPackages (ps: [
            ps.pytest
          ]);
        in
        {
          default = craneLib.devShell {
            packages = [
              pkgs.direnv
              pkgs.just
              pkgs.nix-unit
              pythonWithPackages
            ];
            env = self.packages.${system}.default.sandboxEnv;
          };
        }
      );

      homeModules.default =
        {
          config,
          lib,
          pkgs,
          ...
        }:
        {
          imports = [ ./modules/home-manager ];
          programs.yolo.package = lib.mkDefault (
            perSystem.${pkgs.stdenv.hostPlatform.system}.wrapYolo config.programs.yolo
          );
        };
    };
}
