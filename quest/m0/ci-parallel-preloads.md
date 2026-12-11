# [S] Cache cargo-swole/build.rs preload builds across worktrees

## Goal

`crates/cargo-swole/build.rs`, which already compiles its embedded `cdylib` preload libraries in parallel, on `rust-lld`-linked targets (`x86_64-unknown-linux-gnu`, `aarch64-unknown-linux-gnu`, `x86_64-pc-windows-msvc`) content-address-caches compiled outputs by `(rustc -vV, target, flags, source hashes)` inside local development builds without writing outside `OUT_DIR` during packaged `cargo install` builds, while preserving byte-exact `.so`/`.dylib`/`.dll` outputs, `sim` fingerprints, and `cargo::warning=` forwarding.

Non-goals: changing any preload library's code or emitted bytes (which would move `sim` and `heap_hash` fingerprints); adding third-party build-dependency crates to `crates/cargo-swole`; caching Darwin dylibs across untrusted host SDK/linker changes.

## Plan

Decided 2026-12-10 (maintainer, `/quest-plan`, [#291](https://github.com/kixel-ai/swole/issues/291)): ✅ import `#291` into `m0` alongside clippy fusion and target collapsing as a permanent local and CI build-CPU win (rejected: leaving `#291` untriaged as an open issue).

Implementation guidance:

- Scope persistent cross-worktree caching strictly to the reproducible `rust-lld`-linked targets (`x86_64-unknown-linux-gnu`, `aarch64-unknown-linux-gnu`, `x86_64-pc-windows-msvc`), skipping persistent caching on Darwin (where `build.rs` links with the host `cc`/`ld` and outputs depend on `SDKROOT`, `MACOSX_DEPLOYMENT_TARGET`, and host linker version; Darwin keeps the parallel builds alone).
- Ensure a published crates.io `cargo install cargo-swole` build never writes outside `OUT_DIR` (gate persistent caching to local workspace checkouts or an explicit cache directory env var, falling back cleanly to building directly into `OUT_DIR` when unwritable or unset). Key the cache on `rustc -vV`, `TARGET`, compiler args, and the exact bytes of all preload source inputs (using a zero-dependency hash in `build.rs` so no `[build-dependencies]` are added), writing via atomic rename so concurrent `cargo` builds across worktrees never observe partial files.
- Keep `cargo::warning=` behavior sound on cache hits (only cache warning-free outputs, or persist and replay warnings alongside the cached binary).
- Verify that every embedded preload binary (`preload.so`, `threads.so`, `heap.so`, `heap-threads.so`, `sim.so`, `test-preload.so` on Linux, plus the macOS `interpose.rs` / `test_interpose.rs` dylibs and Windows `inject.rs` DLL) is byte-for-byte identical before and after the change, that `sim` repeatability tests pass, and record cold vs warm `build.rs` wall time in the PR body.

## Waiting

- Maintainer: The parallel half landed (build.rs 2.4 to 4.0 s serial to 0.72 to 0.81 s). Is the persistent cross-worktree cache still worth building? Through the dev shell's mbx cargo shim, a fresh worktree's `cargo build -p cargo-swole --lib` already restores the build script's run from mbx's content-addressed cache (0.02 s in `--timings`), and CI's `check` job restores `target/` (OUT_DIR included) from `actions/cache`, so the cache would only help hosts that build without mbx, at the cost of a hashing, locking, and atomic-rename cache in a build script every consumer compiles.
  - Drop it (Recommended) - delete this quest and close [#291](https://github.com/kixel-ai/swole/issues/291) with the parallel half: mbx and CI's target cache already skip the rerun this would skip
  - Build it - keep the quest as written for hosts without mbx

## Closes

- [#291](https://github.com/kixel-ai/swole/issues/291)

## Related

- [Fuse clippy into test builds in justfile and CI](/quest/m0/ci-clippy-fusion.md) - companion `m0` CI/build speedup
- [Collapse cargo-swole test and wrapper binary targets](/quest/m0/ci-collapse-targets.md) - companion `m0` CI/build speedup
