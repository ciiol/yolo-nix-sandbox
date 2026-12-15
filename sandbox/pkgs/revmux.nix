{
  lib,
  buildGoModule,
  fetchFromGitHub,
}:
let
  version = "0.6.0";
in
buildGoModule {
  pname = "revmux";
  inherit version;

  src = fetchFromGitHub {
    owner = "umputun";
    repo = "revmux";
    tag = "v${version}";
    hash = "sha256-pUISqudAeo7GDK6G8JLo3frfP7eA4YJck8UV6U+lyKQ=";
  };

  vendorHash = null;

  doCheck = false;

  subPackages = [ "app/revmux" ];

  ldflags = [
    "-s"
    "-w"
    "-X main.revision=v${version}"
  ];

  meta = {
    description = "Supervised multi-agent code review with parallel claude and codex subprocesses";
    homepage = "https://github.com/umputun/revmux";
    license = lib.licenses.mit;
    mainProgram = "revmux";
  };
}
