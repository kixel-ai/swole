# [S] Revalidate full observable file metadata before reusing cached counts

## Goal

Local result reuse (`crates/cargo-swole/src/reuse.rs`) revalidates every non-`atime` metadata field a benchmark could have observed from `stat`-family syscalls on non-directories (including `nlink`, `ctime`, `ino`, `dev`, `blocks`, `blksize`, and `rdev`), splits `access`/`faccessat` permission checks from `stat*`, and checks stable directory identity/permissions (`file_type`, `mode`, `uid`, `gid`, `dev`, `ino`), remeasuring whenever observed metadata changed or cannot be safely revalidated.

Non-goals: hashing file contents for metadata-only `stat` calls; invalidating reuse on `atime` changes or on unrelated file writes inside stat'd directories like `/tmp` or the checkout root.

## Plan

Decided 2026-12-01 (maintainer, `/quest-import`, [kixel-ai/swole#110](https://github.com/kixel-ai/swole/issues/110)):

- ✅ Revalidate full observable file metadata before reusing cached `sim`/`quick` counts (rejected: keeping current `file_type`/`mode`/`uid`/`gid`/`size`/`mtime` check).
- ✅ Split `access`/`faccessat` (keep existence/permissions: `file_type`, `mode`, `uid`, `gid`) from `stat`/`lstat`/`fstatat`/`statx`/`O_PATH`, check full non-`atime` metadata (`file_type`, `mode`, `uid`, `gid`, `dev`, `ino`, `nlink`, `size`, `mtime`/`mtime_nsec`, `ctime`/`ctime_nsec`, `blocks`, `blksize`, and `rdev` for char/block devices) on non-directories, and keep directory `stat*` checks to stable identity/permissions (`file_type`, `mode`, `uid`, `gid`, `dev`, `ino`) so unrelated `/tmp` or checkout writes do not thrash local reuse (rejected: checking `mtime`/`ctime`/`nlink`/`size` on directories; refusing reuse on any directory stat).

Culprit: [kixel-ai/swole#65](https://github.com/kixel-ai/swole/pull/65) (`reuse.rs:747-754` omitted `nlink`, `ctime`, `ino`, `dev`, `blocks`, `blksize`, and `rdev`, allowing adding a hard link to serve stale cached counts).

- In `crates/cargo-swole/src/reuse.rs:673-685`, split `Look::Metadata` into `Look::Access` (`access`/`faccessat`) and `Look::Metadata { follow }` (`stat`/`lstat`/`fstatat`/`statx`/`O_PATH`), and fix `O_PATH` so `O_NOFOLLOW` sets `follow = false` (`reuse.rs:676` currently hardcodes `follow: true`).
- Bump the local cache record format/version as needed so existing records without the new metadata fields miss cleanly rather than failing to parse.
- Add a warm-cache vs `--no-cache` integration test covering the hard-link (`nlink`) reproduction (create a file, run `swole sim`, add a hard link with `ln`, run `swole sim` again and assert it remeasures and matches `--no-cache`), plus a control proving an unrelated file written into a stat'd directory still reuses cleanly.

## Hosts

- linux - exercises `reuse.rs` metadata validation under `swole sim`

## Closes

- [#110](https://github.com/kixel-ai/swole/issues/110)

## Related

- [Cross-host exact sim result caching via mbx-cache](/quest/m1/sim-mbx-cache.md) - carries metadata validation lessons into cross-host manifests
- [Keep a result across runs whose cgroup scope differs](/quest/m1/reuse-run-scoped-paths.md) - related local reuse path handling
