# nix run 'git+file:///path/to/the/checkout?dir=packaging' -- demo
# Not in the top folder, so that the project does not look like one that needs Nix.
{
  inputs.nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";

  outputs =
    { self, nixpkgs }:
    let
      systems = [
        "x86_64-linux"
        "aarch64-linux"
      ];
      each = f: nixpkgs.lib.genAttrs systems (system: f nixpkgs.legacyPackages.${system});
    in
    {
      packages = each (pkgs: rec {
        rewind = pkgs.rustPlatform.buildRustPackage {
          pname = "rewind";
          version = (fromTOML (builtins.readFile ../Cargo.toml)).workspace.package.version;
          src = pkgs.lib.cleanSource ../.;
          cargoLock.lockFile = ../Cargo.lock;
          cargoBuildFlags = [
            "-p"
            "rewind"
          ];
          # The tests make sandboxes, which does not work inside the one that Nix builds in.
          doCheck = false;
          nativeBuildInputs = [
            pkgs.installShellFiles
            pkgs.makeWrapper
          ];
          postInstall = ''
            $out/bin/rewind man > rewind.1
            installManPage rewind.1
            installShellCompletion --cmd rewind \
              --bash <($out/bin/rewind completions bash) \
              --fish <($out/bin/rewind completions fish) \
              --zsh <($out/bin/rewind completions zsh)
            wrapProgram $out/bin/rewind --prefix PATH : ${pkgs.lib.makeBinPath [ pkgs.bubblewrap ]}
          '';
          meta = {
            description = "A coding agent for the terminal whose every step can be taken back";
            license = pkgs.lib.licenses.asl20;
            mainProgram = "rewind";
            platforms = systems;
          };
        };
        default = rewind;
      });

      devShells = each (pkgs: {
        default = pkgs.mkShell {
          packages = [
            pkgs.cargo
            pkgs.clippy
            pkgs.rustfmt
            pkgs.bubblewrap
            pkgs.python3
          ];
        };
      });
    };
}
