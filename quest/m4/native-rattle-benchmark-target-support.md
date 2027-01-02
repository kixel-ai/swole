# [M] Support benchmarking native Rattle (snek) targets alongside Rust (Cargo) targets

## Goal

Ship a zero-config native Rattle benchmark harness (`rattle/swole_harness`) speaking `SWOLE_PROTOCOL` v3 + SwoleSim client requests, and decouple benchmark discovery, base-commit worktree comparison, symbol demangling, and stdlib frame classification in `swole` behind a target-provider interface supporting both native Rattle (`snek.toml`) and Rust (`Cargo.toml`) repositories across `sim`, `bench`, `inspect`, and `list` (fulfilling the maintainer's 2027-01-01 direction to benchmark both native Rattle and Rust targets once `VISION.md` / `AGENTS.md` scope wording is updated).

Non-goals: adding a config file (`swole.toml`) to choose between Rattle and Rust (auto-detect from workspace files `snek.toml` / `Cargo.toml`, or target selectors); retiring Cargo/Rust benchmark support (`kixel-ai/rind` and crates.io Rust consumers remain first-class); changing `SWOLE_PROTOCOL` v3 wire semantics for Rust `crates/swole` consumers; expanding SwoleSim to general scripting/foreign runtimes outside native Rust and native Rattle binaries.

## Plan

1. **Update scope docs upon maintainer sign-off:**
   - Once the `Maintainer:` wait below is approved, update [VISION.md](/VISION.md) and [AGENTS.md](/AGENTS.md) to reflect supporting both native Rattle and Rust benchmark targets (lifting the Rust-only refusal specifically for native Rattle executables).
2. **Native Rattle benchmark harness (`rattle/swole_harness`):**
   - Compose `rattle/swole_harness_core` with compiler-collected `#[bench]` registration ([kixel-ai/rattle#243](https://github.com/kixel-ai/rattle/issues/243)) and Rattle's portable SwoleSim client-request intrinsic (`core::hint::client_request`), plus `core::hint::black_box`, `Iterations`, `Counter`/`Peak`, `WithThroughput`, and `SWOLE_PROTOCOL` v3 stdin/stdout handling.
   - Support both Rattle's verified native x86-64 `-O3` binaries and `mir2llvm` hosted executables (`x86_64-linux`, `aarch64-linux`, `aarch64-darwin`, `x86_64-windows`).
   - Handle static Rattle binaries (without glibc `malloc`) cleanly in `swolesim` and `swole bench` (reporting static/custom-allocator status rather than falsely claiming zero heap allocations).
3. **Target-provider abstraction in `rattle/swole_cli`:**
   - Extract a clean discovery + `<base>` checkout provider interface separating Cargo/Rust from Rattle/`snek` (invoking `snek build --bench --json` from [kixel-ai/snek#942](https://github.com/kixel-ai/snek/issues/942) in the working tree and `<base>` worktree).
   - Generalize `rattle/swole_report` (`sites`), `rattle/swolesim_elf` (`frame`), `rattle/swole_inspect`, `rattle/swole_protocol` (`fingerprint`), and `rattle/swole_cli` (`sampling`) so Rattle stdlib paths, Rattle symbol names, DWARF `.rt` line tables, and `snek`/Rattle compiler flags work identically to Rust targets (letting `swole inspect` map assembly directly to `.rt` lines without `mir.map`).
4. **Verify:**
   - Run `swole list`, `swole sim`, `swole sim HEAD`, `swole bench`, and `swole inspect` end-to-end on native Rattle benchmarks inside `kixel-ai/swole` (`rattle/*`) and verify zero regression on Rust targets in `moq-dev/moq` and `kixel-ai/rind`; confirm `kixel-ai/snek` can invoke `swole sim` in place of Valgrind Callgrind.

## Hosts

- linux
- x86_64 - native Rattle x86-64 `-O3` + hosted `mir2llvm` `sim`/`bench`/`inspect`
- aarch64 - hosted `mir2llvm` ARM64 Linux `sim`/`bench`/`inspect`
- macos - hosted `mir2llvm` ARM64 macOS `bench`

## Waiting

- Maintainer: approve updating the Rust-only wording in `VISION.md` and `AGENTS.md` to admit native Rattle (`snek`) benchmark targets alongside Rust targets (while keeping non-Rust/non-Rattle runtimes refused loudly)
  - Approve updating `VISION.md` and `AGENTS.md` for native Rattle + Rust targets (Recommended) - matches the 2027-01-01 Rattle/snek rewrite directive and lets `kixel-ai/snek` retire Valgrind Callgrind
  - Keep `swole` Rust-only and drop this quest - preserves Rust-only scope in `VISION.md`/`AGENTS.md`, leaving native Rattle crates on Valgrind Callgrind
- kixel-ai/rattle: compiler-collected `#[bench]` registration and portable SwoleSim client-request intrinsic ([kixel-ai/rattle#243](https://github.com/kixel-ai/rattle/issues/243)) landed and pinned
- kixel-ai/snek: client-request intrinsic lowering (`mir2llvm`/`mir2rs`/`mir2llvm-tv`) and structured `snek build --bench --json` with DWARF `.rt` line info ([kixel-ai/snek#942](https://github.com/kixel-ai/snek/issues/942)) landed and pinned

## Required

- [rattle-harness-core-and-attr-validation](/quest/m4/rattle-harness-core-and-attr-validation.md) - shared `SWOLE_PROTOCOL` v3 harness core and attribute validator
- [rattle-protocol-fingerprint-and-cli](/quest/m4/rattle-protocol-fingerprint-and-cli.md) - Rattle CLI/protocol/fingerprint core
- [rattle-profile-diagnose-and-reports](/quest/m4/rattle-profile-diagnose-and-reports.md) - Rattle `sites` attribution module extended for Rattle frames
- [rattle-swolesim-sim-and-elf](/quest/m4/rattle-swolesim-sim-and-elf.md) - Rattle `frame`/ELF/DWARF/`inspect` modules extended for `.rt` lines
- [rattle-native-cli-bench-sim-inspect](/quest/m4/rattle-native-cli-bench-sim-inspect.md) - native Rattle CLI runner where the target-provider interface plugs in
