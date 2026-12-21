{
  description = "rig - work with your servers over SSH through short aliases";

  inputs.nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";

  outputs =
    { self, nixpkgs }:
    let
      systems = [
        "x86_64-linux"
        "aarch64-linux"
        "x86_64-darwin"
        "aarch64-darwin"
      ];
      forAllSystems = f: nixpkgs.lib.genAttrs systems f;
      cargoToml = nixpkgs.lib.importTOML ./Cargo.toml;

      # Written by .github/workflows/release.yml: the version and the SRI hash
      # of each published release archive. While `hashes` is empty -- i.e.
      # before the first binary release -- the flake builds from source instead.
      release = builtins.fromJSON (builtins.readFile ./release-hashes.json);

      # Nix system -> Rust target triple used in the release archive names.
      targetFor = {
        "x86_64-linux" = "x86_64-unknown-linux-musl";
        "aarch64-linux" = "aarch64-unknown-linux-musl";
        "x86_64-darwin" = "x86_64-apple-darwin";
        "aarch64-darwin" = "aarch64-apple-darwin";
      };

      # rig shells out to ssh, tar and rsync. These are appended to PATH as a
      # fallback for minimal profiles that lack them, never prepended: the
      # user's own ssh must win, because ~/.ssh/config is written for it.
      # macOS's ssh accepts Apple-only options such as `UseKeychain`, which
      # nixpkgs' openssh rejects as a fatal config error.
      wrap = pkgs: ''
        wrapProgram $out/bin/rig \
          --suffix PATH : ${
            pkgs.lib.makeBinPath [
              pkgs.openssh
              pkgs.gnutar
              pkgs.rsync
            ]
          }
      '';

      meta =
        pkgs: with pkgs.lib; {
          description = cargoToml.package.description;
          homepage = "https://github.com/Pingid/rig";
          license = licenses.mit;
          platforms = platforms.unix;
          mainProgram = "rig";
        };

      # Install the published release binary for this system.
      mkBinaryRig =
        pkgs: system:
        let
          target = targetFor.${system};
        in
        pkgs.stdenv.mkDerivation {
          pname = "rig";
          version = release.version;
          src = pkgs.fetchurl {
            url = "https://github.com/Pingid/rig/releases/download/v${release.version}/rig-${release.version}-${target}.tar.gz";
            hash = release.hashes.${target};
          };
          sourceRoot = "rig-${release.version}-${target}";

          nativeBuildInputs = [ pkgs.makeWrapper ];
          # Nothing to compile, but the stdenv fixup phase still (re)signs the
          # downloaded Mach-O binary on Darwin.
          dontBuild = true;
          installPhase = ''
            runHook preInstall
            mkdir -p $out/bin
            cp rig $out/bin/rig
            ${wrap pkgs}
            runHook postInstall
          '';

          meta = meta pkgs;
        };

      # Fallback: build from source, e.g. before the first binary release.
      mkSourceRig =
        pkgs:
        pkgs.rustPlatform.buildRustPackage {
          pname = "rig";
          inherit (cargoToml.package) version;
          src = pkgs.lib.cleanSource self;
          cargoLock.lockFile = ./Cargo.lock;

          nativeBuildInputs = [ pkgs.makeWrapper ];
          # The integration tests run the binary against a fake ssh written in sh.
          # fish answers remote flag completions (`ls -<TAB>`, `git --<TAB>`), which
          # bash alone cannot; the completion tests ask for both.
          nativeCheckInputs = [
            pkgs.bash
            pkgs.fish
            pkgs.git
          ];

          postInstall = wrap pkgs;

          meta = meta pkgs;
        };

      mkRig =
        pkgs: system:
        if release.hashes ? ${targetFor.${system}} then mkBinaryRig pkgs system else mkSourceRig pkgs;
    in
    {
      packages = forAllSystems (system: {
        default = mkRig nixpkgs.legacyPackages.${system} system;
      });

      apps = forAllSystems (system: {
        default = {
          type = "app";
          program = "${self.packages.${system}.default}/bin/rig";
        };
      });

      devShells = forAllSystems (
        system:
        let
          pkgs = nixpkgs.legacyPackages.${system};
        in
        {
          default = pkgs.mkShell {
            packages = [
              pkgs.cargo
              pkgs.rustc
              pkgs.clippy
              pkgs.rustfmt
              pkgs.rust-analyzer
            ];
          };
        }
      );

      checks = forAllSystems (
        system:
        let
          pkgs = nixpkgs.legacyPackages.${system};
        in
        {
          # Always builds and tests from source, even when a release binary
          # exists, so the checks actually cover the current tree.
          build = mkSourceRig pkgs;

          fmt =
            pkgs.runCommand "rig-fmt"
              {
                nativeBuildInputs = [
                  pkgs.cargo
                  pkgs.rustfmt
                ];
              }
              ''
                cd ${self}
                cargo fmt --check
                touch $out
              '';

          clippy = (mkSourceRig pkgs).overrideAttrs (old: {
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
        }
      );
    };
}
