# [S] Fix live swole test remote-cache 409/412, manifest-race, and signal-orphan bugs

## Goal

Fix the three concrete concurrent/Ctrl-C bugs in the live `swole test` runner used by `moq` and `rind`: remote blob upload `409`/`412` cache disablement, interrupt-vs-spawn orphan process groups, and unlocked local manifest updates.

Non-goals: replacing `landlock` with raw syscalls or optimizing `swole test`/`swole check` startup subprocesses; adding defensive guards for `getentropy(NULL)`, `http.retries` caps, `test_shim` `EINTR`, or optional `EACCES` sandbox path skipping.

## Plan

Decided 2026-12-25 (maintainer, `/quest-plan`, delegated; trimmed 2026-12-26): ✅ fix only the three real live concurrent/Ctrl-C correctness bugs in `swole test` affecting active `moq`/`rind` runs, dropping defensive hardening fluff (rejected: leaving concurrent `mbx` cache-disabling, local manifest clobbering, and Ctrl-C orphan process bugs unfixed; bundling speculative `getentropy(NULL)` / `EINTR` / sandbox-skip hardening).

Implementation guidance:

- **Remote cache `409`/`412` (`crates/cargo-swole/src/mbx.rs`):**
  - Treat `409` and `412` as success in `Remote::put_blob` (matching `put_action_result`, since `if-none-match: *` on a content-addressed blob means another writer already stored the same bytes), preventing concurrent CI/agent runs from permanently disabling the remote cache.
- **Signal-vs-spawn race (`crates/cargo-swole/src/test/process.rs`):**
  - Recheck `INTERRUPTED` immediately after storing `pid` into `GROUPS[slot]`; if an interrupt arrived during `command.spawn()`, immediately signal and reap the newly created process group so Ctrl-C cannot leak an orphan test group.
- **Local manifest locking (`crates/cargo-swole/src/task_cache.rs`):**
  - Serialize local manifest read-modify-write with a file lock (sibling lockfile around read→merge→atomic-write) so concurrent `swole test` runs do not clobber each other's predictions.
- **Tests:** Add unit/integration tests covering `put_blob` `409`/`412` responses, interrupt-after-spawn cleanup, and concurrent local manifest merges.
