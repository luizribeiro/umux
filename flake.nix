{
  description = "Development environment for umux";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixpkgs-unstable";
    git-hooks = {
      url = "github:cachix/git-hooks.nix";
      inputs.nixpkgs.follows = "nixpkgs";
    };
  };

  outputs =
    {
      self,
      nixpkgs,
      git-hooks,
    }:
    let
      forEachSystem = nixpkgs.lib.genAttrs (builtins.attrNames git-hooks.lib);
    in
    {
      checks = forEachSystem (system: {
        pre-commit = git-hooks.lib.${system}.run {
          src = ./.;
          settings.rust.check.cargoDeps = nixpkgs.legacyPackages.${system}.rustPlatform.importCargoLock {
            lockFile = ./Cargo.lock;
          };
          hooks = {
            nixfmt.enable = true;
            rustfmt = {
              enable = true;
              settings.check = true;
            };
            clippy = {
              enable = true;
              extraPackages = [ nixpkgs.legacyPackages.${system}.rustc ];
              settings = {
                denyWarnings = true;
                extraArgs = "--locked --all-targets";
              };
            };
          };
        };
      });

      devShells = forEachSystem (
        system:
        let
          pkgs = nixpkgs.legacyPackages.${system};
          preCommit = self.checks.${system}.pre-commit;
        in
        {
          default = pkgs.mkShell {
            inherit (preCommit) shellHook;
            packages = preCommit.enabledPackages;
          };
        }
      );

      formatter = forEachSystem (system: nixpkgs.legacyPackages.${system}.nixfmt);
    };
}
