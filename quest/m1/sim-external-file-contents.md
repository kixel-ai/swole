# [M] Include external regular setup file contents in exact sim series

## Goal

When a benchmark's setup opens an external regular file (outside the checkout, build outputs, and launch-scoped paths, and outside `/proc`, `/sys`, and `/dev` pseudo-filesystems), its content digest enters the benchmark's `env` series hash (`inputs::Env` for both `sim` and `quick`), so changing bytes in an external setup fixture starts a distinct series instead of shifting counts under the same exact series. If an opened external regular file cannot be hashed (deleted before post-run hashing, unreadable, or modified mid-run), exact `sim` fails loudly rather than publishing an unverified exact count.

Non-goals: hashing `/proc`, `/sys`, or `/dev` pseudo-files (such as `/proc/cpuinfo` or `/dev/sysgenid`, which stay path+errno only so glibc and `aws-lc` keep working); hashing files that were only stat'd or checked with `access`/`readlink`.

## Plan

Decided 2026-12-01 (maintainer, `/quest-import`, [kixel-ai/swole#111](https://github.com/kixel-ai/swole/issues/111)):

- ✅ Hash opened external regular setup files into `Env.host` so changing an external fixture starts a distinct series (rejected: keeping external setup file contents omitted as `README.md:312` currently documents).
- ✅ Exclude `/proc`, `/sys`, and `/dev` pseudo-filesystems (keeping them path+errno only), fail exact `sim` when an opened external regular file cannot be hashed (deleted, unreadable, or modified mid-run), and apply to shared `inputs::Env` across `sim` and `quick` (rejected: `sim`-only divergence in `inputs::Env`; warning and keeping path-only when hashing fails).

Culprit: [kixel-ai/swole#88](https://github.com/kixel-ai/swole/pull/88) (`crates/cargo-swole/src/inputs.rs:281-325` recorded external paths by call, errno, and symlink target without contents).

- Identify content-reading external calls from `Trace::files`: `open`/`openat` (non-`O_PATH`, `errno == 0`) and `fopen` (`errno == 0`) on paths outside `outside` and `launch_path`.
- Check pseudo-filesystems robustly on Linux (`statfs` filesystem magic for `PROC_SUPER_MAGIC`, `SYSFS_MAGIC`, `TMPFS`/`DEVTMPFS` under `/dev`, plus `/proc`, `/sys`, `/dev` prefixes) so `/proc/cpuinfo` (which Linux reports as `S_IFREG`) and `/dev/sysgenid` stay path+errno only and never block or split series run-to-run.
- For regular files outside pseudo-fs, stream-hash contents (reusing `reuse.rs`'s streaming `hash_file` helper and `recent()` mid-run modification guard) and append the content digest to the `Env.host` entry.
- If an opened regular external file disappears before post-run hashing, is unreadable, or fails the mid-run modification check, fail an exact `sim` run loudly naming the path (while sampled/threaded runs keep running, since they are already labeled approximate).
- Update `README.md` ("What a benchmark reads") to document external regular file content hashing and the pseudo-fs boundary.
- Add tests (with `--no-cache` and constant executable) verifying:
  - Changing one byte of an external regular setup file changes the `env` hash and series name.
  - A setup file deleted before process exit fails exact `sim` loudly naming the path (per `AGENTS.md`'s rule that every fail-closed error has a test that triggers it).
  - Reading `/proc/cpuinfo` or `/dev/sysgenid` stays path-only and keeps repeating under one series.

## Hosts

- linux - exercises `swole sim`, `inputs.rs`, and Linux `statfs`/preload tracing

## Closes

- [#111](https://github.com/kixel-ai/swole/issues/111)

## Related

- [Revalidate full observable file metadata before reusing cached counts](/quest/m1/reuse-metadata.md) - local cache revalidation counterpart
- [Cross-host exact sim result caching via mbx-cache](/quest/m1/sim-mbx-cache.md) - cross-host series and manifest keys
