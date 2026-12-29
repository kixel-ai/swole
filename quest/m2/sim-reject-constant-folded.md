# [S] Fail closed on constant-folded benchmark bodies in SwoleSim

## Goal

`swole sim` and `swole inspect` fail closed when a `#[bench]` function body folds at compile time to returning a constant (immediate, self-zeroed register, RIP-relative address, or read-only `.rodata` load) with no dependence on its arguments, writable memory, or control flow—closing the silent-DCE gap currently documented as a prose warning in [docs/reference.md](/docs/reference.md) and [crates/swole/README.md](/crates/swole/README.md).

Non-goals: detecting partial optimization or dead work inside multi-block functions, rejecting identity returns that depend on an argument register (such as `fn encode(n: u64) -> [u8; 8] { n.to_le_bytes() }` → `mov rax, rdi; ret`), rejecting stores through `&mut` or `sret` pointers (which are ABI-indistinguishable from a real zeroing benchmark like `fn clear(out: &mut u64) { *out = 0; }`), changing `sim` fingerprints or `--report` JSON schemas, or adding multi-architecture disassemblers to native `bench`.

## Plan

Decided 2026-12-28 (afk, /quest-afk):

- ✅ Extend SwoleSim's single-basic-block return check from bare `ret` + frame boilerplate to also reject pure constant-returning leaf blocks, checked once at benchmark return using live `Mem` page permissions, with zero false positives on argument reads, writable-memory loads, or memory stores (rejected: leaving constant folding as a prose warning in `docs/reference.md`; rejecting identity `mov rax, rdi; ret` or `sret` constant writes, which would break legitimate tiny benchmarks like `crates/swole/README.md`'s `encode(n)` and `crates/swole/benches/allocs.rs`'s deref).
- ✅ Classify the single executed block at `Dbt` benchmark return (`crates/cargo-swole/src/swolesim/dispatch.rs:706`) instead of during `Jit::translate` (`crates/cargo-swole/src/swolesim/jit.rs:680`), removing `BlockInfo::empty_return` from the JIT hot path and ensuring RIP-relative read-only checks reflect live `mprotect` permissions (rejected: threading `&Mem` into `Jit::translate` and paying the check on every translated block).
- ✅ Keep `sim` fingerprints, `BACKEND`, `EVENTS`, `POLICY`, and `SCHEMA_VERSION` unchanged because valid benchmark counts do not change, while marking the implementation PR breaking (`feat(sim)!: ...`) because constant-folded benchmarks that pass today will now fail `swole sim` (rejected: bumping `sim` `SCHEMA_VERSION` or fingerprint; omitting `!` from the release-plz PR title).

Why this matters:

- `crates/cargo-swole/src/swolesim/jit.rs:126-150` (`empty_return`) and `crates/cargo-swole/src/swolesim/sim.rs:227-235` (`Sim::returned`) currently fail only on a bare `ret` (plus optional `endbr64` and `push rbp; mov rbp, rsp; pop rbp`).
- Common agent mistakes such as `(0..1000u64).sum()` (`mov eax, 499500; ret`), `" a ".trim()` (`lea rax, [rip+...]; mov edx, 1; ret`), `(1.0f64 + 2.0).sqrt()` (`movsd xmm0, [rip+rodata]; ret`), or `fn f(_: &Data) -> usize { 0 }` (`xor eax, eax; ret`) currently pass `swole sim` and `swole inspect` with an exact count of 2–3 instructions.

Implementation steps:

1. **Replace `BlockInfo::empty_return` with a return-time classifier:**
   - Note: if [extract-swolesim-crate](/quest/m2/extract-swolesim-crate.md) has merged first, these files live under `crates/swolesim/src/` instead of `crates/cargo-swole/src/swolesim/`.
   - Remove `empty_return: bool` from `BlockInfo` (`jit.rs:109`) and `fn empty_return` (`jit.rs:126-150`).
   - Change `Sim::returned(&mut self, rsp: u64, infos: &[BlockInfo])` (`sim.rs:227`) to return `Option<u32>`—the sole executed block index when `self.shadow.prev` is `Some(b)` with `infos[b].flow == Flow::Return`, `infos[b].reps == 0`, and `self.shadow.total.0[IR] == u64::from(infos[b].instrs)`, else `None` (still calling `self.jump(rsp)` unconditionally).
   - Introduce `ReturnKind { Work, Empty, Constant }` (replacing `empty: bool` on `Benchmark::Returned` in `dispatch.rs:708` and `Scope::Function` in `swolesim/mod.rs:743`).
