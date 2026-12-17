# [M] Synthesize deterministic sysinfo, capget, and startup queries for CPython and Node in SwoleSim

## Goal

Synthesize deterministic `sysinfo`, `capget`, and immediate follow-on startup queries in SwoleSim consistent with its pinned virtual system view (16 GiB RAM, 1 CPU, unprivileged UID/GID 1000) so CPython 3.14 and Node 24 start cleanly and measure all 16 Python and 25 Node FFI benchmark cases in [kixel-ai/rust2#1872](https://github.com/kixel-ai/rust2/pull/1872).

Non-goals: passing host hardware/memory/uptime or host process capabilities through to the guest; granting guest capabilities; supporting `/proc/<pid>` process-tree inspection; or eliminating legitimate `threaded` classifications caused by Node/V8 worker threads.

## Plan

Decided 2026-12-17 (maintainer, `/quest-import`, [#385](https://github.com/kixel-ai/swole/issues/385)):

- ✅ Combined CPython + Node quest with an explicit split trigger if Node/V8 uncovers a deep syscall tail (rejected: split into two quests upfront, narrow `sysinfo`/`capget` only without full FFI validation, close).

Implementation guidance:

- **Deterministic `SYS_sysinfo` (x86_64 syscall 99) (`crates/cargo-swole/src/swolesim/dispatch.rs`)**:
  - Synthesize a fixed `libc::sysinfo` struct matching SwoleSim's pinned 16 GiB / 1-CPU view (`PROC_MEMINFO` at `dispatch.rs:54-108` and `crate::fingerprint::MEMORY`): `totalram = 16 GiB`, `freeram = 16 GiB`, `sharedram = 0`, `bufferram = 0`, `totalswap = 0`, `freeswap = 0`, `totalhigh = 0`, `freehigh = 0`, `procs = 1`, `loads = [0; 3]`, `mem_unit = 1`, and a deterministic `uptime` (fixed or derived deterministically from `d.clock`, never from host uptime).
  - Check guest memory bounds (`d.mem.covers`) and trace the write via `d.output(...)`. Because all values are pinned constants (or derived solely from SwoleSim's pinned virtual clock), confirm whether measured calls may read it or whether it stays pinned like `PROC_MEMINFO` (check `docs/reference.md:500-513`).
  - Update `docs/reference.md:504-505`, reversing the earlier note that `sysinfo` stays unsupported while keeping `/proc/uptime` and `/proc/<pid>` refusal documented accurately.
- **Deterministic `SYS_capget` (x86_64 syscall 125) (`crates/cargo-swole/src/swolesim/dispatch.rs`)**:
  - Honor Linux `capget(2)` ABI version negotiation: read `hdrp` (`__user_cap_header_struct { version: u32, pid: i32 }`). When `version` is unrecognized, write `_LINUX_CAPABILITY_VERSION_3` (`0x20080522`) back into `hdrp->version` and return `0` when `datap == 0` (kernel version probe) or `-EINVAL` when `datap != 0`.
  - Allow only the current process (`pid == 0 || pid as u64 == vpid`); fail loudly or reject querying another process's capabilities.
  - For supported versions (`_LINUX_CAPABILITY_VERSION_1` = 1 `data` struct, `_LINUX_CAPABILITY_VERSION_2` / `_LINUX_CAPABILITY_VERSION_3` = 2 `data` structs), when `datap != 0`, check bounds, call `d.output(...)`, and write all zeros (`effective = 0, permitted = 0, inheritable = 0`), matching the unprivileged UID/GID 1000 guest (`dispatch.rs:1930`). Never forward host capabilities.
- **Drive full CPython 3.14 and Node 24 startup and FFI programs**:
  - First prove minimal invocations (`python3 -P -c pass` and `node --version`, launched directly without `just` so [#384](https://github.com/kixel-ai/swole/issues/384) does not mask startup errors) run to completion and reach the ordinary no-benchmarks diagnostic.
  - Then run the real bracketed Python (16 cases) and Node (25 cases) FFI programs from [kixel-ai/rust2#1872](https://github.com/kixel-ai/rust2/pull/1872) directly under `swole sim --program` to uncover and implement any immediate deterministic startup queries they also require (keeping every synthesized value consistent with SwoleSim's pinned virtual system view and failing loud on host-dependent or unpinned queries).
  - Note: Node/V8 background worker threads may legitimately cause Node cases to be classified as `threaded`; preserve SwoleSim's existing `threaded` detection and spread reporting rather than hiding threads.
  - **Split trigger**: if driving full Node 24 / V8 / libuv execution uncovers a deep syscall or runtime-feature tail beyond immediate deterministic startup queries (e.g., complex signal/thread/JIT/memory-protection/event-loop gaps), land CPython 3.14 (all 16 cases) plus `sysinfo`/`capget` in this PR, verify CPython end-to-end, and split the remaining Node/V8 tail into a concrete follow-up GitHub issue (rewriting or closing this quest per `quest guide`).
- **Verification**:
  - Add unit/syscall dispatch tests in `crates/cargo-swole/src/swolesim/dispatch/test.rs` (or `crates/cargo-swole/tests/integration/run.rs`) covering `sysinfo` pinned values, `capget` version probing (`datap == NULL` and non-NULL) and empty capability sets for v1/v2/v3, cross-PID refusal, and repeatability across runs.
  - Validate on x86_64 Linux against both minimal `python3 -P -c pass` / `node --version` and the full 16 Python + 25 Node FFI cases in [kixel-ai/rust2#1872](https://github.com/kixel-ai/rust2/pull/1872).

## Hosts

- linux - x86_64 Linux SwoleSim syscalls, CPython 3.14, and Node 24 validation

## Related

- [Support chdir and fchdir outside measured calls in SwoleSim](/quest/m1/swolesim-chdir.md) - launcher support for [kixel-ai/rust2#1872](https://github.com/kixel-ai/rust2/pull/1872)
- [Stabilize SwoleSim --program env hash across identical runs](/quest/m1/swolesim-program-env-hash.md) - series stability for [kixel-ai/rust2#1872](https://github.com/kixel-ai/rust2/pull/1872)

## Closes

- [#385](https://github.com/kixel-ai/swole/issues/385)
