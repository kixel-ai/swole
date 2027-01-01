# [M] Isolate swolesim oracle and fuzz tests behind an exec boundary

## Goal

Eliminate multi-threaded `libc::fork()` deadlocks in `swolesim`'s oracle and fuzz tests by isolating translated and fault executions behind an exec boundary (`Command::new(std::env::current_exe())`) with bounded timeouts, lock-free child waiting, and multi-threaded stress tests.

Non-goals: exposing private `swolesim` translator internals (`Dbt`, `Jit`, `mem`, `signal`, `state`, `thread`, `Cpuid`) on the published crate API, changing SwoleSim's single-threaded runtime `fork()` / zygote implementation (`process.rs` / `zygote.rs`), serializing `cargo test` with `--test-threads=1`, or gating `m2`'s initial `swolesim` release ([publish-swolesim-initial](/quest/m2/publish-swolesim-initial.md) / [announce-swole](/quest/m2/announce-swole.md)).

## Plan

Decided 2026-12-31 (orchestrator, `/quest-import` for https://github.com/kixel-ai/swole/issues/599):

- ✅ Replace all three multi-threaded `libc::fork()` paths in `crates/swolesim/src/test/oracle.rs` with re-exec isolation inside `cargo test` (`Command::new(std::env::current_exe())`), drop `TRANSLATED_EXECUTION_LOCK` across child execution/waiting, enforce bounded per-child timeouts with clean kill/reap and honest failure diagnostics, and prove multi-threaded stability with stress tests. Place in `m2` as non-release-gating so it gets picked up promptly to stop merge-queue hangs without blocking `publish-swolesim-initial` or `announce-swole`, and link [differential-and-ci](/quest/m3/swolesim-aarch64/differential-and-ci.md) so the upcoming ARM64 oracle reuses the exec-isolated pattern (rejected: a dedicated `tests/oracle.rs` with `harness = false`, which would force exposing private `swolesim` internals in `crates/swolesim/src/implementation.rs:21-38` on the published crate API and serialize the suite; `--test-threads=1` or longer timeouts, since `libtest` still runs tests on a worker thread beside the main thread and timeouts only mask deadlocks; `pthread_atfork` handlers, which cannot guard arbitrary glibc/pthread/allocator/`std`/`libtest` locks; gating `publish-swolesim-initial` / `announce-swole`, since this is a test-harness deadlock rather than a published-crate soundness or API blocker; deferring to `m3` while merge-queue hangs recur).

Culprit context: originated in PR [#556](https://github.com/kixel-ai/swole/pull/556) (`8a0992b9`), amplified by [#581](https://github.com/kixel-ai/swole/pull/581) (`25a0efd0`) and [#589](https://github.com/kixel-ai/swole/pull/589) (`c3dba76e`).

Implementation steps:

1. **Replace all three `libc::fork()` paths in `crates/swolesim/src/test/oracle.rs` with a re-exec child boundary (`Command::new(std::env::current_exe())`):**
   - Convert all three forked paths:
     - `translated_fault_execution_with_block` (`oracle.rs:634-740`, `fork()` at `652`, `thread::forked()` at `655`, `std::thread::spawn` at `656`, `waitpid` at `730`)
     - `native_fault_execution_with_block` (`oracle.rs:764-866`, `fork()` at `782`, `waitpid` at `855`)
     - `translated_execution_with_protection_and_trace` (`oracle.rs:1101-1340`, `fork()` at `1164`, `thread::forked()` at `1167`, `std::thread::spawn` at `1168`, `waitpid` at `1278`)
   - Replace the `thread::forked()` calls (`oracle.rs:655,1167`) with `thread::acquire()` before `d.unpark(s)` (matching `crates/swolesim/src/implementation.rs:537`), since an exec'd child starts with the guest turn lock unheld (`next == 0, serving == 0`, `crates/swolesim/src/thread.rs:61-64`). Leave zero `libc::fork()` calls anywhere in `crates/swolesim/src/test/oracle.rs`, and update the stale `"even when x86 oracle tests fork"` comment in `crates/swolesim/src/aarch64/linux/test.rs:17-18` (sharing the re-exec helper if clean).
   - Keep running the translated guest on a spawned worker thread (`std::thread::spawn`) inside the exec'd child regardless of dispatch mode: `dispatch()` loops in `pause()` forever when `Step::Stop` executes on the process's main thread (`gettid() == getpid()`, `crates/swolesim/src/dispatch/mod.rs:975-984`).
   - Dispatch the child via either a pre-`libtest` `.init_array` sentinel (precedent: `crates/cargo-swole/tests/integration/run.rs:501-514`) or a dedicated `--exact <child_entrypoint>` dispatch test (precedents: `crates/swolesim/src/test.rs:6-28`, `crates/swolesim/src/aarch64/linux/test.rs:19-36`). Explicitly weigh the `.init_array` vs. Rust `std::rt::lang_start_internal` initialization trade-off (`.init_array` skips `libtest` startup but executes before Rust's `std` runtime initialization, whereas `--exact` runs after full `std` init and requires keeping `libtest` output separate from binary protocol framing via a dedicated pipe FD or early `_exit`). Benchmark both—and clean batching of non-faulting fuzz iterations (e.g., sequential requests over a framed pipe to an exec'd worker that unmaps fixed guest mappings **and** the fixed RX `state::CODE` view from `crates/swolesim/src/mem.rs:496-508`, or reuses one reset code cache, between cases) if per-call exec latency is material—against the default `cargo test -p swolesim` suite (~635 exec'd oracle calls on AVX-512: 256+256 in `fuzz.rs:845-888`, 64 in `oracle.rs:2215` via default `iterations()`, plus ~59 across the remaining translated and fault tests in `oracle.rs`) so `cargo test -p swolesim` stays fast without reintroducing multi-threaded `fork()`.
   - Communicate via bounded binary request/response framing over `CLOEXEC`-clean pipes (`stdin`/`stdout` or explicit `O_CLOEXEC`-audited pipe FDs) with zero inherited stray descriptors, and pass `PERF_FLAG_FD_CLOEXEC` in `open_instructions_counter` (`oracle.rs:412`) so a concurrent `perf_instruction_delta_with_protection` cannot leak a perf descriptor into an exec'd child. Move fixed-address `SHARED`/`FAR_PAGE`/`state::MAP32` mappings into the exec'd child rather than mapping `MAP_SHARED` pages in the parent; in `native_fault_capture` (`oracle.rs:743-758`), write the 18-word `FaultState` (144 bytes) directly to the response pipe FD using async-signal-safe `libc::write` (handling `EINTR`/short writes) before `libc::_exit(0)`.
2. **Narrow `TRANSLATED_EXECUTION_LOCK` (`oracle.rs:51`):**
   - Stop holding `TRANSLATED_EXECUTION_LOCK` across child spawning, execution, or waiting: each exec'd child has its own virtual address space, so `SHARED`, `GUEST`, `FAR_PAGE`, and `state::MAP32` cannot collide across concurrent children.
   - Keep an in-process fixed-address lock only for the two in-parent functions that still map fixed addresses in the test process: `perf_instruction_delta_with_protection` (`oracle.rs:468-469`) and `native_snapshot_with_protection` (`oracle.rs:1352-1353`).
3. **Bounded deadlines, clean kill/reap, and honest diagnostics:**
   - Enforce a bounded per-child deadline on every exec'd oracle child; on timeout, send `SIGKILL` and reap the child in an `EINTR`-safe wait loop so no zombie or orphan process leaks.
   - Clearly distinguish timeout, unexpected signal termination, child panic (capturing stderr / exit code), and pipe/protocol framing error from an architectural oracle mismatch.
4. **Verification and automated proofs:**
   - Add multi-threaded stress coverage (`RUST_TEST_THREADS > 1`, exercising concurrent callers directly in-test) across all three paths (`translated_execution`, `translated_fault_execution`, `native_fault_execution`).
   - Add automated tests proving a hung child hits the deadline, is `SIGKILL`ed and reaped with no orphan left behind, and that child panics, unexpected signals, and truncated/malformed protocol responses fail loudly with distinct diagnostics.
   - Measure wall-clock time on default `cargo test -p swolesim` (~635 exec'd oracle calls, where `DEFAULT_ITERS` in `fuzz.rs:21` is already `256`) and an extended soak (e.g., `SWOLESIM_FUZZ_ITERS=1024`), recording before/after timings in PR `## Validation`.
   - Run `nix develop --command quest gate just ci` and confirm zero `libc::fork()` calls remain in `crates/swolesim/src/test/oracle.rs`.

## Closes

- [#599](https://github.com/kixel-ai/swole/issues/599)

## Related

- [swolesim-aarch64/differential-and-ci](/quest/m3/swolesim-aarch64/differential-and-ci.md) - reuse exec-isolated oracle pattern instead of `libc::fork()`

## Hosts

- linux
- x86_64
