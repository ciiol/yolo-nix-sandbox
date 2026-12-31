{
  self,
  nixpkgs,
  system,
}:
let
  inherit (nixpkgs) lib;
  pkgs = nixpkgs.legacyPackages.${system};

  home-manager = import pkgs.home-manager.src { inherit pkgs; };

  homeConfig =
    {
      modules ? [ ],
      extraSpecialArgs ? { },
    }:
    (home-manager.lib.homeManagerConfiguration {
      inherit pkgs extraSpecialArgs;
      modules = [
        self.homeModules.default
        {
          home = {
            homeDirectory = "/home/jane";
            stateVersion = "26.05";
            enableNixpkgsReleaseCheck = false;
          };
          programs.yolo.enable = true;
        }
      ]
      ++ modules;
    }).config;

  sandboxConfig = args: (homeConfig args).programs.yolo.package.sandboxConfig;

  gitConfig = args: lib.foldl' lib.recursiveUpdate { } (sandboxConfig args).programs.git.config;

  carriedFromHost = config: {
    inherit (config.time) timeZone;
    hasPlatforms = config.nix.settings ? extra-platforms;
    hasIdentity = lib.any (fragment: fragment ? user) config.programs.git.config;
    hasJujutsuConfig = config.environment.etc ? "jj/config.toml";
  };
