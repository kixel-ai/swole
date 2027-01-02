# [S] Fix SwoleSim wake-signal exhaustion, host-dependent mmap flags, and 16-bit relative branches

## Goal

Close three small, verified SwoleSim soundness and host-isolation root-cause bugs simply and directly:

1. **Non-queue-exhausting guest-thread wake (`#643`):** replace real-time signal 64 (`WAKE`) in `crates/swolesim/src/signal.rs:274` with a wake mechanism that cannot fail with `EAGAIN` under `RLIMIT_SIGPENDING` exhaustion—without breaking `start()`/`ignored()`'s `1..=64` signal initialization or refusing guest `SIGUSR2` handlers—and include the OS errno in any failure diagnostic. Never retry on `EAGAIN`.
2. **Host-independent `MAP_HUGETLB` and `MAP_LOCKED` (`#639`):** in `crates/swolesim/src/dispatch/mem.rs`, answer guest `mmap(..., MAP_HUGETLB, ...)` deterministically with `-ENOMEM` (as a host with an empty hugepage pool does) and strip `MAP_LOCKED` before forwarding to the host kernel so `sim` counts never depend on host hugepage configuration or `RLIMIT_MEMLOCK`.
3. **Fail-closed 16-bit relative near branches on x86-64 (`#642`):** reject every 16-bit effective operand-size (`66`-prefixed without `REX.W`) relative near control-flow instruction (`e8`, `e9`, `0f 8x`, `eb`, `7x`, and `e0`–`e3`: `loopne`, `loope`, `loop`, `jrcxz`) in `validate_instruction` so Intel and AMD hosts never silently execute different paths under `sim`.

Non-goals: broader syscall emulation changes; changing `EVENTS`, `BACKEND`, or `POLICY` (keep existing `#589`/`#629` indirect-branch and `REX.W` `__tls_get_addr` coverage intact).

## Plan

Decided 2027-01-01 (orchestrator, `/quest-plan` after physics and root-cause audit):

- ✅ Bundle the three verified SwoleSim cold soundness/root-cause issues (`#643`, `#639`, `#642`) into one simple, immediately landable `[S]` quest in `m3` (rejected: leaving known `EAGAIN` panics or host-dependent `mmap` flags unowned; over-engineering cold bugfixes).

Implementation steps:

1. **Fix `interrupt()` (`#643`, `crates/swolesim/src/signal.rs`, `process.rs`):**
   - Decouple the maximum Linux signal number (`MAX_SIGNAL = 64`) from `WAKE` in `start()` (`signal.rs:212`) and `ignored()` (`signal.rs:233`) so signals `1..=64` are always reset/propagated regardless of the wake mechanism (avoiding inherited `SIGPIPE` or launcher dispositions).
   - Replace real-time signal 64 (`WAKE`) with either:
     - a non-signal futex wake (where host waits sleep on a per-thread wake futex rather than relying on `EINTR` from `tgkill`), OR
     - a standard non-RT signal (e.g., `SIGUSR2`) that cannot exhaust `RLIMIT_SIGPENDING`, sharing the host `caught` handler cleanly so guest `SIGUSR2` handlers (such as Tokio's `user_defined2`) still work instead of failing `set()`/`send()`/`process.rs:366` with `"signal ... is SwoleSim's own"` (distinguishing internal wakes from real guest signals via a per-thread atomic wake flag before queuing a virtual guest signal).
   - Print the OS errno in `interrupt()`'s failure diagnostic, and add a regression test (including under a tight `RLIMIT_SIGPENDING` child process and a guest `SIGUSR2` handler) proving wakes never fail with `EAGAIN` and guest signals remain intact.

2. **Normalize `MAP_HUGETLB` and `MAP_LOCKED` (`#639`, `crates/swolesim/src/dispatch/mem.rs`):**
   - Return `-(libc::ENOMEM as i64)` when `flags & libc::MAP_HUGETLB as u64 != 0`.
   - Mask out `libc::MAP_LOCKED` when forwarding `flags` to host `mmap`.
   - Add automated unit/dispatch tests verifying `MAP_HUGETLB` fails with `-ENOMEM` and `MAP_LOCKED` succeeds without pinning host memory or failing under `RLIMIT_MEMLOCK = 0`.

3. **Fail closed on 16-bit relative near branches (`#642`, `crates/swolesim/src/jit.rs`, `jit/test.rs`):**
   - Update `validate_instruction` to reject every near control-flow instruction whose effective operand size is 16 bits (`66`-prefixed without `REX.W`: `e8`, `e9`, `0f 8x`, `eb`, `7x`, `e0`, `e1`, `e2`, `e3`), while keeping `66 48 e8` (`REX.W` override used by `__tls_get_addr`) accepted.
   - Invert the existing acceptance assertions for `66 74 00`, `66 eb 00`, `66 e3 00`, and `66 e2 00` in both `crates/swolesim/src/jit/test.rs:168-175` (`operand_size_prefix_rejects_only_16_bit_indirect_control_flow`) and `crates/swolesim/src/test/fuzz.rs:744-750` to assert rejection, and add byte-level coverage for `66 e8`, `66 e9`, `66 0f 84`, `66 e0`, `66 e1`, and `REX.W` precedence.

4. **Verify:**
   - Pass `nix develop --command quest gate just ci` on x86-64 Linux (and confirm `#643`/`#639` compile and pass on AArch64 Linux).

## Hosts

- linux
- x86_64

## Closes

- [#643](https://github.com/kixel-ai/swole/issues/643) - replace RT wake signal 64 so `tgkill` cannot fail with `EAGAIN`
- [#639](https://github.com/kixel-ai/swole/issues/639) - make `MAP_HUGETLB` and `MAP_LOCKED` host-independent
- [#642](https://github.com/kixel-ai/swole/issues/642) - fail closed on 16-bit `66`-prefixed relative near branches

## Related

- [swolesim-loader-and-syscall-fuzzing](/quest/m3/swolesim-loader-and-syscall-fuzzing.md) - also touches `crates/swolesim/src/dispatch/mem.rs`
