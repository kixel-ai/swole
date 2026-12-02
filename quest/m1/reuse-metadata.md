# [S] Revalidate full observable file metadata before reusing cached counts

## Goal

Local result reuse (`crates/cargo-swole/src/reuse.rs`) revalidates every non-`atime` metadata field a benchmark could have observed from `stat`-family syscalls on regular files and symlinks (including `nlink`, `ctime`, `ino`, `dev`, `blocks`, and `blksize`), keeps `size`/`mtime`/`ctime` excluded on char and block devices (checking `file_type`, `mode`, `uid`, `gid`, `dev`, `ino`, and `rdev`), checks stable directory identity and permissions (`file_type`, `mode`, `uid`, `gid`, `dev`, `ino`), and replays `access`/`faccessat` checks (catching Linux named ACL changes), remeasuring whenever observed metadata or access results changed or cannot be safely revalidated.

Non-goals: hashing file contents for metadata-only `stat` calls; invalidating reuse on `atime` changes, device-node I/O timestamps, or unrelated file writes inside stat'd directories like `/tmp` or the checkout root.

## Plan

Decided 2026-12-01 (maintainer, `/quest-import`, [kixel-ai/swole#110](https://github.com/kixel-ai/swole/issues/110)):

- ✅ Revalidate full observable file metadata before reusing cached `sim`/`quick` counts (rejected: keeping current `file_type`/`mode`/`uid`/`gid`/`size`/`mtime` check).
- ✅ Split `access`/`faccessat` from `stat`/`lstat`/`fstatat`/`statx`/`O_PATH`, check full non-`atime` metadata on regular files and symlinks (`file_type`, `mode`, `uid`, `gid`, `dev`, `ino`, `nlink`, `size`, `mtime`/`mtime_nsec`, `ctime`/`ctime_nsec`, `blocks`, `blksize`) while keeping `size`/`mtime`/`ctime` excluded on char/block devices (checking `file_type`, `mode`, `uid`, `gid`, `dev`, `ino`, `rdev` so `/dev/pts/N` I/O does not thrash reuse), and keep directory `stat*` checks to stable identity/permissions (`file_type`, `mode`, `uid`, `gid`, `dev`, `ino`) so unrelated `/tmp` or checkout writes do not thrash local reuse (rejected: checking `mtime`/`ctime`/`nlink`/`size` on directories; refusing reuse on any directory stat).

Culprit: [kixel-ai/swole#65](https://github.com/kixel-ai/swole/pull/65) (`reuse.rs:747-754` omitted `nlink`, `ctime`, `ino`, `dev`, `blocks`, `blksize`, and `rdev`, allowing adding a hard link to serve stale cached counts).

- In `crates/cargo-swole/trace.rs` and `crates/cargo-swole/src/reuse.rs:673-685`, split `Look::Metadata` into `Look::Access` (`access`/`faccessat`, recording both the requested mode and `faccessat` flags in the trace) and `Look::Metadata { follow }` (`stat`/`lstat`/`fstatat`/`statx`/`O_PATH`), and fix `O_PATH` so `O_NOFOLLOW` sets `follow = false` (`reuse.rs:676` currently hardcodes `follow: true`).
- During reuse validation of `Look::Access`, replay the original `access`/`faccessat` call (including its requested mode and flags) and verify the result (success or errno) matches, declining reuse if the call cannot be replayed (catching Linux named ACL changes that alter `R_OK`/`W_OK`/`X_OK` without changing `mode`/`uid`/`gid`).
- Bump the local cache record format/version as needed so existing records without the new metadata fields miss cleanly rather than failing to parse.
- Add warm-cache vs `--no-cache` integration tests covering:
  - The hard-link (`nlink`) reproduction (create a file, run `swole sim`, add a hard link with `ln`, run `swole sim` again and assert it remeasures and matches `--no-cache`).
  - Replaying `access`/`faccessat` when permissions or ACLs change.
  - Controls proving an unrelated file written into a stat'd directory and I/O on a character device still reuse cleanly.

## Hosts

- linux - exercises `reuse.rs` metadata validation under `swole sim`

## Closes

- [#110](https://github.com/kixel-ai/swole/issues/110)

## Related

- [Cross-host exact sim result caching via mbx-cache](/quest/m1/sim-mbx-cache.md) - carries metadata validation lessons into cross-host manifests
- [Keep a result across runs whose cgroup scope differs](/quest/m1/reuse-run-scoped-paths.md) - related local reuse path handling
