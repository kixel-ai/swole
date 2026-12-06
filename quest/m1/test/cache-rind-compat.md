# [XS] Unblock rind test caching for proptest ancestor probes and /dev/sysgenid

## Goal

`swole test`'s sandboxed cache accepts `aws-lc`'s `/dev/sysgenid` open (already blocked from reading by Landlock) and `proptest`'s missing-only (`M`) probes for `lib.rs` and `main.rs` directly inside strict workspace ancestor directories, unblocking all 86 failing `rind` batches without `--no-cache` or consumer configuration. Non-goal: allowing arbitrary host reads outside the workspace or ignoring existing files in ancestor directories.

## Plan

Decided 2026-12-05 (maintainer, `/quest-import`): ✅ allow `/dev/sysgenid` as a sandboxed pseudo-path (Landlock already guarantees it cannot be read) and ignore missing-only (`M`) probes for `lib.rs`/`main.rs` directly under strict workspace ancestor directories (rejected: recording and revalidating ancestor path absence across hosts, which complicates cross-host cache keys; requiring `rind` to configure `proptest` or pass `--no-cache`).

Implementation guidance:

- In `crates/cargo-swole/src/test/cache.rs:77-85, 541-561`:
  - Ignore failed opens (`tag == b'M'` or `tag == b'F'`, never a readable open) of `/dev/sysgenid` when `sandbox.rs` is active, where Landlock at `sandbox.rs:296` only grants access to `/dev/null`, `/dev/zero`, `/dev/full`, ensuring `open("/dev/sysgenid")` fails (`fd < 0`) on every host (both non-EC2 `ENOENT` and EC2 `EACCES`) and `aws-lc` takes the same unavailable-device branch. Keep a readable host `/dev/sysgenid` failing loud.
  - Extend the strict workspace-ancestor check (`cache.rs:554-561`) to also ignore missing-only (`tag == b'M'`) probes whose parent is a strict ancestor of `workspace` and whose filename is `lib.rs` or `main.rs`. Keep existing-file reads (`tag != b'M'`) and any other filenames failing loud.
- Add tests covering: (a) missing `<ancestor>/lib.rs` and `<ancestor>/main.rs` probes cache cleanly, (b) an existing file read or an unrelated missing filename in an ancestor still fails loud, and (c) opening `/dev/sysgenid` inside the sandbox caches cleanly. Verify on `kixel-ai/rind` (`swole test -- -p rind`) if available locally.

## Hosts

- linux - `swole test` sandbox and trace preload run on Linux

## Closes

- [#176](https://github.com/kixel-ai/swole/issues/176)
