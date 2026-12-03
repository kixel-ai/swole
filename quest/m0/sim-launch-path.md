# [S] Normalize sim executable launch path length

## Goal

`swole sim` launches every counted benchmark process (both the Valgrind pass and `sim`'s native allocation pass) through a constant-length symlink so `argv[0]` never shifts heap allocation size classes across checkout or target-directory path lengths, and versions the `sim` fingerprint so old and new counts never share a series.

Non-goal: changing `quick` or `bench` launch paths, or relocating executables for `/proc/self/exe` (`crates/swole` itself does not call `current_exe()`, and CodSpeed compatibility is scheduled for removal in [drop-codspeed](/quest/m0/drop-codspeed.md)).

## Plan

Decided 2026-12-02 (maintainer, `/quest-import`, [kixel-ai/swole#121](https://github.com/kixel-ai/swole/issues/121)):

- ✅ Normalize `argv[0]` alone via a constant-length symlink passed to Valgrind, preserving `$ORIGIN` and avoiding disk copies of large LTO binaries, since CodSpeed compatibility is already scheduled for removal in `m0` (rejected: hardlinking or copying the executable to a constant-length path to normalize `/proc/self/exe` as well).
- ✅ Version or extend the `sim` fingerprint so counts before and after the normalized launch path do not share a series or cache key.

Implementation guidance:

- In `crates/cargo-swole/src/lib.rs` (`profile` / `pad`) and `crates/cargo-swole/src/heap.rs` (for `sim`'s padded native allocation pass), create a constant-length symlink at a fixed-length absolute path under `/tmp` (which `inputs::Roots::launch` already skips, avoiding both checkout-path-length overflow and traced-input leakage) pointing to the real benchmark executable, and pass that symlink as the program argument.
- Keep `pad()` sizing the stack accurately for the constant-length `argv[0]` and `AT_EXECFN`, and clean up the symlink when the job finishes.
- Add a launch-normalization marker in `Fingerprint` (`crates/cargo-swole/src/fingerprint.rs`) so existing series and caches do not mix pre-fix and post-fix counts.
- Verify with uncached `swole sim --no-cache` runs of the same binary from short and long directory paths (including an address-sensitive fixture such as a pointer-keyed hash map and a fixture whose `setup_bytes` depends on `argv[0]` length) that instruction counts, simulated events, and `setup_bytes` match bit-for-bit across path lengths.

## Hosts

- linux - exercises Valgrind Callgrind `sim` launches

## Closes

- [#121](https://github.com/kixel-ai/swole/issues/121)

## Related

- [Drop CodSpeed compatibility](/quest/m0/drop-codspeed.md) - removes CodSpeed compat crates (whose own `current_exe()` re-exec was the only `/proc/self/exe` reader)
- [Cross-host exact sim result caching via mbx-cache](/quest/m1/sim-mbx-cache.md) - relies on cross-checkout exact `sim` agreement
