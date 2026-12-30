# [S] Split crates/swolesim/src/dispatch.rs into focused submodules

## Goal

`crates/swolesim/src/dispatch.rs` (3,161 lines) is decomposed into small, cohesive submodules along its natural architectural boundaries—execution core, Linux syscall dispatch, virtual `/proc`/`/sys` files, and guest memory syscalls—reducing context overhead and merge contention for future SwoleSim work with zero behavior, performance, or fingerprint changes.

Non-goals: changing SwoleSim's kernel emulation boundary, modifying any syscall behavior, changing guest addresses or fingerprints, or implementing the zygote fork-server itself (owned by [swolesim-zygote-fork-server](/quest/m3/swolesim-zygote-fork-server.md)).

## Plan

Decided 2026-12-29 (agent, under the maintainer's post-[#549](https://github.com/kixel-ai/swole/pull/549) directive to reconsider over-pruned compounding work and decide autonomously): ✅ execute the `dispatch.rs` structural split that the 2026-12-28 decision deferred until the spike verdicts landed (all three spikes have now merged in `#538`, `#541`, and `#542`), unblocked from [announce-swole](/quest/m2/announce-swole.md) (rejected: leaving the 3,161-line monolith intact ahead of zygote work).

Decided 2026-12-30 (maintainer, `/quest-plan`): ✅ defer to `m3` alongside [swolesim-zygote-fork-server](/quest/m3/swolesim-zygote-fork-server.md) so `dispatch.rs` is split only after `m2`'s release, bug fixes, and soundness verification land (rejected: dropping this split; keeping it in `m2`).

1. **Split `crates/swolesim/src/dispatch.rs` into `crates/swolesim/src/dispatch/` submodules:**
   - `dispatch/mod.rs`: `Dbt`, `Stats`, `Step`, `Blocked`, `Outcome`, `Benchmark`, the DBT execution and benchmark-window state machine (`go`, `drain`, `stop`, `dump`, `special`, `client`), and thread blocking/scheduling (`sleep`, `unblocked`, `exit`, `clone`, `futex`, `deadline`).
   - `dispatch/syscall.rs`: `syscall`, `try_syscall`, `raw`, `reaching`, `path_bytes`, `written`/`write_whole`, `host_pair`, `unix_address`, `yielded`, `uninterrupted`.
   - `dispatch/vfile.rs`: `VirtualFile`, `pinned_file`, `own_cmdline`, `own_maps`, `virtual_file`, `virtual_stat`.
   - `dispatch/mem.rs`: `mmap`, `mremap`, `unmap_guest`, `brk`.
   - Keep `dispatch/test.rs` wired under `dispatch/mod.rs` with zero deleted assertions.
2. **Preserve exact behavior and verify:**
   - Keep every `#[inline]` / `#[cold]` attribute, syscall refusal message, and virtual file content byte-identical.
   - Run `just ci` in `nix develop` (including all SwoleSim unit tests, integration tests, and repeatability checks).

## Hosts

- linux
- x86_64

## Related

- [Reuse translated startup code in SwoleSim with a pre-case zygote fork-server](/quest/m3/swolesim-zygote-fork-server.md) - benefits from the cleaner `dispatch/` boundary
- [Clean up swolesim crate boundary and release tag gate](/quest/m2/swolesim-boundary-and-release-gate.md) - independent `swolesim` crate boundary cleanup
