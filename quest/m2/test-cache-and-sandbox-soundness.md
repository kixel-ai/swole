# [M] Fix swole test cache poisoning, sandbox bypasses, and signal/parser bugs

## Goal

Close all verified false-cache-hit, host-read allowlist bypass, exec-tracing bypass, signal-handling, and libtest-parser bugs in `swole test` and `swole check`, with adversarial tests proving every fix.

Non-goals: adding new `swole test` or `swole check` features (both stay frozen at their shipped scope per [VISION.md](/VISION.md)) or modifying preload `atfork`/C-ABI init (tracked in [preload-heap-and-atfork-soundness](/quest/m2/preload-heap-and-atfork-soundness.md)).

## Plan

1. **Fix path canonicalization and allowlist bypasses in `Cache::classify` and `test::dispatch` (`crates/cargo-swole/src/test/cache.rs:1203-1375`, `test.rs:1875-1884`):**
   - Keep matching `PSEUDO` on the traced lexical path (since classification runs in swole's own process where resolving `/proc/self` turns it into `/proc/<swole-pid>` and breaks `/proc/self/cgroup` / `/proc/self/fd`), and keep `SYSTEM` matching symlinked host paths (such as `/etc/resolv.conf -> /run/...`). Before applying `PSEUDO`, reject unresolvable `/proc/self` and `/proc/thread-self` escapes (`..` components under `/proc/self` or `/proc/thread-self`, plus `/proc/self/root`, `/proc/self/cwd`, `/proc/thread-self/root`, and `/proc/thread-self/cwd`). Outside `/proc/self` and `/proc/thread-self`, resolve any path containing `..` components before applying `PSEUDO`, `tmp`, `SYSTEM`, or `host` exemptions so ordinary workspace `..` fixture reads (such as `concat!(env!("CARGO_MANIFEST_DIR"), "/../testdata/x")`) still key cleanly while `$TMPDIR/../../<workspace>/...` and `/usr/../dev/urandom` cannot drop workspace inputs or bypass refusals.
   - Restrict the checkout-ancestor exemption (`cache.rs:1309-1317`) by `tag` so `b'D'`/`b'G'` listings of readable ancestors are not silently ignored.
   - In `test.rs:1875-1884`, canonicalize `PATH`/`LD_LIBRARY_PATH` entries *before* checking `checkout.starts_with(&dir)` so entries like `/usr/..` or a symlink to `/` cannot whitelist `/`.
2. **Fix pre-build cache misses and false hits (`crates/cargo-swole/src/test/cache.rs:1600-1630`, `test/packages.rs:90-104, 401, 535, 575-582, 795-820`, `test.rs:1063-1111`):**
   - In `cache::tree()`, follow symlinks (for both watched symlink-to-directory roots and symlinks inside watched directories, with cycle protection) so editing a symlinked target invalidates `tree:`/`package:` digests.
   - In `packages::record` (`packages.rs:401`), pass `cache::source` instead of `observe` for pure Cargo/rustc source inputs so umask-invariant pre-build cache sharing actually works in production.
   - In `packages::members` (`packages.rs:795-820`), record manifest absence for pre-existing subdirectories matching `workspace.members` globs (e.g. `crates/wip/Cargo.toml` absent) so creating a new `Cargo.toml` inside an existing directory invalidates the cache; follow symlinked target subdirs at `packages.rs:535`.
   - In `packages::builds` / `inputs` (`packages.rs:90-104, 575-582`), never store unsalted digests of secret variables (`*_TOKEN`, `*_SECRET`, `*PASSWORD*`) in cache input sets (preserving `packages.rs:96-97`'s secret-hygiene guarantee for shared remote caches); instead, return `Err(Unkeyed)` whenever dep-info `# env-dep:` names any such secret variable (both `CARGO_*` and non-`CARGO` names), and return `Err(Unkeyed)` instead of silently dropping non-UTF-8 paths (`packages.rs:484, 502, 544, 597, 625, 646, 656`).
   - In `test.rs:1089-1111`, compare scrubbed `launch_env` against the post-`without_mbx_session` baseline rather than pre-restore `env` so mbx-overlaid ambient variables do not leak into the sandbox or split batch cache keys.
3. **Close `test_shim.rs` exec/shebang/`PATH` bypasses (`crates/cargo-swole/test_shim.rs:287-305, 861-975`):**
   - Parse `#!` shebang lines in `unfollowed()` / exec tracing: trace the interpreter path as `F` and emit `X` if the interpreter is static, setuid, or foreign-arch (instead of returning `false` for non-ELF files).
   - Fail closed (emit `X`) when `unfollowed()` fails `inode()`, `open(O_RDONLY)` (e.g. `0111` execute-only binary), or `pread64`.
   - Add `SYS_execve` and `SYS_execveat` to `sys::ALL` so raw `libc::syscall(SYS_execve, ...)` cannot bypass exec/preload tracing.
   - Trace missed (`ENOENT`) `PATH` candidates inside `searching()` (`test_shim.rs:943-975`) so adding an earlier binary on `PATH` invalidates cached `execvp`/`posix_spawnp` runs.
4. **Fix process signal safety, libtest parser corruption, and sandbox `EACCES` handling (`crates/cargo-swole/src/test/process.rs:60-104`, `test/libtest.rs:116-143`, `test/sandbox.rs:315-326`):**
   - Preserve `SIG_IGN` (`nohup`) in `watch_signals()` and guard `WAKE` pipe writes in `handle()` with a one-shot atomic (matching `lifecycle.rs`) to prevent signal-handler deadlock on repeated signals.
   - In `libtest::Parser`, prevent a literal `"failures:"` line inside captured `---- <test> stdout ----` output from prematurely transitioning `self.failures -> self.listing` and corrupting `self.listed`.
   - In `sandbox::filesystem`, skip optional host directories on `ErrorKind::PermissionDenied` instead of aborting sandbox setup.
5. **Mechanical proofs & tests:**
   - Add adversarial unit/integration tests for: `..` and `/proc/self/{root,cwd}` path escapes, preserved workspace `..` fixture reads (e.g. `crate/../testdata/x`), preserved `/proc/self/cgroup` + symlinked `/etc/resolv.conf` `SYSTEM` matching, and ancestor `b'D'` listings in `Cache::classify`; `PATH`/`LD_LIBRARY_PATH` symlinks to `/`; `packages::record` umask invariance, symlinked watched files, new `Cargo.toml` in a pre-existing glob directory, and `Err(Unkeyed)` refusal (never digest-keying) for both `CARGO_*_TOKEN` and non-`CARGO` `*_SECRET`/`*PASSWORD*` `# env-dep:` variables; `#!` static-interpreter and `syscall(SYS_execve)` fail-closed `X` refusal; `PATH` shadowing invalidating cached `execvp`; `libtest::Parser` with literal `"failures:"` in captured output; `SIG_IGN` preservation; and `sandbox::filesystem` tolerating `EACCES`.

## Related

- [preload-heap-and-atfork-soundness](/quest/m2/preload-heap-and-atfork-soundness.md) - fixes `test_shim.rs` `atfork`/`TRACE` init and `preload_test.rs` `getentropy` UB
- [ci-preload-lints-schema-contracts-and-test-gates](/quest/m2/ci-preload-lints-schema-contracts-and-test-gates.md) - eliminates silent skips in the 16 sandbox/cache integration tests

## Hosts

- linux
- macos
