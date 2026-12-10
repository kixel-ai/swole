# [S] Parallelize and cache cargo-swole/build.rs preload builds

## Goal

`crates/cargo-swole/build.rs` compiles its embedded `cdylib` preload libraries in parallel using `std::thread::scope` and content-address-caches compiled outputs by `(rustc -vV, target, flags, source hashes)` so unchanged worktrees reuse preloads without invoking `rustc`, while preserving byte-exact `.so`/`.dylib`/`.dll` outputs, `sim` fingerprints, and `cargo::warning=` forwarding.

Non-goals: changing any preload library's code or emitted bytes (which would move `sim` and `heap_hash` fingerprints); adding third-party build-dependency crates to `crates/cargo-swole`.

## Plan

Decided 2026-12-10 (maintainer, `/quest-plan`, [#291](https://github.com/kixel-ai/swole/issues/291)): ✅ import `#291` into `m0` alongside clippy fusion and target collapsing as a permanent local and CI build-CPU win (rejected: leaving `#291` untriaged as an open issue).

Implementation guidance:

- In `crates/cargo-swole/build.rs`, spawn the independent `rustc --crate-type=cdylib` builds (`test-preload.so` plus the 5 `LIBRARIES` on x86_64 Linux, or the two dylibs on macOS) concurrently via `std::thread::scope`, collecting stderr lines deterministically so `cargo::warning=` output remains reproducible and still fails `just clippy` / `just ci` on any preload warning.
- Add a lightweight content-addressed cache under a user cache directory (respecting `XDG_CACHE_HOME` / platform cache dir, falling back cleanly to building directly into `OUT_DIR` when unwritable or disabled) keyed on `rustc -vV`, `TARGET`, compiler args, and the exact bytes of all preload source inputs (using a zero-dependency hash in `build.rs` so no `[build-dependencies]` are added), writing via atomic rename so concurrent `cargo` builds across worktrees never observe partial files.
- Keep `cargo::warning=` behavior sound on cache hits (either only cache warning-free outputs, or persist and replay warnings alongside the cached binary).
- Verify that every embedded preload binary (`preload.so`, `threads.so`, `heap.so`, `heap-threads.so`, `sim.so`, `test-preload.so`) is byte-for-byte identical before and after the change, that `sim` repeatability tests pass, and record cold vs warm `build.rs` wall time in the PR body.

## Closes

- [#291](https://github.com/kixel-ai/swole/issues/291)

## Related

- [Fuse clippy into test builds in justfile and CI](/quest/m0/ci-clippy-fusion.md) - companion `m0` CI/build speedup
- [Collapse cargo-swole test and wrapper binary targets](/quest/m0/ci-collapse-targets.md) - companion `m0` CI/build speedup
