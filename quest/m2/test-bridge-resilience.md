# [S] Fix live swole test remote-cache, manifest-race, and signal-orphan bugs

## Goal

Fix the verified correctness and resilience bugs in the live `swole test` bridge currently used by `moq` and `rind` (remote blob upload `409`/`412` cache disablement, interrupt-vs-spawn orphan process groups, unlocked local manifest updates, opaque sandbox `EACCES` errors, `EINTR` trace-write aborts, and Linux `getentropy(NULL)` segfaults) without investing in structural refactors that [retire-swole-test](/quest/m2/retire-swole-test.md) will delete.

Non-goals: replacing `landlock` with raw syscalls or optimizing `swole test`/`swole check` startup subprocesses (`cargo::probe`, `mbx settings`, redundant `workspace_root`/`io_uring`), which are dropped because `retire-swole-test` deletes `swole test` once `vango test` reaches parity.

## Plan

Decided 2026-12-25 (maintainer, `/quest-plan`, delegated): ✅ fix only concrete live correctness bugs in `swole test` affecting active `moq`/`rind` runs today, while dropping `swole test` startup optimizations and `landlock` replacement ahead of [retire-swole-test](/quest/m2/retire-swole-test.md) (rejected: leaving concurrent `mbx` cache-disabling and Ctrl-C orphan process bugs unfixed while `vango test` is still unbuilt; rewriting `landlock` or `check.rs` startup for a retiring bridge).

Implementation guidance:

- **Remote cache resilience (`crates/cargo-swole/src/mbx.rs`):**
  - Treat `409` and `412` as success in `Remote::put_blob` (`mbx.rs:286-297`, matching `put_action_result` at `mbx.rs:334` since `if-none-match: *` on a content-addressed blob means another writer already stored the same bytes), preventing concurrent CI/agent runs from permanently disabling the remote cache.
  - Call `self.fail(...)` on `TaskActionManifest::selector(identity)` errors (`mbx.rs:341`) so failures emit a diagnostic instead of returning `Err(Unavailable)` silently.
  - Cap `http.retries` to a sane upper bound and recheck `self.down` between retry attempts (`mbx.rs:175-210`) so an unreachable cache fails fast instead of stalling every worker behind `OnceLock`.
- **Signal-vs-spawn race (`crates/cargo-swole/src/test/process.rs`):**
  - Recheck `INTERRUPTED` immediately after storing `pid` into `GROUPS[slot]` (`test/process.rs:246-279`); if an interrupt arrived during `command.spawn()`, immediately signal and reap the newly created process group so Ctrl-C cannot leak an orphan test group.
- **Local manifest locking & write diagnostics (`crates/cargo-swole/src/task_cache.rs`):**
  - Serialize local manifest read-modify-write (`task_cache.rs:283`) with a file lock (e.g., sibling lockfile around read→merge→atomic-write) so concurrent `swole test` runs do not clobber each other's predictions, and emit a one-time warning instead of silently discarding disk-full/I/O failures in `Store::write` (`task_cache.rs:403`).
- **Sandbox diagnostics & test-preload safety (`crates/cargo-swole/src/test/sandbox.rs`, `test_shim.rs`, `preload.rs`):**
  - Include the offending path in `try_exists()` / `PathFd::new()` errors (`sandbox.rs:329-359`) and skip unreadable (`EACCES`/`ENOENT`) optional system/`LD_LIBRARY_PATH` entries rather than failing the whole sandbox with a bare OS error.
  - Retry `EINTR` in `test_shim::cache::Record::emit` (`test_shim.rs:501`) instead of fatally aborting on an interrupted trace `write()`.
  - Add the missing `buf.is_null() && len > 0` check returning `EFAULT` in Linux `preload.rs`'s `getentropy` (`preload.rs:220-231`, matching `getrandom` and macOS `test_interpose.rs:150`).
- **Tests:** Add unit/integration tests covering `put_blob` `409`/`412` responses, concurrent local manifest merges, sandbox error path reporting, and Linux `getentropy(NULL, 16)` returning `EFAULT`.

## Related

- [retire-swole-test](/quest/m2/retire-swole-test.md) - will later remove `swole test` once `vango test` reaches parity
