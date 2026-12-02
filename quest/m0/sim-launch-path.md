# [S] Normalize sim executable launch path length

## Goal

`swole sim` launches every counted benchmark process through a constant-length symlink so `argv[0]` never shifts heap allocation size classes across checkout or target-directory path lengths, and versions the `sim` fingerprint so old and new counts never share a series.

Non-goal: changing `quick` or `bench` launch paths, or relocating executables for `/proc/self/exe` (CodSpeed compatibility is scheduled for removal in [drop-codspeed](/quest/m0/drop-codspeed.md)).

## Plan

Decided 2026-12-02 (maintainer, `/quest-import`, [kixel-ai/swole#121](https://github.com/kixel-ai/swole/issues/121)):

- ✅ Normalize `argv[0]` alone via a constant-length symlink passed to Valgrind, preserving `$ORIGIN` and avoiding disk copies of large LTO binaries, since CodSpeed compatibility is already scheduled for removal in `m0` (rejected: hardlinking or copying the executable to a constant-length path to normalize `/proc/self/exe` as well).
- ✅ Version or extend the `sim` fingerprint so counts before and after the normalized launch path do not share a series or cache key.

Implementation guidance:

- In `crates/cargo-swole/src/lib.rs` (`profile` / `pad`), create a constant-length symlink (for example inside a fixed-length path under the job's run directory or temp directory, padded to a fixed byte length) pointing to the real benchmark executable, and pass that symlink as the program argument to Valgrind.
- Keep `pad()` sizing the stack accurately for the constant-length `argv[0]` and `AT_EXECFN`, and ensure `inputs::Trace` ignores the symlink path (or maps it cleanly) so per-run temp symlink paths never leak into traced file inputs or cache keys.
- Bump/add a launch-normalization marker in `Fingerprint` (`crates/cargo-swole/src/fingerprint.rs`) so existing series and caches do not mix pre-fix and post-fix counts.
- Verify with uncached `swole sim --no-cache` runs of the same binary from short and long directory paths (including an address-sensitive fixture such as a pointer-keyed hash map or heap-layout probe) that instruction counts and all simulated events match bit-for-bit across path lengths.

## Hosts

- linux - exercises Valgrind Callgrind `sim` launches

## Closes

- [#121](https://github.com/kixel-ai/swole/issues/121)

## Related

- [Drop CodSpeed compatibility](/quest/m0/drop-codspeed.md) - removes the CodSpeed `/proc/self/exe` re-exec path
- [Cross-host exact sim result caching via mbx-cache](/quest/m1/sim-mbx-cache.md) - relies on cross-checkout exact `sim` agreement
