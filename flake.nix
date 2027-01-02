{
  description = "swole: Rust benchmarks counted under its own simulator and timed in pairs";

  nixConfig = {
    extra-substituters = [ "https://nix.kixel.quest" ];
    extra-trusted-public-keys = [ "nix.kixel.quest-2:VxG5pPqlpBKsAoH+pudaBvTehL5DRBbkMtblKZnK8qY=" ];
  };

  inputs = {
    nixpkgs.follows = "quest/nixpkgs";
    quest.url = "github:kixel-ai/quest";
  };

  outputs =
    {
      self,
      nixpkgs,
      quest,
    }:
    quest.lib.mkFlake {
      inherit self nixpkgs;
      rust = {
        extensions = [ ];
        tools = false;
      };
      # Keep `nix fmt` limited to Nix files. The workspace runs `cargo fmt` separately.
      fmt = {
        programs.rustfmt.enable = false;
        programs.shfmt.enable = false;
      };
      perSystem =
        { pkgs, system, ... }:
        let
          inherit (pkgs) lib;
          toolchain = pkgs.rust-bin.fromRustupToolchainFile ./rust-toolchain.toml;
          # Both runner binaries count on Linux and time anywhere.
          cargo-swole =
            (pkgs.makeRustPlatform {
              cargo = toolchain;
              rustc = toolchain;
            }).buildRustPackage
              {
                pname = "cargo-swole";
                version = (lib.importTOML ./Cargo.toml).workspace.package.version;
                src = lib.fileset.toSource {
                  root = ./.;
                  fileset = lib.fileset.unions [
                    ./Cargo.toml
                    ./Cargo.lock
                    ./README.md
                    # The build reads neither, so editing one keeps the package's hash.
                    (lib.fileset.difference ./crates (
                      lib.fileset.unions [
                        ./crates/cargo-swole/tests
                        (lib.fileset.fileFilter (file: file.name == "CHANGELOG.md") ./crates)
                      ]
                    ))
                  ];
                };
                cargoLock.lockFile = ./Cargo.lock;
                cargoBuildFlags = [
                  "--package"
                  "cargo-swole"
                ];
                # Strip the toolchain's store path from std panic locations so the runtime closure
                # does not pull in rustc, rust-src, clippy, rust-analyzer, and cross targets (~1.4 GiB).
                RUSTFLAGS = "--remap-path-prefix=${toolchain}=/rustc";
                disallowedReferences = [ toolchain ];
                # The tests run swole end to end: `just test` runs them.
                doCheck = false;
                meta.mainProgram = "swole";
              };
          ci-toolchain = pkgs.rust-bin.fromRustupToolchain {
            inherit ((lib.importTOML ./rust-toolchain.toml).toolchain) channel;
            profile = "minimal";
            components = [ "clippy" ];
          };
          # Only tests that build static executables should link this libc.
          static-libc = lib.optionalAttrs pkgs.stdenv.hostPlatform.isLinux {
            SWOLE_TEST_STATIC_LIBC = "${pkgs.glibc.static}/lib";
          };
        in
        {
          # Every host times; only Linux's count.
          packages = {
            default = cargo-swole;
            inherit cargo-swole;
            quest = quest.packages.${system}.default;
          };
          # Keep the original check name as an alias for external tooling.
          checks.quest-tree = self.checks.${system}.quest;
          shell = {
            packages = with pkgs; [
              cargo-shear
              cargo-deny
              cargo-semver-checks
              python3
              release-plz
              yq-go
              tombi
            ];
            # Keep the pinned compiler ahead of host rustup shims. Quest adds its Cargo shim last.
            shellHook = ''
              export PATH="${toolchain}/bin:$PATH"
            '';
          }
          // static-libc;
          devShells.ci = pkgs.mkShell (
            {
              packages = [
                ci-toolchain
                pkgs.just
              ];
            }
            // static-libc
          );
        };
    };
}
