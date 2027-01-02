# [M] Rewrite SwoleSim x86-64 translator and inspect disassembler in Rattle (replacing shipped iced-x86)

## Goal

Replace `iced-x86` in shipped runtime dependencies and move SwoleSim's x86-64 decoder, trace planner, RIP-relative relocator, encoder, IBL/direct-exit emitter, `Point`/`Undo` fault-recovery tables (`crates/swolesim/src/jit.rs`, x86-64 path of `body.rs`), and `cargo-swole`'s GAS disassembler (`crates/cargo-swole/src/inspect/disasm/x86.rs`) into a proven native Rattle crate `rattle/swolesim_x86`, keeping `iced-x86` as a `[dev-dependencies]` independent oracle for the x86-64 fuzz/soundness tests.

Non-goals: implementing a general-purpose x86-16/x86-32/system-mode assembler outside SwoleSim's 64-bit user-mode guest ISA subset (x86-64 baseline through AVX2/BMI/SHA/AES/AVX-512 elementwise as currently supported); removing `iced-x86` from `[dev-dependencies]` (keep it as a permanent independent test oracle for `test/fuzz.rs`, `test/oracle.rs`, `jit/test.rs`, and `body/test.rs`); porting x86-64 assembly trampolines or `XSAVE`/`FSGSBASE` context switching (`x86_state.rs`, handled in [rattle-swolesim-foreign-runtime-cutover](/quest/m4/rattle-swolesim-foreign-runtime-cutover.md)); changing x86-64 simulated counts or fingerprints.

## Plan

1. **Create `rattle/swolesim_x86` (`#![never_panics]`, `#![total]`, `specs/Allows.antt`):**
   - Implement a focused, bounds-proved 64-bit x86-64 instruction decoder (legacy/REX/VEX/EVEX prefixes, ModRM/SIB/disp/imm, exact memory operand + register read/write metadata, REP/gather/EVEX-masked classification, and `xchg rbx, rbx` client-request detection) and encoder covering SwoleSim's complete 64-bit guest ISA.
   - Port `jit.rs` block planning (`plan_with_features_and_prefix`, `evex_elementwise` allowlist), RIP-relative relocation, flag-free trace emission (`Emit`), direct-exit linkable stubs, IBL emission, `Point`/`Undo` fault-recovery records, and x86-64 `body.rs` leaf classification.
   - **Design the emitter for speed from the start** ([x86-64 JIT and `Sim`](https://github.com/kixel-ai/swole/blob/768441161b79395ee1e280122c34acb8856aab88/quest/m3/swolesim-x86-jit-and-sim-physics.md) steps 2-3, [mode-0 page guard](https://github.com/kixel-ai/swole/blob/768441161b79395ee1e280122c34acb8856aab88/quest/m3/swolesim-zero-trace-mode0-and-env-guard.md) step 3): encode into reused buffers with no allocation per instruction; hold `TRACE_PTR` in a register across a block and advance it once; keep `blocks_left` a decrement-by-1 counter and a thread's turn at 2,047 blocks, so threaded counts and the self-modifying-code exit do not move, and defer only the trace drain past a turn, up to an L2-sized watermark, when no other guest thread is waiting; move the indirect-branch miss stub out of line and size that table by measurement.
   - If [snek-workspace-bootstrap](/quest/m4/snek-workspace-bootstrap.md) measured it as a go, emit trace-free `mode == 0` blocks behind a per-mode option, keeping only the `Point` recovery metadata. The option stays off until [rattle-swolesim-foreign-runtime-cutover](/quest/m4/rattle-swolesim-foreign-runtime-cutover.md) guards the `ENV`/`environ` pages, since without the guard setup reads would go unrecorded.
   - Port GAS mnemonic/operand formatting and PLT/GOT symbol annotation from `crates/cargo-swole/src/inspect/disasm/x86.rs`.
2. **Permanent differential oracle & numeric speed gate before cutting over:**
   - Add a permanent `[dev-dependencies]` differential test comparing `swolesim_x86` decode/length/memory-access/GAS output against `iced-x86` across `jit/test.rs`, `body/test.rs`, `test/fuzz.rs`'s arbitrary-encoding corpus, and compiled binaries of `moq-dev/moq` and `kixel-ai/rind` (fail-closed on any mismatch).
   - Verify full architectural-state parity (all 16 GPRs, `RFLAGS`, `XMM`/`YMM`/`ZMM`, `k0–k7` masks, memory, faults, and PMU retired-instruction counts) via `crates/swolesim/src/test/oracle.rs`.
   - **Hard speed gate before deleting Rust `jit.rs`:** measure 3-run median wall-clock `swole sim` turnaround at default `--jobs` on `moq-dev/moq` and `kixel-ai/rind` against the single pinned pre-`m4` Rust baseline commit recorded in [quest/m4/README.md](/quest/m4/README.md) and stay within the shared **≤ 5% cumulative wall-clock budget** (with **0 count diffs**).
3. **Materialize & cut over:**
   - Emit via `mir2rs`, replace `crates/swolesim/src/jit.rs` and `crates/cargo-swole/src/inspect/disasm/x86.rs`, remove `iced-x86` from runtime `[dependencies]` of `swolesim` and `cargo-swole` (retaining `iced-x86` strictly in `crates/swolesim`'s `[dev-dependencies]` so soundness tests keep an independent oracle), and pass `snek prove --check`, `snek tv`, and `nix develop --command quest gate just ci`.

## Hosts

- linux
- x86_64 - native x86-64 differential oracle, PMU parity, speed gate, and encoding fuzzer

## Required

- [snek-workspace-bootstrap](/quest/m4/snek-workspace-bootstrap.md) - establishes `snek.toml`, `rattle/`, and CI proving gates
- [swolesim-host-isolation-and-wake-fixes](/quest/m3/swolesim-host-isolation-and-wake-fixes.md) - lands `#642` fail-closed 16-bit relative near branch rejection in `jit.rs` first
- [x86-oracle-full-state-and-pmu-hardening](/quest/m3/x86-oracle-full-state-and-pmu-hardening.md) - completes `K0`/`MXCSR`/`x87` checks in `oracle::Snapshot` and hardens x86-64 PMU validation before porting
- [split-swolesim-arch-and-monoliths](/quest/m3/split-swolesim-arch-and-monoliths.md) - moves x86-64 execution out of `dispatch/mod.rs` before porting
