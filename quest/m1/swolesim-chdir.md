# [S] Support chdir and fchdir outside measured calls in SwoleSim

## Goal

Support `chdir` (syscall 80) and `fchdir` (syscall 81) outside measured calls in SwoleSim's isolated per-guest worker, recording them as setup inputs so `--program` launchers that change working directory—such as `just --justfile ../justfile ...` in [kixel-ai/rust2#1872](https://github.com/kixel-ai/rust2/pull/1872)—run and measure cleanly without altering `sim` isolation or repeatability.

Non-goals: permitting `chdir`/`fchdir` inside measured calls (`d.mode != 0`), allowing a guest to `chdir` into SwoleSim's synthetic pinned launch directory (`/tmp/swole-0000000000000000`), or solving CPython/Node startup syscalls (owned by [swolesim-cpython-node-startup](/quest/m1/swolesim-cpython-node-startup.md)).

## Plan

Decided 2026-12-17 (`/quest-import`, [#384](https://github.com/kixel-ai/swole/issues/384)):

- ✅ Forward `SYS_chdir` and `SYS_fchdir` directly inside SwoleSim's already-isolated per-guest worker process (rejected: virtual cwd rewrite layer across all relative syscalls, dropping `just` launchers).

Implementation guidance:

- **Syscall dispatch (`crates/cargo-swole/src/swolesim/dispatch.rs`)**:
  - Handle `libc::SYS_chdir` and `libc::SYS_fchdir` (alongside `libc::SYS_getcwd` at `dispatch.rs:1704`).
  - Refuse both inside measured calls (`assert!(d.mode == 0, ...)`).
  - For `SYS_chdir`: read the guest path via `path_bytes(&d.mem, a[0])`, resolve it through `d.observe.path(libc::AT_FDCWD, name)` (which resolves against the worker's current directory and asserts `!joined.starts_with(shown)` so a guest cannot `chdir` into SwoleSim's synthetic `/tmp/swole-0000000000000000` directory or reach the per-run staging directory through it), forward `raw(nr, a)`, and record `d.observe.file("chdir", ret, 0, &path, Detail::None)` so both successful directory changes and ordinary failures (`ENOENT`, `ENOTDIR`, `EACCES`) are observed as setup inputs.
  - For `SYS_fchdir`: check `let fd = a[0] as i32;`, assert `!d.reactor.owns(fd) && !d.virtual_fds.contains_key(&fd)` (matching `fstatfs` at `dispatch.rs:1611`), resolve the target path via `d.observe.path(fd, b"")` (also verifying it does not land under `shown` or the staged `/tmp/swole-<16 hex>` launch dir), forward `raw(nr, a)`, and record `d.observe.file("fchdir", ret, 0, &path, Detail::None)`.
- **Keep worker internal paths cwd-independent (`crates/cargo-swole/src/swolesim/mod.rs`, `process.rs`)**:
  - Verify and enforce that `launch.reports` and `launch.aliases` (constructed in `swolesim/mod.rs:338-343`) are always canonical/absolute before entering the worker, so `d.report()` (`dispatch.rs:678`), `Failed::path()` (`swolesim/mod.rs:266-270`), and `observe.aliases` (`observe.rs:129-141`) stay valid after a guest `chdir`/`fchdir` and across subsequent `execve`s.
  - Check `d.observe.path` and `d.launched` to confirm no guest relative path or `chdir("/tmp/swole-0000000000000000")` bypasses the `shown`-path guard.
- **Verification**:
  - Add SwoleSim integration tests in `crates/cargo-swole/tests/integration/run.rs` covering:
    - a parent-directory `just --justfile ../justfile ...` (or minimal `chdir`-performing parent launcher) running a stamped `--program` payload and producing identical instruction counts to launching the binary directly,
    - `fchdir` outside a measured call resolving relative files cleanly,
    - ordinary `chdir` error propagation (`ENOENT`), isolation between consecutive runs (runner's cwd unchanged), refusal inside a measured call, and refusal of `chdir` into `/tmp/swole-0000000000000000` or `fchdir` on a reactor/virtual descriptor.
  - Confirm `docs/reference.md` stays accurate (note `chdir`/`fchdir` if needed alongside `getcwd` / synthetic path rules).

## Hosts

- linux - x86_64 Linux syscalls

## Related

- [Stabilize SwoleSim --program env hash across identical runs](/quest/m1/swolesim-program-env-hash.md) - also unblocks [kixel-ai/rust2#1872](https://github.com/kixel-ai/rust2/pull/1872)
- [Synthesize deterministic sysinfo, capget, and startup queries for CPython and Node in SwoleSim](/quest/m1/swolesim-cpython-node-startup.md) - also unblocks [kixel-ai/rust2#1872](https://github.com/kixel-ai/rust2/pull/1872)

## Closes

- [#384](https://github.com/kixel-ai/swole/issues/384)
