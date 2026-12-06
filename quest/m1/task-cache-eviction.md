# [S] Bound local task_cache disk usage with throttled LRU eviction

## Goal

`task_cache.rs::Store` (shared by `~/.cache/swole/test` and `~/.cache/swole/sim-cache`) enforces a fixed, configless local byte cap (1 GiB LRU, throttled on writes) that evicts oldest manifests and results first and then reclaims unreferenced blobs without disturbing concurrent readers/writers or pruning remote `mbx-cache`. Non-goal: adding user configuration keys or requiring manual cleanup commands.

## Plan

Decided 2026-12-05 (maintainer, `/quest-import`): ✅ enforce a fixed opinionated byte cap per local `Store` (1 GiB LRU, throttled on writes, pruning oldest manifests/results then unreferenced blobs) rather than an age TTL (rejected: 30-day TTL without a byte cap, which still allows unbounded spikes during heavy rebuild bursts on shared agent hosts; leaving local caches unbounded).

Implementation guidance:

- Implement bounded eviction inside `crates/cargo-swole/src/task_cache.rs` (`Store`, lines `340-404`) so both `~/.cache/swole/test` and `~/.cache/swole/sim-cache` inherit it automatically.
- Touch entry mtimes (throttled, e.g. only when older than a grace interval) on cache hits so active manifests/results stay hot without extra syscalls on every lookup.
- Trigger eviction only on writes and throttle scans (e.g. via a lock/stamp file) so read-only replay runs never scan `blobs/` or `results/`.
- Coordinate eviction with a file lock (or non-blocking try-lock so concurrent runs skip competing sweeps) and preserve reachability while accounting for blob bytes before evicting more entries:
  1. Build a reference count (and byte size) for each blob across every published file in `manifests/` and `results/` (including recently touched entries, so a hit that refreshes a manifest's mtime never drops its older blobs' refcounts).
  2. Walk eviction-eligible `manifests/` and `results/` oldest-first, applying the active-write grace window only when choosing which files may be deleted: as each eligible entry is selected for eviction, credit its own bytes plus the bytes of any blob whose reference count drops to zero, and stop as soon as remaining bytes reach the low-water mark (e.g. 75-80% of the 1 GiB cap) so hot entries are never evicted before blobs are unlinked.
  3. Unlink the selected manifests/results first, then unlink the unreferenced (plus any already-orphaned) blobs outside the grace window.
  4. Ensure a concurrent lookup that hits a concurrently deleted local entry falls back cleanly to a cache miss / remote `mbx-cache` fetch.
- Add tests with a small injected byte cap proving eviction reclaims space, shared blobs stay live until their last referencing result/manifest is evicted, and concurrent reads/writes survive cleanly.

## Closes

- [#173](https://github.com/kixel-ai/swole/issues/173)
