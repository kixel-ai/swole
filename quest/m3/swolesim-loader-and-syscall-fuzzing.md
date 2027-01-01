# [S] Add seeded ELF loader, symbol parser, and syscall/reactor fuzzing to SwoleSim

## Goal

Close the `VISION.md` mechanical-soundness gap (*"fuzzing on translator/loader/syscall paths"*) and `AGENTS.md` syscall/fork proof requirement by replacing the toy `<64`-byte `"NOPE"`-prefixed corpus in `crates/swolesim/src/loader/test.rs` with real seeded ELF/symbol mutation fuzzing and adding seeded argument/state fuzzing across `dispatch/syscall.rs`, `dispatch/mem.rs`, `reactor.rs`, `reactor/uring.rs`, and `signal.rs`—proving zero panics, zero leaked host mappings, and fail-closed refusal on hostile guest inputs without adding runtime fuzzing dependencies.

Non-goals: adding `cargo-fuzz`/`libfuzzer` CI dependencies; changing production SwoleSim behavior except fixing real bugs uncovered by the new fuzz tests; fuzzing x86-64/AArch64 instruction encodings (already covered by `src/test/fuzz.rs` and `aarch64/linux/test/oracle.rs`).

## Plan

Decided 2027-01-01 (maintainer, `/quest-plan` after long-term vision backlog audit):

- ✅ Plan seeded loader, ELF symbol parser, and syscall/reactor/signal fuzzing in `m3` to fulfill `VISION.md`'s *"fuzzing on translator/loader/syscall paths"* Bold Bet alongside a parallel AArch64 PMU parity quest (rejected: leaving `loader/test.rs`'s `"NOPE"` corpus and zero syscall/reactor fuzzing unaddressed; bundling fuzzing with speculative cycle-weight or x86-64 speed spikes).

Implementation steps:

1. **Replace the toy loader corpus and fuzz `loader.rs` + `symbols.rs`:**
   - Rewrite `malformed_elf_corpus_refuses_without_mapping` in `crates/swolesim/src/loader/test.rs` (currently capping length at `< size_of::<Elf64_Ehdr>()` and overwriting bytes `0..4` with `b"NOPE"`) into a seeded structure-aware mutator starting from valid `ET_EXEC`/`ET_DYN` ELF64 templates (valid `\x7fELF` header, `PT_LOAD`, `PT_INTERP`, `PT_PHDR`, `PT_TLS`, `PT_GNU_STACK`) that mutates header counts/offsets, segment overlaps/alignments/perms/sizes, truncated files, huge `memsz`/`phentsize`, and invalid `PT_INTERP` paths.
   - Assert every rejected image leaves `Mem::maps` completely empty (zero leaked host `mmap` regions) and never panics or triggers UB.
   - Add seeded mutation fuzzing for `crates/swolesim/src/symbols.rs` (mutated ELF section headers, `.symtab`/`.dynsym`/`.strtab`/`.plt` tables, overlapping/unsorted symbol ranges, and truncated DWARF line tables) verifying `Symbols` / `Image::open` fails closed or degrades cleanly without panicking.

2. **Add seeded syscall, memory, reactor, and signal boundary fuzzing:**
   - Build a deterministic seeded test harness (respecting `SWOLESIM_ORACLE_ITERS` for extended runs while staying fast in default `just ci`, reusing one isolated address space rather than churning 256 MiB mmaps per iteration) exercising `Dbt`'s syscall entrypoints (`crates/swolesim/src/dispatch/syscall.rs`, `dispatch/mem.rs`, `reactor.rs`, `reactor/uring.rs`, `signal.rs`):
     - Randomized guest pointers (unmapped, kernel-range, wrap-around `u64::MAX`, spanning mapped/unmapped page boundaries, RO/PROT_NONE write targets, RWX code pages) across `read`/`write`/`readv`/`writev`/`mmap`/`mremap`/`mprotect`/`munmap`/`madvise`/`brk`/`futex`/`rt_sigaction`/`rt_sigprocmask`/`sigaltstack`/`ioctl`/`fcntl`/`prctl`/`getsockopt`/`setsockopt`.
     - Randomized virtual `io_uring` SQE/CQ ring fuzzing (`reactor/uring.rs`: invalid opcodes, out-of-bounds ring head/tail/offsets, invalid fds, bogus buffer lengths, unmapped user pointers) and virtual epoll/eventfd/socketpair/loopback fds (`reactor.rs`, `fds.rs`).
     - Concurrent `fork()` + `EINTR` / signal-interruption stress on emulated blocking syscalls and fd-table teardown (`AGENTS.md`), asserting bounded host memory, no leaked host fds/mappings, and clean fail-closed errors or valid Linux `-errno` returns.

3. **Fix any real bugs uncovered and verify:**
   - Fix any panics, integer overflows, host-mapping leaks, or unchecked guest pointer accesses discovered by the fuzzers (recording clear regression cases).
   - Verify on both x86-64 Linux and `aarch64-unknown-linux-gnu` (`azure-arm`) with `nix develop --command quest gate just ci`, keeping `cargo test -p swolesim` fast.

## Hosts

- linux
- x86_64
- aarch64

## Related

- [x86-jit-and-fuzz-soundness](/quest/m2/x86-jit-and-fuzz-soundness.md) - fixes x86-64 translator fuzzer blind spots first
- [aarch64-translator-and-runtime-soundness](/quest/m2/aarch64-translator-and-runtime-soundness.md) - fixes AArch64 translator/runtime soundness bugs first
- [simplify-x86-oracle-isolation-and-pmu](/quest/m3/simplify-x86-oracle-isolation-and-pmu.md) - provides shared lightweight `isolated()` test helper
