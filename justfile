default: check

check:
    nix flake check
    nix-unit --flake .#tests.{{ arch() }}-linux
    pytest tests/

fmt:
    nix fmt
