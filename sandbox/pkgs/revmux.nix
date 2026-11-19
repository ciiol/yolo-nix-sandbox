{
  lib,
  buildGoModule,
  fetchFromGitHub,
}:
let
  version = "0.2.8";
in
buildGoModule {
  pname = "revmux";
  inherit version;

  src = fetchFromGitHub {
    owner = "umputun";
    repo = "revmux";
    tag = "v${version}";
    hash = "sha256-dUJSs8DaTgBBEpykhZbN6XX9+3DFwxvhqNShWMSvf7A=";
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
