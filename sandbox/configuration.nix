{
  pkgs,
  ...
}:
{
  boot.isContainer = true;

  documentation.man = {
    enable = true;
    generateCaches = true;
  };

  i18n.defaultLocale = "C.UTF-8";

  programs = {
    bash = {
      enable = true;
      completion.enable = true;
    };
    git = {
      enable = true;
      lfs.enable = true;
    };
    direnv = {
      enable = true;
      silent = true;
      nix-direnv.enable = true;
    };
    less.enable = true;
    # systemd-ssh-proxy makes ssh Include a config file from /nix/store. Its
    # owner, host root, is unmapped in the sandbox's user namespace and shows
    # as the overflow UID, so OpenSSH's ownership check fails and aborts every
    # connection. The proxy only reaches local VMs and containers, which don't
    # exist here.
    ssh.systemd-ssh-proxy.enable = false;
  };

  environment = {
    variables.SHELL = "/run/current-system/sw/bin/bash";

    extraInit = ''
      if [ -n "''${YOLO_HOST_TERMINFO_DIRS:-}" ]; then
        export TERMINFO_DIRS="$YOLO_HOST_TERMINFO_DIRS:''${TERMINFO_DIRS:-}"
      fi
    '';

    etc."uv/uv.toml".source =
      let
        tomlFormat = pkgs.formats.toml { };
      in
      tomlFormat.generate "uv-config" {
        python-preference = "only-system";
      };

    systemPackages = with pkgs; [
      coreutils
      pkgsStatic.busybox
      bashInteractive
      gnugrep
      gnused
      findutils
      nix
      cacert
      curl
      ripgrep
      fd
      tree
      which
      file
      fzf
      jq
      gawk
      diffutils
      gnupatch
      gh
      openssh
      age
      sops
      gnutar
      gzip
      xz
      zip
      unzip
      gnumake
      procps
      wget
      dnsutils
      sqlite
      postgresql
      podman-compose
      uv
      (python3.withPackages (
        ps: with ps; [
          numpy
          pandas
          scipy
          matplotlib
          requests
          beautifulsoup4
          lxml
          scikit-learn
          sympy
          pillow
          openpyxl
          pyyaml
          httpx
        ]
      ))
    ];
  };

  nix = {
    settings.experimental-features = [
      "nix-command"
      "flakes"
    ];
    # Only the store db and daemon socket are mounted from /nix/var/nix, so
    # root's channels profile never exists here. Leaving it in NIX_PATH makes
    # every lookup that misses nixpkgs=flake:nixpkgs warn about it, and nixpkgs
    # itself looks up <nixpkgs-overlays> on every impure evaluation.
    channel.enable = false;
  };

  virtualisation.containers = {
    enable = true;
    containersConf.settings.engine.cgroup_manager = "cgroupfs";
  };

  virtualisation.podman = {
    enable = true;
    dockerCompat = true;
  };

  system.stateVersion = "26.05";
}
