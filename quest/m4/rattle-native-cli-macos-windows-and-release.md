# [M] Port macOS/Windows runner edges, retire Rust cargo-swole, and cut over publishing to snek release

## Goal

Complete the Rattle/snek rewrite of `kixel-ai/swole` by porting the macOS and Windows platform edges of `rattle/swole_cli`, deleting all remaining hand-written Rust from `crates/cargo-swole` (including the 10 legacy Rust preload `.rs` files, `build.rs`, and `just _lint-preloads`), switching `flake.nix` and GitHub Release (`cargo binstall`) binaries to native Rattle / hosted `mir2llvm` builds, and cutting over crates.io publishing (`swole`, `swole-macros`, `swolesim`, `cargo-swole`) from `release-plz` to `snek rs materialize` + `snek release`.

Non-goals: removing `crates/swole` or `crates/swole-macros` from crates.io (keep only their irreducible Rust crates.io ABI shells backed by `rattle/swole_harness_core` and `rattle/swole_attr`); removing `iced-x86` from `crates/swolesim`'s `[dev-dependencies]` (stays as the independent x86-64 test oracle); editing [VISION.md](/VISION.md) or [AGENTS.md](/AGENTS.md) without explicit maintainer agreement.

## Plan

1. **macOS and Windows platform edges in `rattle/swole_cli`:**
   - Port macOS runner hooks (`mach_timebase_info`, `proc_pidinfo`, `sysctl`, Darwin `DYLD_INSERT_LIBRARIES` preload launch, `swole bench` + `swole test`) onto hosted `mir2llvm` `MacArm64` (plus `x86_64-apple-darwin` if kept by the `Maintainer:` decision below) + a minimal audited C11 `[foreign]` shim for Mach/Darwin APIs outside `hosted.c`.
   - Port `crates/cargo-swole/src/windows.rs` (Win32 ACL/SID owner-only dirs, hybrid CPU sets, `CREATE_SUSPENDED` + `NtResumeProcess`, `QueryPerformanceFrequency`) onto hosted `mir2llvm` `WinX64` + a minimal audited C11 `[foreign]` Win32 shim, deleting `windows-sys`.
2. **Retire hand-written Rust in `crates/cargo-swole` & switch CI/packaging/releases:**
   - Replace `crates/cargo-swole/src/` with `snek rs materialize` output (with the preloads embedded from `rattle/swole_preload_core` + C11 glue so `cargo install --locked cargo-swole` works cleanly on every supported target with `.crate` size < `10 MiB`), while `flake.nix` (`packages.default`) and `.github/workflows/binaries.yml` (`cargo binstall`) ship the native Rattle / hosted `mir2llvm` executables directly.
   - Delete the 10 legacy Rust preload `.rs` files, `crates/cargo-swole/build.rs`'s `rustc` preload compilation, and `just _lint-preloads`, updating `.github/workflows/check.yml` and `flake.nix` `devShells.ci` in the same commit to run the Rattle+C preload checks and `snek prove --check`.
   - Replace `.github/workflows/release.yml`'s `release-plz` pipeline with `snek release` covering all four published crates (`swole-macros`, `swole`, `swolesim`, `cargo-swole`) with `snek rs verify-package` and Rattle interface semver gating, deleting `.release-plz.toml`.
   - Migrate integration tests to drive the native Rattle `swole` binary across all supported targets.
3. **Verify:**
   - Run full integration suites on Linux x86-64, Linux ARM64, macOS ARM64 (and Intel macOS if retained), and Windows x86-64; verify `cargo install --locked` from the packaged `.crate` on each target, `snek rs verify-package`, and `snek release publish --dry-run` on all four published crates; confirm zero hand-written shipped Rust remains outside the thin `crates/swole` and `crates/swole-macros` crates.io shells; validate end-to-end on `moq-dev/moq` and `kixel-ai/rind`.

## Hosts

- linux
- x86_64 - Linux build, `snek release` dry-run, `cargo install` check, and `just ci`
- aarch64 - ARM64 Linux build and integration suite
- macos - ARM64 macOS hosted `mir2llvm` build and `bench`/`test` integration suite
- windows - x86-64 Windows hosted `mir2llvm` build and `bench` integration suite

## Waiting

- Maintainer: decide whether to drop `x86_64-apple-darwin` (Intel macOS) prebuilt binaries at the `m4` native Rattle CLI cutover, since `mir2llvm/src/hosted.rs` currently supports only `MacArm64` (while `crates/cargo-swole/build.rs` and `announce-swole.md` currently promise `x86_64-apple-darwin` too)
  - Drop Intel macOS prebuilt binaries at the `m4` cutover and update `README.md`, `docs/reference.md`, and `binaries.yml` (Recommended) - matches `mir2llvm`'s `MacArm64`-only hosted runtime without maintaining an Intel Mac C runtime (materialized `cargo install` can remain best-effort if desired)
  - Keep `x86_64-apple-darwin` support - extend `kixel-ai/snek#940` to add `MacX64` hosted `mir2llvm` executables and ship both macOS archive architectures
- kixel-ai/snek: hosted `mir2llvm` Windows x86-64 and macOS IPC/child-process parity ([kixel-ai/snek#940](https://github.com/kixel-ai/snek/issues/940)) and `[[bin]]`/`[foreign]` crates.io materialization & `snek release` support ([kixel-ai/snek#941](https://github.com/kixel-ai/snek/issues/941)) landed and pinned

## Required

- [rattle-native-cli-bench-sim-inspect](/quest/m4/rattle-native-cli-bench-sim-inspect.md) - native Rattle Linux CLI for `sim`/`bench`/`inspect`
- [rattle-native-cli-test-and-check](/quest/m4/rattle-native-cli-test-and-check.md) - native Rattle `swole test` and `swole check`

## Related

- [native-rattle-benchmark-target-support](/quest/m4/native-rattle-benchmark-target-support.md) - orthogonal Rattle-target benchmarking quest (does not block retiring Rust `cargo-swole`)
