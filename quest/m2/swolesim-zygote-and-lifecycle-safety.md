# [M] Fix SwoleSim zygote fork-server, hook lifecycle, and hybrid CPU slot bugs

## Goal

Fix the signal, fd-isolation, fork-failure, and pre-barrier validation bugs in SwoleSim's zygote fork-server (`zygote.rs`), fix zygote CPU slot starvation on hybrid CPUs (`cargo-swole/src/lib.rs`), and fix stale hook/symbol-base lifecycle bugs across ELF unmaps, reloads, and non-PIE `ET_EXEC` binaries, proving zygote equivalence mechanically.

Non-goals: adding new zygote protocols or changing `SWOLE_PROTOCOL`.

## Plan

1. **Fix zygote parent signal handling and `EINTR` aborts (`crates/swolesim/src/zygote.rs:91-97`, `signal.rs:121-130, 187-191`):**
   - Retry `libc::waitpid(-1, &mut status, 0)` on `EINTR` instead of setting `failed = true; break;` and orphaning sibling children when a host signal (including `SIGCHLD` from Child 0 exiting under a guest-installed handler without `SA_RESTART`) interrupts `waitpid`.
   - Refuse/fall back with exit `124` before writing `batch.ready` if `SIGCHLD` has `SA_NOCLDWAIT` (or temporarily reset parent host `SIGCHLD` disposition during the parent-only fork/wait loop).
2. **Share fork-child signal reset with `process::fork` (`crates/swolesim/src/zygote.rs:120-156`, `process.rs:134-137`):**
   - Call `signal::forked()` and clear `d.pending`/`s.pending` inside `fork_case()` so `CAUGHT` bits (such as `SIGCHLD` from earlier sibling exits in the parent) never leak into forked zygote children.
3. **Fix zygote fd safety predicate and `dup2(fd, fd)` self-close bug (`crates/swolesim/src/dispatch/mod.rs:422-426`, `zygote.rs:129-133`):**
   - Tighten `file_descriptors_are_safe_for_zygote()` so redirected fd 0/1/2 (e.g. a file `dup2`ed onto stdin sharing a kernel offset across parallel children) falls back cleanly: require `file_fds`, `written_fds`, `socket_fds`, and `virtual_fds` to be empty and standard descriptors unmodified.
   - In `fork_case()`, if a guest closed fd 1 or 2 before the barrier and `File::create` allocates that same fd, convert via `IntoRawFd` instead of calling `dup2(fd, fd)` and immediately closing `fd` on `Drop`.
4. **Validate all pre-barrier invariants before writing `batch.ready` and fix mid-batch `fork()` failure (`crates/swolesim/src/zygote.rs:41-81, 137-155`):**
   - Before writing `batch.ready`, verify that `SWOLE_BENCH` at `state::ENV + ENV_STRIDE * slot` is still readable, writable, and NUL-terminated (falling back with exit `124` rather than panicking every child with exit `125`), and require `d.benchmark.is_none()`, `d.dumps.is_empty()`, `d.heap.pending.is_none()`, `d.threads[&s.tid].saved.is_empty()`, `d.pending == 0 && s.pending == 0`, and no writable `MAP_SHARED` or `MADV_DONTFORK` mappings supplied by the guest-memory VMA flags.
   - On `libc::fork() < 0`, clear `ids` (or break the outer loop cleanly after reaping `live`) and trigger clean fallback/cutoff instead of re-entering the inner fork loop on subsequent `waitpid` returns.
5. **Fix zygote CPU slot starvation and `mbx` bounce (`crates/cargo-swole/src/lib.rs:2059-2127`):**
   - Compute `minimum_group_slots`, `group_slots`, and `widths` using `let slots = parallel.min(cpus.len()).max(1)` instead of `parallel`, preventing the first zygote group from draining all performance CPUs and starving subsequent groups and leftover fresh jobs on hybrid Intel CPUs or when `--jobs > cores`.
   - Skip entering the zygote branch entirely when `mbx::scheduler().is_some()` instead of spawning threads only to bounce via `"zygote fallback"`.
6. **Fix hook and symbol-base lifecycle across `munmap`, reload, and `ET_EXEC` (`crates/swolesim/src/dispatch/mem.rs:97-100`, `mem.rs:117`, `symbols.rs:90`, `heap.rs:79-93`, `observe.rs:201-213`):**
   - Compute one shared ELF load bias (`0` for `ObjectKind::Executable`, `start` for `ET_DYN`) across `symbols`, `heap`, and `observe`, fixing double-added bases on non-PIE `ET_EXEC` binaries.
   - Avoid leaving orphaned `heap.hooks`/`observe.hooks` when a non-executable `PROT_READ` ELF mapping is `munmap`ped (evict hooks for any unmapped range or attach hooks only on active executable/loaded mappings), and update `syms.bases` on remap instead of sticking to the first `offset == 0` address forever.
7. **Mechanical proofs & tests:**
   - Add zygote equivalence tests comparing zygote children (`Dump` + `Observations`) against fresh workers under pre-barrier `SIGCHLD` handlers, `SA_NOCLDWAIT`, closed fd 1/2, redirected fd 0/1/2, `MAP_SHARED` mappings, modified/unmapped `state::ENV`, and mid-batch `fork()` failure.
   - Add a unit test in `cargo-swole` verifying zygote CPU width distribution when `parallel > cpus.len()`.
   - Add `swolesim` lifecycle tests for `PROT_READ` ELF `mmap` -> `munmap` -> remap another DSO at the same address, and non-PIE `ET_EXEC` hook attachment.

## Related

- [swolesim-guest-memory-and-syscall-safety](/quest/m2/swolesim-guest-memory-and-syscall-safety.md) - adds `MADV_DONTFORK` and `MAP_SHARED` tracking to `Mem`/`Map`

## Required

- [swolesim-guest-memory-and-syscall-safety](/quest/m2/swolesim-guest-memory-and-syscall-safety.md) - provides the `MAP_SHARED` and `MADV_DONTFORK` VMA flags consumed by the barrier invariant

## Hosts

- linux
- x86_64
