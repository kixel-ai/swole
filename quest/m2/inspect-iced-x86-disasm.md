# [S] Replace external objdump in swole inspect with in-process iced-x86 disassembly

## Goal

`swole inspect` (both SwoleSim and `--native`) disassembles x86_64 ELF functions in-process using the `iced-x86` crate already bundled in `cargo-swole`, driving diff normalization and branch-target matching from decoded instruction fields instead of text parsing, removing the external `objdump` (`binutils`) runtime prerequisite and `pkgs.binutils-unwrapped` from `flake.nix`'s runtime closure, and retiring the `objdump` check from `swole doctor`.

Non-goals: adding non-x86_64 disassembly (`swole inspect` and `swole inspect --native` are strictly x86_64 Linux); adding any new disassembler dependency; blocking [announce-swole](/quest/m2/announce-swole.md) on this quest.

## Plan

Decided 2026-12-25 (maintainer, `/quest-plan`, delegated): ✅ enable `iced-x86`'s existing `"gas"` formatter feature to disassemble directly from `object 0.41.1` `.text` bytes in `inspect.rs` and `inspect/native.rs`, keep decoded branch-target and symbol metadata on `Insn` so `normal()`/`landing()` do not depend on `objdump`'s text syntax, delete the `objdump` subprocess and `binutils-unwrapped` runtime dependency, retire the `objdump` check from `swole doctor` (bumping `doctor::SCHEMA_VERSION` from `2` to `3` with a `feat!:` PR title), and keep this quest independent in `m2` without modifying `announce-swole.md`'s existing `## Required` list (rejected: keeping external `objdump` and `binutils-unwrapped` beside an already-bundled `iced-x86` decoder; regex-parsing `GasFormatter` strings with `objdump`-specific `normal()`/`target()` logic; gating `announce-swole.md` on this quest).

Implementation guidance:

- **In-process disassembly & structured diff metadata (`crates/cargo-swole/Cargo.toml`, `src/inspect.rs`, `src/inspect/native.rs`):**
  - Add `"gas"` to `iced-x86`'s existing feature list in `crates/cargo-swole/Cargo.toml:48` (keeping AT&T/GAS disassembly output readable).
  - Replace `objdump()` (`inspect.rs:924-995`) and its caller in `inspect/native.rs:245` with an in-process decoder using `iced_x86::Decoder::with_ip(64, bytes, start, DecoderOptions::NONE)` + `iced_x86::GasFormatter` (with a `SymbolResolver` backed by the ELF's parsed symbols demangled via `rustc-demangle`) over the symbol's `.text` bytes read via `object 0.41.1`.
  - Store decoded metadata directly on `Insn` (e.g., `branch_target: Option<u64>` from `Instruction::near_branch_target()`, and resolved call/RIP-relative target symbol name + normalized mnemonic/operand representation from decoded `iced_x86::Instruction` fields) rather than scraping `objdump`-specific bare-hex / `(%rip)` / `<sym+0x...>` text in `shown()` / `symbol()` / `normal()` / `target()` (`inspect.rs:979-1055`). `GasFormatter` emits `jne sym+0x12`, `0x...`, and `lea 0x110E,%rax` rather than `objdump`'s bare hex and `# <sym>` comments, so `landing()` and `normal()` must read decoded fields directly to preserve accurate diff alignment and `Step::Retargeted` detection when a function shifts or grows.
  - Keep the instruction-address coverage check in `disassemble()` (`inspect.rs:928-941`) and `inspect/native.rs:253` so misread/unmatched sample addresses still fail loud.
- **Remove `objdump` runtime dependency & `doctor` check (`src/doctor.rs`, `flake.nix`, `docs/reference.md`, `README.md`):**
  - Delete `inspect::disassembler()` (`inspect.rs:125`), `OBJDUMP` (`inspect.rs:35`), and `doctor::objdump()` (`doctor.rs:186,444-455`), updating `doctor::USAGE` and bumping `doctor::SCHEMA_VERSION` from `2` to `3` (`doctor.rs:27`) per `AGENTS.md` (breaking change: `feat!:`).
  - Remove `pkgs.binutils-unwrapped` from `flake.nix`'s `cargo-swole` runtime wrapper (`flake.nix:108`; verify `nix build .#cargo-swole` closure size drops cleanly).
  - Update `USAGE` (`lib.rs:137`), `docs/reference.md`, and `crates/cargo-swole/tests/integration/` (removing `objdump`-absence failure tests and verifying `swole inspect` works with a minimal `PATH` lacking `objdump`).
- **Tests:** Add unit tests feeding real decoded x86_64 instruction bytes through the new decoder + `normal()` + `landing()` + `settle()` (verifying shifted functions, RIP-relative loads, cross-symbol calls, and retargeted in-function branches diff accurately), plus integration tests running `swole inspect` standalone and `<base>` compare without `objdump` on `PATH`.

## Related

- [announce-swole](/quest/m2/announce-swole.md) - benefits if this lands ahead of announcement
- [audit-cost](/quest/m3/audit-cost.md) - tracks the Nix `cargo-swole` runtime closure size
