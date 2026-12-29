# [S] Release manifests lock before cache sweeps and prune stale swole cache

## Goal

`swole test` never holds the global `manifests.lock` during a 1 GiB cache sweep, and `~/.cache/swole/` automatically prunes orphaned/stale compare worktrees and outdated embedded preload libraries without affecting active runs or adding configuration knobs.

Non-goals: changing `swole test`'s cache schema, keys, or remote `mbx-cache` protocol; changing the shared-worktree key (`--git-common-dir`) or warm-base design (covered by [Spike warm base worktree for sim compare](/quest/m2/spike-sim-warm-base-worktree.md)); or adding a persistent `sim` result cache.

## Plan

Verified wastes and lock contention:

1. **Global lock held across full cache sweep:** `Store::update_manifest` (`crates/cargo-swole/src/test/cache.rs`) acquires the host-wide `~/.cache/swole/test/manifests.lock` and calls `self.write(...)`, which synchronously calls `self.after_write(len)` → `self.sweep()`. While `sweep()` walks, stats, and reads every manifest/result file in the 1 GiB store, every other `swole test` worker thread and concurrent agent on the host stalls waiting on `manifests.lock`.
2. **Unbounded `~/.cache/swole/` disk growth:** Outside `test/`, nothing prunes `~/.cache/swole/`:
   - Orphaned compare worktrees (from deleted checkouts and pre-`#468` per-checkout keys) remain indefinitely; audited at **9.3 GB** across 6 dead worktrees (`target/` dirs of 620 MiB–2.7 GiB each) on a single dev machine.
   - `preload::write` (`crates/cargo-swole/src/preload.rs`) writes content-hashed `heap-threads-<hash>.{dylib,so}`, `threads-<hash>.so`, and `test-{preload,interpose}-<hash>.{dylib,so}` files and never removes older versions; audited at 70+ stale `.dylib` files on one machine.

Implementation plan:

1. **Decouple `manifests.lock` from `sweep()`:** Split `Store::write` into a raw atomic write returning bytes written and a separate `after_write(len)` call, and drop `manifests.lock` in `update_manifest` before calling `after_write(len)`. Verify concurrent manifest updates do not block on an active sweep.
2. **Opportunistic compare-worktree GC (`compare.rs`):** Throttled by a cache stamp file (matching `test/cache.rs`'s `SWEEP_EVERY` pattern, non-blocking `try_lock`), scan sibling `<name>-<12hex>` directories in `crate::cache()` excluding the active entry:
   - Never touch a worktree whose `.lock` file fails `try_lock()`.
   - Remove entries whose `.git` file points to a missing gitdir/common-dir (origin repo deleted) or lacks a valid `.git`, along with their `.lock` file.
   - Remove stale unlocked worktrees untouched past an age/size threshold (e.g., LRU eviction above a sensible disk cap or >14 days unused, citing the bound in a comment and keeping recently used active repo worktrees warm).
3. **Opportunistic preload library GC (`preload.rs`):** Currently `preload::write` returns early on a cache hit without updating the file's mtime, while `swole test` and `swole bench` pass that path in `LD_PRELOAD`/`DYLD_INSERT_LIBRARIES` for every spawned batch or sample—so pruning on install-time mtime alone would delete a library still in use by a concurrently running older `swole` binary. Fix both sides:
   - On a cache hit in `preload::write`, refresh the file's mtime when stale (matching `test/cache.rs`'s `FRESH`-throttled `set_modified(SystemTime::now())` so repeated hits do not hammer metadata).
   - When `preload::write` takes the slow path to install a new digest, remove sibling `<name>-<12hex>.<ext>` files whose digest differs from the active library only if their refreshed mtime is older than a multi-day grace window (e.g., 7 days—longer than any active run, preventing two `swole` versions used in turn from deleting each other's preload).
4. **Verify:** Add unit tests covering lock release before sweep, orphaned/stale compare worktree eviction (and preservation of locked or active worktrees), and preload mtime refresh + grace-window cleanup (verifying a recently hit older sibling stays while an expired sibling is removed); run `just ci`.

## Related

- [Spike warm base worktree for sim compare](/quest/m2/spike-sim-warm-base-worktree.md) - complementary compare-worktree lifecycle work
- [Try and announce swole](/quest/m2/announce-swole.md) - stays unblocked
