# [M] Rewrite SwoleSim cache/branch simulator, ELF/DWARF/BLAKE3 parsers, and inspect diffing in Rattle

## Goal

Move SwoleSim's pure simulation, binary-parsing, symbolication, heap/observation accounting, and `inspect` diffing engines (`crates/swolesim/src/{trace.rs, sim.rs, symbols.rs, frame.rs, heap.rs, inputs.rs, observe.rs}`, pure ELF64 header/phdr parser of `loader.rs`, and pure LCS/retarget/pairing/interval-tree/disasm-table logic of `crates/cargo-swole/src/inspect.rs`, `src/inspect/disasm/{table,none}.rs`, and `src/sampling.rs:18-99`) into proven native Rattle crates (`rattle/swolesim_sim`, `rattle/swolesim_elf`, and `rattle/swole_inspect`), replacing `object`, `addr2line`, `rustc-demangle`, and `blake3` with proven Rattle implementations materialized via `snek rs materialize`.

Non-goals: porting host `mmap`/`mprotect` execution or `loader.rs` memory mapping (handled in [rattle-swolesim-foreign-runtime-cutover](/quest/m4/rattle-swolesim-foreign-runtime-cutover.md)); porting x86-64 or AArch64 instruction decoders (handled in [rattle-swolesim-x86-translator](/quest/m4/rattle-swolesim-x86-translator.md) and [rattle-swolesim-arm64-translator](/quest/m4/rattle-swolesim-arm64-translator.md)); changing simulated instruction, cache, branch, or cycle counts by even 1.

## Plan

1. **Create `rattle/swolesim_sim` (`#![never_panics]`, `#![total]`, `specs/Allows.antt`):**
   - Port `trace.rs` (`BlockInfo`, `Event`, `Kind`, `Record`, `walk`) and `sim.rs` (32 KiB 8-way I1/D1, 8 MiB 16-way LL, 64 B lines, LRU, encapsulated `Costs`, 16K-entry gshare predictor, 512-entry BTB, shadow callstack & inclusive caller-edge map, `Detail` per-line/instruction attribution).
   - **Write the fast layout, not a copy of the Rust one** (designs: [x86-64 JIT and `Sim`](https://github.com/kixel-ai/swole/blob/768441161b79395ee1e280122c34acb8856aab88/quest/m3/swolesim-x86-jit-and-sim-physics.md) step 4, [mode-0 page guard](https://github.com/kixel-ai/swole/blob/768441161b79395ee1e280122c34acb8856aab88/quest/m3/swolesim-zero-trace-mode0-and-env-guard.md) step 4): keep every block's cache lines in one contiguous array, specialize the cache on associativity with a bit-exact SIMD way lookup checked against a scalar reference, reset the model in place, and in `mode == 1` do the cold `ENV`/`environ` overlap check inside `process` instead of a second full trace walk. In `mode == 0` keep the `observe.accesses()` walk, or setup reads go unrecorded, until [rattle-swolesim-foreign-runtime-cutover](/quest/m4/rattle-swolesim-foreign-runtime-cutover.md) guards those pages. The check must stop at the same block, PC, partial state and refusal as today, including accesses that straddle either range. Do not retry the trace-walk changes `docs/sim-backends.md` already measured as no gain.
2. **Create `rattle/swolesim_elf` (`#![never_panics]`, `#![total]`, `specs/Allows.antt`):**
   - Write proven bounds-checked ELF64 (plus Mach-O/PE section-table subsets needed by `cargo-swole` `inspect`), `PT_NOTE`/`NT_GNU_BUILD_ID`, PLT range detection, and DWARF `.debug_line` / `.debug_info` line-table parser replacing `object` and `addr2line`.
   - Port Rust v0/legacy symbol demangling (replacing `rustc-demangle`), `frame.rs` classification, proven Rattle BLAKE3 (replacing `blake3`), `inputs.rs`, `observe.rs`, and in-DBT `heap.rs` (13 glibc allocator hooks + pending return-address stack).
   - Parse and hash each loaded ELF file once, shared by symbols, heap hooks and observation, and cache each resolved function name, so repeated blocks never parse or demangle again ([x86-64 JIT and `Sim`](https://github.com/kixel-ai/swole/blob/768441161b79395ee1e280122c34acb8856aab88/quest/m3/swolesim-x86-jit-and-sim-physics.md) step 2).
3. **Create `rattle/swole_inspect` (`#![never_panics]`, `#![total]`, `specs/Allows.antt`):**
   - Port pure disasm exact-LCS diffing (`lcs`/`edits` using whatever exact-LCS algorithm and `DIFFED` bound are active on `main` after [inspect-fast-elf-diff-and-sampling](/quest/m3/inspect-fast-elf-diff-and-sampling.md)), intra-function branch retargeting (`settle`/`landing`), mutual best-match monomorphization pairing (`pairs`/`mutual`, `RESEMBLANCE = 0.5`, `COPIES = 8`), `inspect/disasm/{table,none}.rs`, and `SymbolIndex` interval tree.
4. **Numeric speed gate, cutover, and verification:**
   - **Hard speed gate before deleting Rust:** measure 3-run median wall-clock `swole sim` turnaround at default `--jobs` on `moq-dev/moq` and `kixel-ai/rind` against the single pinned pre-`m4` Rust baseline commit recorded in [quest/m4/README.md](/quest/m4/README.md) and stay within the shared **≤ 5% cumulative wall-clock budget** (with **0 count diffs**). If exceeded, profile and track the concrete codegen gap on [kixel-ai/snek#595](https://github.com/kixel-ai/snek/issues/595) / [#728](https://github.com/kixel-ai/snek/issues/728) before deleting Rust.
   - Materialize via `mir2rs`, delete superseded Rust modules and drop `object`, `addr2line`, `rustc-demangle`, and `blake3` from `Cargo.toml` once all Rust callers cut over.
   - Verify bit-exact parity across `sim/test.rs`, `trace/test.rs`, `inputs/test.rs`, `loader/test.rs` fuzz corpus, `tests/integration/inspect.rs`, `snek prove --check`, `snek tv`, and `nix develop --command quest gate just ci`.

## Required

- [snek-workspace-bootstrap](/quest/m4/snek-workspace-bootstrap.md) - establishes `snek.toml`, `rattle/`, and CI proving gates
- [split-swolesim-arch-and-monoliths](/quest/m3/split-swolesim-arch-and-monoliths.md) - cleans up `swolesim` module boundaries first
- [inspect-fast-elf-diff-and-sampling](/quest/m3/inspect-fast-elf-diff-and-sampling.md) - lands exact linear-space Myers LCS and raised `DIFFED` bound in `inspect.rs` before porting

## Related

- [kixel-ai/snek#595](https://github.com/kixel-ai/snek/issues/595) - `mir2llvm` hot-loop optimization parity
- [kixel-ai/snek#728](https://github.com/kixel-ai/snek/issues/728) - `mir2rs` proved `noalias`/`inbounds` optimization metadata
