# [S] Fix Linux sampling, Windows ACL/counter, and Cargo config edge cases

## Goal

Real host-hittable edge cases across Linux `perf_event` sampling (`recvmsg` `EINTR`, silent `Object::load` failure), Windows ACLs and non-monotonic OS counter deltas, and Cargo `cfg(...)` runner overrides / non-UTF-8 environment variables behave reliably with clear diagnostics.

Non-goals: adding defensive checks or synthetic tests for malformed Linux/Windows kernel syscall contracts (`sysconf(SC_PAGESIZE)`, kernel-reported `CmsgHdr` or ring-buffer metadata, `GetSystemCpuSetInformation` entry bounds); changing `swole doctor`'s documented behavior of failing when a probe itself errs (`doctor.rs:21`); changing `crates/swole`'s public API or wire protocol.

## Plan

Decided 2026-12-25 (maintainer, `/quest-plan`, delegated): ✅ scope this `[S]` `m2` quest strictly to user-hittable host/config bugs (`cargo::runner` same-key `cfg(...)` override, `cargo::capture` non-UTF-8 env var, Windows ACL entry types and non-monotonic OS counter deltas, Linux `recvmsg` `EINTR` retry, and `Object::load` warning), and drop speculative kernel-contract bounds checks and changing `doctor.rs`'s `Host::probe()?` propagation (rejected: adding defensive checks/tests for broken kernel structs; loosening `doctor.rs` to swallow probe errors).

Implementation guidance:

- **Cargo config runner precedence & non-UTF-8 env vars (`crates/cargo-swole/src/cargo.rs`):**
  - Merge `target.'cfg(...)'.runner` entries by cfg key across config layers in `cargo::runner` (`cargo.rs:730-744`) so overriding the *same* `cfg(...)` runner key in a higher-precedence config file succeeds instead of failing with `"several matching target cfg runners"`, while still rejecting two distinct matching `cfg(...)` keys.
  - Ignore unrelated non-UTF-8 inherited shell variables in `cargo::capture` (`cargo.rs:140`, matching `check.rs:107` and `cargo.rs:1933`) instead of aborting with the misleading message `"cargo set <k> to a value not UTF-8"`.
- **Windows ACL entry types & non-monotonic OS counter deltas (`crates/cargo-swole/src/windows.rs`, `crates/swole/src/windows.rs`):**
  - Handle valid non-`ACCESS_ALLOWED`/`ACCESS_DENIED` ACE entries (such as audit/object/callback ACEs on enterprise-managed Windows hosts) appropriately in `crates/cargo-swole/src/windows.rs:207-213` instead of aborting unconditionally, preserving fail-closed rejection of untrusted writable grants.
  - Guard non-monotonic OS counter deltas in `crates/swole/src/windows.rs:193-200` (matching Unix `crates/swole/src/rusage.rs`, preventing unchecked subtraction panics on `user`/`kernel`/`cycles` and eliminating `wrapping_sub` reporting ~4.29B page faults if `self.faults < start.faults`).
- **Linux sampling `EINTR` & symbol-load diagnostics (`crates/cargo-swole/src/sampling.rs`):**
  - Retry `recvmsg` on `EINTR` (`sampling.rs:740`, matching `watch`).
  - Surface a clear stderr warning (or structured diagnostic) rather than silently swallowing errors with `.ok()?` in `Object::load` (`sampling.rs:271-295`) when a mapped ELF/DSO cannot be opened or parsed.
- **Tests:** Add unit tests covering `cargo::runner` same-key `cfg(...)` override vs distinct-key conflict, `cargo::capture` with a non-UTF-8 unrelated env var, `cargo-swole/src/windows.rs` non-allow/deny ACE handling, `swole/src/windows.rs` non-monotonic deltas, and `sampling.rs` `Object::load` failure warning.

## Related

- [dedup-object-and-gate-elf-deps](/quest/m2/dedup-object-and-gate-elf-deps.md) - touches `sampling.rs`
