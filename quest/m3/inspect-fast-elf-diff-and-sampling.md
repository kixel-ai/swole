# [S] Make swole inspect ELF loading, assembly diffing, and perf ring sampling fast

## Goal

Remove four algorithmic and I/O crutches in `swole inspect` and `swole inspect --native`: triple full-file `std::fs::read` (up to 3 × 146 MB) with eager whole-binary symbol demangling, the 32 MiB dense `O(N·M)` LCS matrix (run up to 64× per monomorphized function and capped at `DIFFED = 4000`), byte-by-byte volatile perf ring copies (two `Vec<u8>` allocations per record), and per-sample `thread::scope` + `pipe()` spawning inside the native sampling loop.

Non-goals: changing `inspect` CLI flags or `inspect --json` `schema_version` (`3` stays intact, with `kind: "too_large"` raised to a higher documented safety bound); adding miss-event sampling or `swole inspect --native <base>`.

## Plan

Decided 2027-01-01 (orchestrator, `/quest-plan` after physics and root-cause audit):

- ✅ Replace `inspect`'s quadratic `lcs`, redundant 146 MB `fs::read`s, byte-by-byte volatile ring copies, and per-sample `thread::scope` spawns with fast linear/zero-alloc exact algorithms, keeping `inspect --json` `schema_version = 3` and `kind: "too_large"` while raising the documented instruction cap from `4,000` to `64,000` in `docs/reference.md` and `inspect.rs` (rejected: keeping the 32 MiB quadratic LCS and 4,000-instruction cliff; bumping `schema_version` `3 → 4` right after `v0.6.0` to delete `too_large`).

Implementation steps:

1. **Single-open zero-copy ELF & lazy symbol demangling (`crates/cargo-swole/src/inspect.rs`, `inspect/native.rs`, `sampling.rs`):**
   - Replace `Elf::load` (`inspect.rs:490`) and `Object::load` (`sampling.rs:362`) full-file `std::fs::read` + `.text` `.to_vec()` copies with a shared read-only `mmap` (or `object::read::ReadCache`) opened once per binary and reused across `sampling` and `inspect/native.rs:285-290` (eliminating 2–3 redundant full reads of 100+ MB debug binaries).
   - Demangle symbol names lazily only for matched/selected functions (`FUNCTIONS = 5`, `DISASSEMBLED = 3`, and branch call targets inside disassembled functions) instead of eagerly demangling every symbol in the entire binary up front.

2. **Exact linear-space Myers LCS diff and multiset upper-bound pre-filter (`crates/cargo-swole/src/inspect.rs`, `docs/reference.md`):**
   - Replace `lcs()` (`inspect.rs:1299-1335`, currently allocating `vec![0u16; (n + 1) * (m + 1)]` = 32 MiB at 4,000 instructions) with common prefix/suffix trimming plus an **exact-LCS** linear-space algorithm (Myers / Hirschberg — **not** Histogram or Patience, which do not guarantee exact LCS length and could alter `RESEMBLANCE = 0.5` copy pairing in `pairs()`) producing `Vec<Step>` (`Same`/`Del`/`Add` feeding `settle` for `Retargeted`).
   - Add an `O(N + M)` **multiset-overlap** upper-bound pre-filter (`sum(min(count_a[t], count_b[t]))`, counting instruction repeats rather than set-based Jaccard) before running exact Myers diff across `COPIES × COPIES` (up to 64 pairs) in `pairs()` (`inspect.rs:943-977`), so any pair whose exact LCS cannot reach `RESEMBLANCE = 0.5` is skipped with zero false negatives.
   - Raise `DIFFED` from `4,000` to `64,000` instructions, update `docs/reference.md:1561-1563` to document the `64,000`-instruction bound for `kind: "too_large"`, and update `inspect.rs:1629-1655`'s `too_large` test fixture to use `DIFFED + 1` while keeping `inspect-sim-too-large.json` and `schema_version = 3` unchanged.

3. **Zero-alloc chunked perf ring drain, persistent poll loop, and rate-aware initial period (`crates/cargo-swole/src/sampling.rs`, `bench/mod.rs`, `perf.rs`):**
   - Rewrite `Ring::copy` (`sampling.rs:1290`) to read the 8-byte `perf_event_header` directly and copy each record into a single reusable stack/member buffer via 1–2 `ptr::copy_nonoverlapping` slices (handling wrap-around once, with `Acquire`/`Release` barriers on `DATA_HEAD`/`DATA_TAIL` matching the kernel ring contract), eliminating 2 `Vec<u8>` allocations and byte-by-byte `read_volatile` per record.
   - Eliminate the per-sample `std::thread::scope` + `std::io::pipe()` creation inside `watch()` (`sampling.rs:957`) during `inspect --native`'s sampling loop by polling perf ring FDs alongside the child's stdout FD (or reusing one persistent reader thread across the entire sampling run).
   - Read `/proc/sys/kernel/perf_event_max_sample_rate` (when readable) to skip initial `PERIODS` entries guaranteed to throttle on low-rate hosts, **always keeping the coarsest period as the final fallback** (never falling out of `backoff()` into `unreachable!()`), and add a coarser fallback entry (e.g., `8_000_009` cycles, matching `docs/native-inspect.md:269-271`) so 1,000 Hz hosts like Arrow Lake work cleanly without wasted aborted passes.

4. **Verify:**
   - Add unit tests for wrap-around `Ring::records` chunked reads, exact Myers LCS parity against the reference quadratic LCS (including repeated-instruction copy pairing at `RESEMBLANCE = 0.5`, `settle()` branch retargeting, and >4,000-instruction functions), and rate-aware period selection including a 1,000 Hz limit.
   - Measure before/after wall time and peak RSS on `moq-dev/moq` and `kixel-ai/rind` (`swole inspect` and `swole inspect --native`), and pass `nix develop --command quest gate just ci`.

## Hosts

- linux
- x86_64
