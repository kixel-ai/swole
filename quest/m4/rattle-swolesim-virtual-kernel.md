# [M] Rewrite SwoleSim virtual kernel state machines (fds, paths, VMA ledger, reactor, io_uring) in Rattle

## Goal

Move the pure state-machine halves of SwoleSim's virtual kernel (`crates/swolesim/src/{fds.rs, dispatch/path.rs, dispatch/vfile.rs, mem.rs [VMA ledger], reactor.rs, reactor/poll.rs, reactor/inet.rs, reactor/inet/udp.rs, reactor/uring.rs, syscall.rs, cpuid.rs}`) into a proven native Rattle crate `rattle/swolesim_kernel`, materialized via `snek rs materialize` while keeping the thin host-I/O adapter layer cleanly separated until [rattle-swolesim-foreign-runtime-cutover](/quest/m4/rattle-swolesim-foreign-runtime-cutover.md).

Non-goals: expanding SwoleSim's frozen kernel-emulation scope beyond Rust benchmarks and existing Tokio, `io_uring`, loopback, and GStreamer plugin scanner support; porting dead `zygote.rs` (deleted by [#627](https://github.com/kixel-ai/swole/pull/627)); pulling host `memfd_create`/`mmap`/`std::fs::read_link`/host `OwnedFd` ownership or `&mut Dbt` into the pure Rattle crate.

## Plan

1. **Define explicit pure-vs-host boundary before porting:**
   - **Pure Rattle (`rattle/swolesim_kernel`):**
     - `fds`: virtual fd table bookkeeping (`Table`, deterministic lowest-free-fd allocation up to virtual `RLIMIT_NOFILE`, `Target`/`Object` metadata, close-on-exec bitsets); host fd open/dup/close remains in a thin host adapter keyed by handle ID.
     - `dispatch/path`: canonical path/symlink/magic-`/proc` walker (`/proc/self`, `/proc/thread-self`, `/proc/<vpid>`, `/proc/self/fd/<vfd>`, `/proc/self/task/<vtid>`, staging aliases) driven by a step/effect result (`NeedReadLink(path)` / `Resolved(...)`) so the caller executes `std::fs::read_link`.
     - `dispatch/vfile`: pure synthetic `/proc/*` and `/sys/*` byte generation and deterministic `stat`/`statfs` struct construction; host `memfd_create` + `write` stays in the host adapter.
     - `mem`: pure VMA ledger (`BTreeMap` first-fit `gap()` allocator, `VmaFlags::{DONTFORK,SHARED}`, `proc_maps()` synthesis, SMC `code_pages` tracking, guest-address range bounds checks). Range operations seek to the mapping that covers `start` (`O(log M + k)`) instead of scanning from address 0, and `gap()` takes the address to search from. When `mremap` hits a host mapping the ledger does not know, the host adapter in `dispatch/mem.rs` reads that mapping's end from `/proc/self/maps` and searches from there, giving the same lowest-fit address as today's 4 KiB steps ([x86-64 JIT and `Sim`](https://github.com/kixel-ai/swole/blob/768441161b79395ee1e280122c34acb8856aab88/quest/m3/swolesim-x86-jit-and-sim-physics.md) step 5). Keep architectural permissions separate from host ones, as `code_pages` does, so the runtime can guard `ENV`/`environ` pages later.
     - `reactor` (`reactor.rs`, `reactor/poll.rs`, `reactor/inet.rs`, `reactor/inet/udp.rs`, `reactor/uring.rs`): pure readiness queues, `epoll`/`poll`/`ppoll`/`eventfd2`/`AF_UNIX`/`inotify` state transitions, in-memory `127.0.0.1`/`::1` TCP & UDP queues (`sendmmsg`/`recvmmsg`, GSO/GRO, `cmsg`), and `io_uring` SQ/CQ/provided-buffer state transitions operating on passed ring slices (`&mut [u8]`) rather than `&mut Dbt` or host `memfd`/`mmap`.
     - `syscall`: x86-64 and aarch64 syscall tables; `cpuid`: pure leaf-synthesis policy matching `swolesim_sim`'s L1/LL geometry and hiding `RDRAND`/`RDSEED`/`AMX`/`AVX10`/`APX` and non-BW `AVX-512`.
   - **Thin host-I/O adapter (stays in Rust until `rattle-swolesim-foreign-runtime-cutover`):** `memfd_create`+`mmap` ring backing for `reactor/uring.rs`, `std::fs::read_link` for `dispatch/path.rs`, host `OwnedFd`/`dup`/`close` for `fds.rs`, and `&mut Dbt` guest-memory read/write plumbing.
2. **Materialize & cut over:**
   - Emit `rattle/swolesim_kernel` (`#![never_panics]`, `#![total]`, `specs/Allows.antt`) via `mir2rs`, rewire `crates/swolesim/src/{fds,mem,reactor*,dispatch/{path,vfile},syscall,cpuid}.rs` to thin host adapters over `swolesim_kernel`, and delete all duplicated Rust state-machine logic.
3. **Verify:**
   - All `fds/test.rs`, `mem/test.rs`, `syscall/test.rs`, `dispatch/test.rs`, `swolesim-loader-and-syscall-fuzzing` syscall/reactor fuzz suites, Tokio/`io_uring` integration tests, `snek prove --check`, `snek tv`, and `nix develop --command quest gate just ci` pass with bit-exact counts on `moq-dev/moq` and `kixel-ai/rind`.

## Required

- [snek-workspace-bootstrap](/quest/m4/snek-workspace-bootstrap.md) - establishes `snek.toml`, `rattle/`, and CI proving gates
- [swolesim-host-isolation-and-wake-fixes](/quest/m3/swolesim-host-isolation-and-wake-fixes.md) - fixes `MAP_HUGETLB`/`MAP_LOCKED` host isolation and wake-signal exhaustion before porting
- [split-swolesim-arch-and-monoliths](/quest/m3/split-swolesim-arch-and-monoliths.md) - simplifies `dispatch/mod.rs` boundaries before porting
