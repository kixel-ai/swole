# [S] Normalize sim executable launch path length

## Goal

`swole sim` launches every counted benchmark process (both the Valgrind pass and `sim`'s native allocation pass) through a hardlink (or a copy across filesystems) at a constant-length path, so neither `argv[0]` nor `/proc/self/maps` and `/proc/self/exe` shift heap allocation sizes or addresses across checkout or target-directory path lengths, and versions the `sim` fingerprint so old and new counts never share a series.

Non-goal: changing `quick` or `bench` launch paths.

## Plan

Decided 2026-12-02 (maintainer, `/quest-import`, [kixel-ai/swole#121](https://github.com/kixel-ai/swole/issues/121)):

- Superseded 2026-12-03, below: ✅ Normalize `argv[0]` alone via a constant-length symlink passed to Valgrind, preserving `$ORIGIN` and avoiding disk copies of large LTO binaries, since CodSpeed compatibility is already scheduled for removal in `m0` (rejected: hardlinking or copying the executable to a constant-length path to normalize `/proc/self/exe` as well).
- ✅ Version or extend the `sim` fingerprint so counts before and after the normalized launch path do not share a series or cache key.

Decided 2026-12-03 (maintainer, `/quest-run`, [comment](https://github.com/kixel-ai/swole/pull/149#issuecomment-7382035967)), superseding the 2026-12-02 symlink-only decision:

- ✅ Launch through a hardlink at the constant-length `/tmp` path, falling back to a copy when `/tmp` is on another filesystem, so `/proc/self/maps` and `/proc/self/exe` are path-independent too: before `main`, Rust std's stack-overflow setup calls glibc's `pthread_getattr_np`, which reads `/proc/self/maps` (naming the real executable, not a symlink) into a heap buffer, so a symlink alone left heap addresses moving with the checkout path's length. `$ORIGIN` then names the `/tmp` directory; Cargo's library path still reaches the benchmark (rejected: keep the symlink and narrow the Goal; `/quest-advice`).

Implementation guidance:

- In `crates/cargo-swole/src/lib.rs` (`profile` / `pad`) and `crates/cargo-swole/src/heap.rs` (for `sim`'s padded native allocation pass), hardlink (or copy) the real benchmark executable to a fixed-length absolute path under `/tmp` (which `inputs::launch_path` already skips, avoiding both checkout-path-length overflow and traced-input leakage), and pass that path as the program argument.
- Keep `pad()` sizing the stack accurately for the constant-length `argv[0]` and `AT_EXECFN`, and clean up the link when the job finishes.
- Add a launch-normalization marker in `Fingerprint` (`crates/cargo-swole/src/fingerprint.rs`) so existing series and caches do not mix pre-fix and post-fix counts.
- Verify with uncached `swole sim --no-cache` runs of the same binary from short and long directory paths (including an address-sensitive fixture such as a pointer-keyed hash map and a fixture whose `setup_bytes` depends on `argv[0]` length) that instruction counts, simulated events, and `setup_bytes` match bit-for-bit across path lengths.

## Hosts

- linux - exercises Valgrind Callgrind `sim` launches

## Closes

- [#121](https://github.com/kixel-ai/swole/issues/121)

## Related

- [Drop CodSpeed compatibility](/quest/m0/drop-codspeed.md) - removes CodSpeed compat crates (whose own `current_exe()` re-exec was the only `/proc/self/exe` reader)
- [Cross-host exact sim result caching via mbx-cache](/quest/m1/sim-mbx-cache.md) - relies on cross-checkout exact `sim` agreement
