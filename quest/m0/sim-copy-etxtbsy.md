# [S] Fix ETXTBSY in parallel sim copy fallback

## Goal

Parallel `swole sim` succeeds reliably whenever normalized `/tmp` launches fall back to copying (both cross-filesystem `/tmp` `EXDEV` and `fs.protected_hardlinks` `PermissionDenied`, such as Nix store binaries), without failing with `Text file busy` (`ETXTBSY`), while preserving executable bytes, launch normalization, launch fingerprint, and measured counts.

## Plan

Culprit PR: [kixel-ai/swole#149](https://github.com/kixel-ai/swole/pull/149) (normalized `/tmp/swole-<16 hex>/<name>` launch path with copy fallback when hard-linking fails).

Decided 2026-12-03 (maintainer, `/quest-plan`): ✅ track as an `m0` release blocker (rejected: deferring to `m1`), since parallel `sim` currently aborts on real multi-filesystem Linux hosts (such as `rind` on desktop), forcing `--jobs 1`.

Implementation guidance:

- Root cause: when the copy fallback (`EXDEV` or `PermissionDenied` under `fs.protected_hardlinks`) writes a new executable into `/tmp/swole-...` concurrently with sibling worker threads calling `fork`, a forked child inherits the open writable file descriptor to the copied executable until `exec` (even with `O_CLOEXEC`, and renaming keeps the same inode), causing `execve` to return `ETXTBSY`.
- Pre-stage every unique benchmark executable into its normalized `/tmp` path with all writable executable file descriptors closed before spawning any worker threads, so no worker can `fork` while any writable executable descriptor is open.
- Also audit `bench.rs` fresh timing copies from [kixel-ai/swole#159](https://github.com/kixel-ai/swole/pull/159) (once merged) for the same fork/write-fd race, without replacing fresh files with hard links.
- Verify executable bytes, launch fingerprint, failure cleanup, and identical measured counts across the hard-link path, the cross-filesystem copy path, and the `PermissionDenied` copy path under concurrent `--jobs 4` `sim`.

## Hosts

- linux - `sim` and `/tmp` launch normalization run on Linux

## Closes

- [#178](https://github.com/kixel-ai/swole/issues/178)
