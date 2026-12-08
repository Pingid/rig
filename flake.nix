{
  description = "rig - work with your servers over SSH through short aliases";

  inputs.nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";

  outputs = { self, nixpkgs }:
    let
      systems = [ "x86_64-linux" "aarch64-linux" "x86_64-darwin" "aarch64-darwin" ];
      forAllSystems = f: nixpkgs.lib.genAttrs systems f;
      cargoToml = nixpkgs.lib.importTOML ./Cargo.toml;

      mkRig = pkgs: pkgs.rustPlatform.buildRustPackage {
        pname = "rig";
        inherit (cargoToml.package) version;
        src = pkgs.lib.cleanSource self;
        cargoLock.lockFile = ./Cargo.lock;

        nativeBuildInputs = [ pkgs.makeWrapper ];
        # The integration tests run the binary against a fake ssh written in sh.
        # fish answers remote flag completions (`ls -<TAB>`, `git --<TAB>`), which
        # bash alone cannot; the completion tests ask for both.
        nativeCheckInputs = [ pkgs.bash pkgs.fish pkgs.git ];

        # rig shells out to ssh, tar and rsync. These are appended to PATH as a
        # fallback for minimal profiles that lack them, never prepended: the
        # user's own ssh must win, because ~/.ssh/config is written for it.
        # macOS's ssh accepts Apple-only options such as `UseKeychain`, which
        # nixpkgs' openssh rejects as a fatal config error.
        postInstall = ''
          wrapProgram $out/bin/rig \
            --suffix PATH : ${pkgs.lib.makeBinPath [
              pkgs.openssh
              pkgs.gnutar
              pkgs.rsync
            ]}
        '';

        meta = with pkgs.lib; {
          description = cargoToml.package.description;
          homepage = "https://github.com/Pingid/rig";
          license = licenses.mit;
          platforms = platforms.unix;
          mainProgram = "rig";
        };
      };
    in
    {
      packages = forAllSystems (system: {
        default = mkRig nixpkgs.legacyPackages.${system};
      });

      apps = forAllSystems (system: {
        default = {
          type = "app";
          program = "${self.packages.${system}.default}/bin/rig";
        };
      });

      devShells = forAllSystems (system:
        let pkgs = nixpkgs.legacyPackages.${system};
        in {
          default = pkgs.mkShell {
            packages = [ pkgs.cargo pkgs.rustc pkgs.clippy pkgs.rustfmt pkgs.rust-analyzer ];
          };
        });

      checks = forAllSystems (system:
        let pkgs = nixpkgs.legacyPackages.${system};
        in {
          # Runs `cargo test` as part of the build.
          build = self.packages.${system}.default;

          fmt = pkgs.runCommand "rig-fmt"
            { nativeBuildInputs = [ pkgs.cargo pkgs.rustfmt ]; } ''
            cd ${self}
            cargo fmt --check
            touch $out
          '';

          clippy = self.packages.${system}.default.overrideAttrs (old: {
            pname = "rig-clippy";
            nativeBuildInputs = old.nativeBuildInputs ++ [ pkgs.clippy ];
            buildPhase = ''
              runHook preBuild
              cargo clippy --offline --all-targets -- -D warnings
              runHook postBuild
            '';
            doCheck = false;
            installPhase = "touch $out";
            postInstall = "";
          });
        });
    };
}
