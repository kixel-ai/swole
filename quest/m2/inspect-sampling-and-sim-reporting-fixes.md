# [M] Fix allocation-site panic, nested ELF lookup, sampling bounds, and sim/inspect reporting bugs

## Goal

Fix all verified panics, unsafe bounds gaps, misattribution bugs, and silent metadata/diff drops across `sites.rs`, `sampling.rs`, `inspect`, `inputs.rs`, `metrics.rs`, `diagnose.rs`, `doctor.rs`, and `lib.rs`, unifying duplicated ELF symbol resolution and proving every fix mechanically.

Non-goals: adding new `inspect` views or breaking existing JSON schema field meanings without a documented `schema_version` bump (if `base_fingerprint`/`base_host` in `sim` comparison reports is additive and matches `bench`, verify compatibility against `schema/sim.json`).

## Plan

1. **Fix `sites::site` panic on 0- and 1-frame allocation stacks (`crates/cargo-swole/src/sites.rs:106-127`):**
   - Handle `stack.len() <= 1` without underflowing `stack.len() - 1` or indexing `stack[1]` out-of-bounds (returning an honest single-frame/unknown-caller site when `Sim::stack()` is empty).
2. **Unify ELF symbol lookup and fix nested/overlapping symbols (`crates/cargo-swole/src/inspect.rs:640-644`, `sampling.rs:314-318`):**
   - Replace the duplicated naive `partition_point - 1` binary search (and `sampling.rs:318`'s unchecked `address + size`) with one shared interval-aware ELF symbol lookup helper that resolves outer symbols after nested inner symbols end (e.g. `0x134` in outer `(0x100, 0x40)` containing inner `(0x120, 0x10)`).
3. **Fix unsafe bounds & stale buffer bugs in `sampling.rs` (`crates/cargo-swole/src/sampling.rs:824-836, 1051-1064, 1143`):**
   - In `Armed::receive`: check `message.controllen >= HEADER` before reading `CmsgHdr`, verify `HEADER <= header.len <= message.controllen` and `header.len <= control.len() * 8`, clear or bound `control` per iteration, and cap received fds at `count`.
   - In `Ring::map_pages` and `Ring::records`: validate `offset.checked_add(size) <= Some(len)` and `size >= most` before volatile reads and ring subtraction, failing closed instead of performing OOB reads.
   - Sort `self.user` keys in `sampling.rs:123` so `inspect --native` error messages (`inspect/native.rs:260`) are deterministic.
4. **Fix `inspect` disassembly diff suppression, vanished partial queries, and early `self_timed` rejection (`crates/cargo-swole/src/inspect/disasm.rs:43-65`, `inspect.rs:371-376`, `bench/mod.rs:902-924`):**
   - Preserve in-symbol offsets (`address - start`) on RIP-relative memory operands in `Symbols::normal` so shifts between fields/entries of the same static symbol are not falsely reported as `"The instructions are the same"`.
   - Match partial benchmark queries against `skipped` (`vanished`) benchmarks in `inspect.rs:371-376` so `swole inspect <partial>` reports the hidden-CPU-feature skip instead of generic `"has no benchmark"`.
   - Check `window.is_own()` before running full `time_one()` in `inspect --native` (`bench/mod.rs:902-924`).
5. **Fix `inputs.rs` dead `/proc` check and non-UTF-8 fingerprint collision (`crates/cargo-swole/src/inputs.rs:95-106, 438`):**
   - Check `process_entry(self.requested)` (instead of `self.resolved`, which `hashes()` already excluded as pseudo) in `Opened::current()` so files opened via `/proc/<guest-pid>/cwd/...` or `/proc/self/root/...` verify cleanly.
   - Use lossless `path_text` instead of lossy `path.display()` in `Trace::host` (`inputs.rs:438`).
6. **Fix `sim`/`metrics`/`doctor`/CLI reporting edge cases (`crates/cargo-swole/src/metrics.rs`, `diagnose.rs`, `doctor.rs`, `perf.rs`, `lib.rs`, `compare.rs`, `bench/mod.rs`):**
   - `metrics.rs:500-507`: populate `base_fingerprint` and `base_host` in `sim` comparison `--report` JSON when `base` and `head` differ in `rustflags` (matching `bench/report.rs:365-370` and `compare.rs:1505`).
   - `metrics.rs:942-957`: set `held: true` in `Paired::rate` when unchanged (`note == " (unchanged)"`).
   - `diagnose.rs:138` & `bench/mod.rs:647`: use `user > 0 || system > 0` / `saturating_add` to avoid `u64` overflow.
   - `doctor.rs:373-376`: pin `doctor::sim_cpu_features` to `sim_cpu()` (matching `Fingerprint::probe()`).
   - `perf.rs:193` & `doctor.rs:333-355`: classify `Ring::map` `EPERM` (`perf_event_mlock_kb`) as `Denied` rather than `Unsupported`.
   - `doctor.rs:184-187`, `lib.rs:206`, `compare.rs:181`, `bench/mod.rs:463`: use `write_stdout`/`print_json` instead of raw `print!`/`println!` to avoid broken-pipe panics.
   - `lib.rs:433-446, 1633-1664`: reject repeated `--benchmarks -` and fail fast on empty `--benchmarks` files before building; validate `self_timed` and `allocs` (`Counted` vs `Bypassed`) consistency across threaded `sim` repeats.
7. **Mechanical proofs & tests:**
   - Add unit tests for: 0-frame and 1-frame `sites::site`; nested ELF symbol lookup at addresses after an inner symbol ends (both `inspect` and `sampling`); malformed `SCM_RIGHTS` `CmsgHdr` and out-of-range `Ring` headers; RIP-relative in-symbol offset diff inequality in `disasm`; `Opened::current` for `/proc/<pid>/cwd/...`; non-UTF-8 `Trace::host` collision resistance; `sim` `--report` with differing `rustflags`; `Paired::rate` `held` flag; and `Ring::map` `EPERM` -> `Denied`.

## Related

- [ci-preload-lints-schema-contracts-and-test-gates](/quest/m2/ci-preload-lints-schema-contracts-and-test-gates.md) - updates `schema/*.json` golden coverage for `sim` `base_fingerprint`/`base_host` and `inspect` variants

## Hosts

- linux
- macos
