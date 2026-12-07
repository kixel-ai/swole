# [S] Guard pre-build cache publishing against permission-only build-script input changes

## Goal

`sim`'s and `swole test`'s pre-build caches refuse to publish an entry when any build script's watched path cannot be proven to predate the build script's last run (such as after a permission-only `chmod` that moves `ctime` without moving `mtime`), verified by a warm-vs-clean fixture test whose generated output depends on a file mode.

## Plan

Decided 2026-12-07 (maintainer, `/quest-import`, [kixel-ai/swole#270](https://github.com/kixel-ai/swole/issues/270)):

- ✅ Add the conservative pre-build cache publication guard in `m1` (rejected: closing as not planned).

Found during local review of [kixel-ai/swole#264](https://github.com/kixel-ai/swole/pull/264) (pre-existing on `main` for watched files' modes; #264 extended `tree()` to directories' modes too):

- `crates/cargo-swole/src/test/packages.rs:716,742,751` keys build-script `rerun-if-changed` paths (and default package roots when no `rerun-if-changed` is printed) with `test::cache::tree()`, which hashes all permission bits (`Bits::All`), whereas Cargo reruns a build script only on `mtime`.
- After a permission-only `chmod` (moving `ctime` and mode, not `mtime`), the pre-build cache lookup misses, Cargo reuses the stale build-script output without rerunning the script, `unsettled(..., self.started, false)` passes because `chmod` happened before the run started, and `sim_cache::publish` (and `swole test` cache) publishes the stale binary's counts under the new mode digest to the shared cache.
- Keep [kixel-ai/swole#264](https://github.com/kixel-ai/swole/pull/264)'s distinction between ordinary Cargo inputs (`Bits::Exec`) and build-script watched inputs (`Bits::All`); do not weaken `tree()` to force cache hits.
- Before publishing a pre-build entry in both `sim` (`sim_cache.rs`) and `swole test` (`test/packages.rs`), check every build script's watched paths (including every entry walked by `tree()` and traversed symlinks) against the `mtime` of the active build-script log path returned by `build_script_output` (`crates/cargo-swole/src/inputs.rs:1142`, which already prefers Cargo v2's `run/stdout` over legacy `output` so a stale `output` beside `run/stdout` cannot be read): conservatively skip publishing if any watched path's `ctime` is at or newer than that active log file's `mtime` (or if either timestamp cannot be read cleanly), so only a build where Cargo ran the script after the last metadata change is published.
- Test with a local fixture whose `build.rs` embeds a watched path's permission bits into the compiled output: run once, `chmod` the watched path without changing `mtime`, run warm and confirm the stale result is not published (and a clean build produces the updated output), while confirming irrelevant umask differences on ordinary Cargo source files still share as #264 intends.

## Closes

- [#270](https://github.com/kixel-ai/swole/issues/270)
