# [M] Rewrite SwoleSim AArch64 translator and inspect disassembler in Rattle

## Goal

Move SwoleSim's entire OS-independent AArch64 decoder, ISA allowlist, exclusive-monitor rewriter, pinned `MRS` sysreg policy, block translator/relocator/encoder, leaf-body classifier (`crates/swolesim/src/aarch64/{decode.rs, emit.rs, mod.rs [plus m3 split submodules], linux/baseline.rs, linux/exclusive.rs, linux/sysreg.rs}`, AArch64 path of `body.rs`), and `cargo-swole`'s AArch64 disassembler/CFG `adrp` analyzer (`crates/cargo-swole/src/inspect/disasm/arm.rs`) into a proven native Rattle crate `rattle/swolesim_arm64` — eliminating `yaxpeax-arm` and `yaxpeax-arch` and materializing via `snek rs materialize`.

Non-goals: porting AArch64 assembly trampolines (`aarch64/trampoline.rs`) or `dc cvau`/`ic ivau`/`isb` cache flush (`aarch64/cache.rs`, handled in [rattle-swolesim-foreign-runtime-cutover](/quest/m4/rattle-swolesim-foreign-runtime-cutover.md)); adding Apple Silicon macOS SwoleSim support (recorded as a production no-go in [docs/sim-apple-silicon.md](/docs/sim-apple-silicon.md), though keeping `swolesim_arm64` OS-independent remains clean); changing AArch64 guest instruction/cycle counts or `AT_HWCAP` gating rules.

## Plan

1. **Create `rattle/swolesim_arm64` (`#![never_panics]`, `#![total]`, `specs/Allows.antt`):**
   - Port `aarch64/decode.rs` (including 5-word Valgrind/SwoleSim client-request folding), `aarch64/emit.rs`, `aarch64/simd.rs`, `linux/baseline.rs` (Armv8.0-A + FP + ASIMD + Armv8.0 crypto from [#630](https://github.com/kixel-ai/swole/pull/630) + `LSE`/`CRC32`/`DOTPROD`/`RDM`/Armv8.2 crypto from [#648](https://github.com/kixel-ai/swole/pull/648)), `linux/exclusive.rs`, `linux/sysreg.rs`, and AArch64 `body.rs` leaf classification.
   - Port the block translator, `x28`/`x30` remapping, PC-relative relocation, block chaining, and trace-emission codegen, proving buffer-bounds safety, monotone block layout, and zero panics across all 32-bit instruction words while keeping the translator OS-independent.
   - **Design the translator for speed from the start** ([AArch64 fast path](https://github.com/kixel-ai/swole/blob/768441161b79395ee1e280122c34acb8856aab88/quest/m3/aarch64-swolesim-fast-path.md) steps 2-5), since the Rust one returns to the dispatcher after every block:
     - Before chaining, make `aarch64/cache.rs` change protection only on the pages it writes, not the whole 256 MiB cache, and read `CTR_EL0` once (step 2). Otherwise every patched exit pays two full-range `mprotect` calls. The mapping stays private, so a forked child cannot overwrite code its parent is running; prove that with a test.
     - Chain direct branches within a mode, look up indirect branches in a table, and index exits by id. Never chain into a block with an atomic access: its alignment and shared-memory refusals must still run.
     - Give each side of a conditional branch its own exit, and recover faults from per-instruction metadata, so neither reads the trace buffer.
     - Count `blocks_left` down without touching the flags, decode each instruction once, lay out a block without repeated scans, emit the shortest immediates, and resolve a function's name only for an error.
     - If [snek-workspace-bootstrap](/quest/m4/snek-workspace-bootstrap.md) measured it as a go, emit trace-free `mode == 0` blocks behind a per-mode option that stays off until [rattle-swolesim-foreign-runtime-cutover](/quest/m4/rattle-swolesim-foreign-runtime-cutover.md) guards the `ENV`/`environ` pages.
   - Port `cargo-swole/src/inspect/disasm/arm.rs` text formatting and `adrp`+offset CFG symbol resolution into `swolesim_arm64`, replacing `yaxpeax-arm` and `yaxpeax-arch`.
2. **Numeric speed gate, cutover, and verification:**
   - **Hard speed gate before deleting Rust:** measure 3-run median wall-clock `swole sim` turnaround at default `--jobs` on `aarch64-unknown-linux-gnu` (`moq-dev/moq` and `kixel-ai/rind`) against the single pinned pre-`m4` Rust baseline commit recorded in [quest/m4/README.md](/quest/m4/README.md) and stay within the shared **≤ 5% cumulative wall-clock budget** (with **0 count diffs**).
   - Emit via `mir2rs`, replace the Rust modules in `crates/swolesim/src/aarch64/` and `crates/cargo-swole/src/inspect/disasm/arm.rs`, and remove `yaxpeax-arm` and `yaxpeax-arch` from `crates/cargo-swole/Cargo.toml`.
   - Prove full-state parity (all GPRs `x0–x30`, `sp`, `q0–q31`, `nzcv`, `fpcr`, `fpsr`, memory, exclusive monitors, sequence fuzzer, and PMU parity from [#647](https://github.com/kixel-ai/swole/pull/647)) via `aarch64/test.rs`, `aarch64/native_test.rs`, `just arm-compare`, and `tests/integration/inspect.rs`; pass `snek prove --check`, `snek tv`, and `nix develop --command quest gate just ci`.

## Hosts

- linux
- aarch64 - native AArch64 oracle, `native_test.rs`, speed gate, and `azure-arm` parity validation
- x86_64 - `snek prove --check` and cross-check CI

## Required

- [snek-workspace-bootstrap](/quest/m4/snek-workspace-bootstrap.md) - establishes `snek.toml`, `rattle/`, and CI proving gates
- [aarch64-monitor-and-lse2-soundness](/quest/m3/aarch64-monitor-and-lse2-soundness.md) - fixes AArch64 exclusive-monitor trace/fault bugs, LSE2 alignment, and adds multi-instruction sequence fuzzing before porting
- [split-swolesim-arch-and-monoliths](/quest/m3/split-swolesim-arch-and-monoliths.md) - splits `aarch64/mod.rs` before porting
