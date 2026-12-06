{
  description = "swole: Rust benchmarks counted under stock Valgrind and timed in pairs";

  inputs = {
    # quest's nixpkgs, so every repository's dev shell gets the same C compiler and mbx
    # shares build scripts, proc-macros, and the crates built on them across repositories.
    nixpkgs.follows = "quest/nixpkgs";
    flake-utils.url = "github:numtide/flake-utils";
    rust-overlay = {
      url = "github:oxalica/rust-overlay";
      inputs.nixpkgs.follows = "nixpkgs";
    };
    # The quest CLI, which also serves the quest guide and skills the stubs in
    # .claude/skills call. Bump the rev to upgrade them.
    quest = {
      url = "github:kixel-ai/quest";
      inputs.flake-utils.follows = "flake-utils";
    };
  };

  outputs =
    {
      self,
      nixpkgs,
      flake-utils,
      rust-overlay,
      quest,
      ...
    }:
    flake-utils.lib.eachSystem
      [
        "x86_64-linux"
        "aarch64-linux"
        # No x86_64-darwin: nixpkgs no longer evaluates it.
        "aarch64-darwin"
      ]
      (
        system:
        let
          pkgs = import nixpkgs {
            inherit system;
            overlays = [ (import rust-overlay) ];
          };
          inherit (pkgs) lib;
          linux = pkgs.stdenv.hostPlatform.isLinux;
          toolchain = pkgs.rust-bin.fromRustupToolchainFile ./rust-toolchain.toml;
          quest-cli = quest.packages.${system}.default;
          # The Valgrind swole counts under. Another can count differently, so a nixpkgs bump
          # that moves it fails here, and moves only by editing the version, a visible change;
          # its version also starts new series through each count's fingerprint. It carries
          # nix/valgrind-guest-rdtsc-rdrand.patch, whose `--vex-guest-rdtsc=counter` and
          # `--vex-guest-rdrand=no` every count passes: a guest's RDTSC, RDRAND and RDSEED
          # otherwise read the host's hardware, which no preload can intercept.
          valgrind =
            lib.throwIfNot (pkgs.valgrind.version == "3.27.1")
              "nixpkgs moved Valgrind to ${pkgs.valgrind.version}: bump the version flake.nix pins for swole"
              (
                pkgs.valgrind.overrideAttrs (old: {
                  patches = (old.patches or [ ]) ++ [ ./nix/valgrind-guest-rdtsc-rdrand.patch ];
                })
              );
          # The runner, both of its binaries, with its Valgrind on Linux, the one place it
          # counts, and the binutils `swole inspect` disassembles with; it times anywhere.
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
                    ./crates
                  ];
                };
                cargoLock.lockFile = ./Cargo.lock;
                cargoBuildFlags = [
                  "--package"
                  "cargo-swole"
                ];
                nativeBuildInputs = [ pkgs.makeBinaryWrapper ];
                postInstall = lib.optionalString linux ''
                  for bin in swole cargo-swole; do
                    wrapProgram $out/bin/$bin --prefix PATH : ${valgrind}/bin:${pkgs.binutils}/bin
                  done
                '';
                # The tests run Valgrind: `just test` runs them.
                doCheck = false;
                meta.mainProgram = "swole";
              };
        in
        {
          # Every host times; only x86_64 Linux's counts, which the fingerprint reads CPUID for.
          packages = {
            default = cargo-swole;
            inherit cargo-swole;
            quest = quest-cli;
          }
          # For a program bracketing its benchmarks itself, whose hooks build against the
          # header of the Valgrind swole counts under, so a bump moves both.
          // lib.optionalAttrs linux { inherit valgrind; };
          devShells.default = pkgs.mkShell {
            packages =
              with pkgs;
              [
                toolchain
                quest-cli
                just
                jq
                git
                gh
                release-plz
                cargo-shear
                cargo-sort
                actionlint
                yq-go
                taplo
                nixfmt
              ]
              # The tests count under its Valgrind, `swole inspect` disassembles with objdump, and a
              # preload test widens its affinity with taskset.
              ++ lib.optionals linux [
                valgrind
                binutils
                util-linux
              ];
            # The toolchain above shadows the Cargo shim `mbx setup` installs, so put the shim back
            # in front: every build, and each fixture build a test runs through swole, then shares
            # mbx's cache. `setup --status` names the shim on its first line; its exit code also
            # covers unrelated setup, so only the shim existing decides. Hosts without mbx, such
            # as CI's, keep the toolchain's cargo.
            shellHook = ''
              shim=$(mbx setup --status 2>/dev/null | sed -n '1s/.*: //p' || true)
              if [ -x "$shim" ]; then
                export PATH="$(dirname "$shim"):$PATH"
              fi
            '';
          };
          formatter = pkgs.nixfmt;
          checks.quest-tree = pkgs.runCommand "quest-tree" { nativeBuildInputs = [ quest-cli ]; } ''
            quest --root ${self} check
            touch "$out"
          '';
        }
      );
}