2. **Implement conservative single-block constant-return analysis:**
   - When `Sim::returned` returns `Some(block_idx)` at `dispatch.rs:706`, decode `infos[block_idx].instrs` x86-64 instructions starting at `infos[block_idx].addr` from `self.mem` (reading within mapped readable pages; if any page is unreadable or decode fails, conservatively return `ReturnKind::Work`).
   - Preserve exact `Empty` detection for bare `ret` with optional `endbr64` and optional `push rbp; mov rbp, rsp; pop rbp` (or `leave`) / `nop` padding so existing empty-body error wording stays crisp.
   - Otherwise classify as `ReturnKind::Constant` if and only if the final instruction is `Ret` and every preceding instruction in the single basic block belongs strictly to this allowlist, tracking a small bitset of registers (GPR + XMM/YMM) proven constant in this block:
     - `Endbr64`, `Nop` (including multi-byte NOPs).
     - Standard frame boilerplate: `push rbp`, `mov rbp, rsp`, `pop rbp`, `leave`, and `sub rsp, imm` / `add rsp, imm` (only when no other instruction accesses memory via `rsp`/`rbp`).
     - Immediate moves into a register (`mov`/`movabs` `reg, imm`), marking the destination register constant.
     - Self-zeroing idioms (`xor`/`sub`/`pxor`/`xorps`/`xorpd`/`vpxor`/`vxorps`/`vxorpd` where destination and all source operands are the same register, e.g. `xor eax, eax` or `vpxor xmm0, xmm0, xmm0`), marking the destination register constant.
     - `lea reg, [rip + disp]` (RIP-relative base, no index register), marking `reg` constant.
     - Register loads (`mov`/`movzx`/`movsx`/`movsxd`/`movss`/`movsd`/`movaps`/`movups`/`movdqa`/`movdqu`/`vmovss`/`vmovsd`/`vmovaps`/`vmovups`/`vmovdqa`/`vmovdqu`) from a RIP-relative memory operand (`memory_base() == Register::RIP`, `memory_index() == Register::None`) whose target byte range `[addr, addr + size)` lies entirely in mapped non-writable memory (`map.prot & libc::PROT_WRITE == 0`, rejecting writable `.data`/`.bss` statics and atomics), marking the destination register constant.
     - Register-to-register `mov` (GPR or XMM/YMM) whose source register is already marked constant in this block, marking the destination register constant (so `xor eax, eax; mov edx, eax; ret` is caught while `mov rax, rdi; ret` is NOT).
   - Any other instruction (argument-register read, memory store, non-RIP memory load, writable RIP-relative load, arithmetic/ALU on non-constant regs, call, jump, syscall, `rdtsc`, etc.) immediately returns `ReturnKind::Work`.
3. **Emit a clear failure message and update docs & fixtures:**
   - In `swolesim/mod.rs:743`, keep `ReturnKind::Empty` failing with `"body is empty or optimized away"` and fail `ReturnKind::Constant` with a tailored actionable error: e.g. `"{label}: SwoleSim measured no work for {:?}: body folded to returning a constant (pass constant inputs through swole::black_box)"`.
   - Update `docs/reference.md:396-397`, `crates/swole/README.md:140-141`, and `skills/swole/SKILL.md:124-125` to note that `sim` rejects both empty and constant-folded benchmark bodies, while partial optimization inside real work still requires `black_box`.
   - Update the unrelated test fixture at `crates/cargo-swole/tests/integration/run.rs:2082` (`fn spin() -> u64 { std::hint::black_box(42) }`, which compiles to `mov eax, 42; ret` in a mismatched-name test) to perform real work.
4. **Verification (per `AGENTS.md` untrusted-measurement test rule):**
   - Unit tests on the single-block classifier covering: empty `ret`, `endbr64; ret`, frame-pointer empty `ret`, immediate `mov eax, 42; ret`, `xor eax, eax; ret`, `lea rax, [rip+...]; mov edx, 1; ret`, `.rodata` `movsd xmm0, [rip+...]; ret`, writable `.data` `[rip+...]` load (passes as `Work`), argument pass-through `mov rax, rdi; ret` (passes as `Work`), `mov rax, [rdi]; ret` (passes as `Work`), and `&mut` store `mov qword ptr [rdi], 0; ret` (passes as `Work`).
   - Integration tests under SwoleSim verifying that `(0..1000u64).sum()`, `" a ".trim()`, `(1.0f64 + 2.0).sqrt()`, and `fn f(_: &u64) -> usize { 0 }` all fail closed in `swole sim` and `swole inspect` with the constant-folded hint, while `(0..black_box(1000u64)).sum()`, `fn encode(n: u64) -> [u8; 8] { n.to_le_bytes() }`, `fn clear(out: &mut u64) { *out = 0; }`, and reading a writable `static AtomicU64` succeed.
   - Mark the implementation PR title as breaking (`feat(sim)!: ...`) per `AGENTS.md`, run `swole sim` across downstream consumers (`moq-dev/moq`, `kixel-ai/rind`, `moq-dev/kodecs`, and `moq-dev/moq.pro`), and update any benchmark that was silently folding to a constant.
   - Run `just ci` in `nix develop`.

## Hosts

- linux - SwoleSim runs on x86_64 Linux
- x86_64 - SwoleSim decodes and translates x86_64 machine code

## Related

- [Extract swolesim into its own workspace crate](/quest/m2/extract-swolesim-crate.md) - moves `crates/cargo-swole/src/swolesim/` to `crates/swolesim/`
- [Try and announce swole](/quest/m2/announce-swole.md) - gated on this pre-announcement breaking change
