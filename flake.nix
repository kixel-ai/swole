{
  description = "swole: Rust benchmarks counted under its own simulator and timed in pairs";

  inputs = {
    # quest's nixpkgs, so every repository's dev shell gets the same C compiler and mbx
    # shares build scripts, proc-macros, and the crates built on them across repositories.
    nixpkgs.follows = "quest/nixpkgs";
    flake-utils.url = "github:numtide/flake-utils";
    rust-overlay = {
      url = "github:oxalica/rust-overlay";
      inputs.nixpkgs.follows = "nixpkgs";
    };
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
          # The runner, both of its binaries, with the binutils `swole inspect` disassembles with on
          # Linux; it counts on x86_64 Linux and times anywhere.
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
                # Strip the toolchain's store path from std panic locations so the runtime closure
                # does not pull in rustc, rust-src, clippy, rust-analyzer, and cross targets (~1.4 GiB).
                RUSTFLAGS = "--remap-path-prefix=${toolchain}=/rustc";
                disallowedReferences = [ toolchain ];
                nativeBuildInputs = [ pkgs.makeBinaryWrapper ];
                postInstall = lib.optionalString linux ''
                  for bin in swole cargo-swole; do
                    wrapProgram $out/bin/$bin --prefix PATH : ${pkgs.binutils-unwrapped}/bin
                  done
                '';
                # The tests run swole end to end: `just test` runs them.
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
          };
          devShells.default = pkgs.mkShell {
            packages =
              with pkgs;
              [
                toolchain
                just
                jq
                git
                gh
                release-plz
                cargo-shear
                actionlint
                yq-go
                tombi
                nixfmt
              ]
              # `swole inspect` disassembles with objdump, and a test turns off ASLR with setarch.
              ++ lib.optionals linux [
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