in
{
  testDefaultPackageHasTheBaseConfigOfTheFlakePackage = {
    expr = (homeConfig { }).programs.yolo.package.sandboxEnv.SANDBOX_BASE_CONFIG;
    expected = self.packages.${system}.default.sandboxEnv.SANDBOX_BASE_CONFIG;
  };

  testOnlyNonEmptySettingsWriteConfigFile = {
    expr =
      map
        (
          settings:
          (homeConfig { modules = [ { programs.yolo = { inherit settings; }; } ]; }).xdg.configFile
            ? "yolo/config.toml"
        )
        [
          { }
          { mounts."~/notes" = "rw"; }
        ];
    expected = [
      false
      true
    ];
  };

  testDisabledToolsKeepOnlyExplicitOnes =
    let
      inherit
        (homeConfig {
          modules = [
            {
              programs.yolo.tools = {
                enable = false;
                claude-code.enable = true;
              };
            }
          ];
        })
        programs
        ;
      packages = map lib.getName programs.yolo.package.sandboxConfig.environment.systemPackages;
    in
    {
      expr = {
        commands = lib.attrNames programs.yolo.baseConfig.commands;
        hasClaudeCode = lib.elem "claude-code" packages;
        hasCodex = lib.elem "codex" packages;
      };
      expected = {
        commands = [ "claude" ];
        hasClaudeCode = true;
        hasCodex = false;
      };
    };

  testMkYoloTakesYoloModules = {
    expr =
      let
        yolo = self.lib.mkYolo {
          inherit system;
          modules = [ { programs.yolo.tools.codex.enable = false; } ];
        };
      in
      lib.elem "codex" (map lib.getName yolo.sandboxConfig.environment.systemPackages);
    expected = false;
  };

  testDisabledStateKeepsOnlyExplicitOnes =
    let
      inherit
        (homeConfig {
          modules = [
            {
              programs.yolo.state = {
                enable = false;
                ssh.enable = true;
              };
            }
          ];
        })
        programs
        ;
      inherit (programs.yolo.baseConfig) state;
    in
    {
      expr = {
        hasSsh = state ? "~/.ssh";
        hasGh = state ? "~/.config/gh";
      };
      expected = {
        hasSsh = true;
        hasGh = false;
      };
    };

  testGitCarriesOnlyIdentityByDefault = {
    expr = removeAttrs (gitConfig {
      modules = [
        {
          programs.git = {
            enable = true;
            settings = {
              user = {
                name = "Jane";
                email = "jane@example.com";
                signingKey = "~/.ssh/id_ed25519";
              };
              core.editor = "vim";
            };
          };
        }
      ];
    }) [ "filter" ];
    expected.user = {
      name = "Jane";
      email = "jane@example.com";
    };
  };

  testGitIdentityFromLastListFragmentWins = {
    expr =
      (gitConfig {
        modules = [
          {
            programs.git = {
              enable = true;
              iniContent.user = {
                name = "Jane";
                email = "first@example.com";
              };
              settings = [
                { user.email = "second@example.com"; }
                { user.email = "third@example.com"; }
              ];
            };
          }
        ];
      }).user;
    expected = {
      name = "Jane";
      email = "third@example.com";
    };
  };

  testGitCarriesIgnores = {
    expr =
      (gitConfig {
        modules = [
          {
            programs.git = {
              enable = true;
              ignores = [
                "*.swp"
                ".direnv"
              ];
            };
          }
        ];
      }).core.excludesFile;
    expected = "${pkgs.writeText "gitignore" "*.swp\n.direnv\n"}";
  };

  testDisabledGitCarriesNothing = {
    expr =
      let
        args.modules = [
          {
            programs.git = {
              enable = false;
              settings = [ { user.email = "jane@example.com"; } ];
              ignores = [ "*.swp" ];
              attributes = [ "*.pdf diff=pdf" ];
            };
          }
        ];
      in
      {
        config = removeAttrs (gitConfig args) [ "filter" ];
        inherit ((sandboxConfig args).programs.git) attributes;
      };
    expected = {
      config = { };
      attributes = "";
    };
  };

  testJujutsuCarriesOnlyIdentityByDefault = {
    expr =
      lib.importTOML
        (sandboxConfig {
          modules = [
            {
              programs.jujutsu = {
                enable = true;
                settings = {
                  user = {
                    name = "Jane";
                    email = "jane@example.com";
                  };
                  signing.key = "~/.ssh/id_ed25519";
                  ui.editor = "vim";
                };
              };
            }
          ];
        }).environment.etc."jj/config.toml".source;
    expected.user = {
      name = "Jane";
      email = "jane@example.com";
    };
  };

  testNixSettingsReplaceSandboxDefaults = {
    expr =
      let
        inherit
          (sandboxConfig {
            extraSpecialArgs.osConfig.nix.settings = {
              extra-platforms = [ "aarch64-linux" ];
              system-features = [ "kvm" ];
              secret-key-files = [ "/etc/nix/key" ];
            };
          })
          nix
          ;
      in
      {
        inherit (nix.settings) extra-platforms system-features;
        hasSecretKeyFiles = nix.settings ? secret-key-files;
      };
    expected = {
      extra-platforms = [ "aarch64-linux" ];
      system-features = [ "kvm" ];
      hasSecretKeyFiles = false;
    };
  };

  testForcedNixSettingOverridesHost = {
    expr =
      (sandboxConfig {
        modules = [
          {
            programs.yolo.modules = [
              ({ lib, ... }: { nix.settings.system-features = lib.mkForce [ "benchmark" ]; })
            ];
          }
        ];
        extraSpecialArgs.osConfig.nix.settings.system-features = [ "kvm" ];
      }).nix.settings.system-features;
    expected = [ "benchmark" ];
  };

  testTimeZoneFromHost = {
    expr =
      (sandboxConfig {
        extraSpecialArgs.osConfig.time.timeZone = "Europe/Berlin";
      }).time.timeZone;
    expected = "Europe/Berlin";
  };

  testDefaultTimeZoneInModuleOverridesHost = {
    expr =
      (sandboxConfig {
        modules = [
          {
            programs.yolo.modules = [
              ({ lib, ... }: { time.timeZone = lib.mkDefault "UTC"; })
            ];
          }
        ];
        extraSpecialArgs.osConfig.time.timeZone = "Europe/Berlin";
      }).time.timeZone;
    expected = "UTC";
  };

  testStandaloneHomeManagerKeepsSandboxDefaults = {
    expr = carriedFromHost (sandboxConfig { });
    expected = {
      timeZone = null;
      hasPlatforms = false;
      hasIdentity = false;
      hasJujutsuConfig = false;
    };
  };

  testDisabledHostCarriesOnlyExplicitIntegrations = {
    expr = carriedFromHost (sandboxConfig {
      modules = [
        {
          programs.git = {
            enable = true;
            settings.user.name = "Jane";
          };
          programs.jujutsu = {
            enable = true;
            settings.user.name = "Jane";
          };
          programs.yolo.host = {
            enable = false;
            timeZone.enable = true;
          };
        }
      ];
      extraSpecialArgs.osConfig = {
        time.timeZone = "Europe/Berlin";
        nix.settings.extra-platforms = [ "aarch64-linux" ];
      };
    });
    expected = {
      timeZone = "Europe/Berlin";
      hasPlatforms = false;
      hasIdentity = false;
      hasJujutsuConfig = false;
    };
  };
}
