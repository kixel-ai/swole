# [M] Pre-linked third-party libdeps_3p.so and single-threaded lld wrapper for swole test

## Goal

Add a native Linux ELF linker wrapper to `swole test` (default-on with `--no-dynamic-link` opt-out, shared with `swole check`) that passes `-Wl,--threads=1` when `lld` is active and caches pre-linked third-party `libdeps_3p-<hash>.so` shared libraries via `$ORIGIN` rpaths, while extending `swole test`'s loaded-ELF digest to hash every non-system `DT_NEEDED` `.so` so test cache verdicts stay sound across `.so` changes, leaving `Cargo.toml`, release builds, and `mbx` `.rlib` compile keys untouched.

Non-goals: editing workspace `Cargo.toml` crate types; rewriting workspace `.rlib`s to `dylib` via `RUSTC_WRAPPER` (which collides with `clippy-driver` and splits `mbx` `.rlib` caches); changing release builds or benchmark linking (`sim`, `bench`); or adding dynamic-link wrappers on macOS/Windows or `--cross` targets.

## Plan

Decided 2026-12-12 (maintainer, `/quest-import` + `/quest-plan`, [kixel-ai/swole#311](https://github.com/kixel-ai/swole/issues/311)):

- ✅ Goal: add a Linux ELF linker wrapper (`target.<triple>.linker`) to `swole test` (shared with `swole check`) that enables `-Wl,--threads=1` for `lld` and caches pre-linked third-party `libdeps_3p-<hash>.so` archives via `$ORIGIN` rpaths, hashing non-system `DT_NEEDED` `.so` segments into test cache digests, while leaving `Cargo.toml`, release builds, and `mbx` `.rlib` compile keys untouched (rejected: closing `#311` to wait for `vango`; `-Wl,--threads=1`-only wrapper without `libdeps_3p.so`; original `-C prefer-dynamic` / `RUSTC_WRAPPER` workspace-dylib proposal). This unfreezes `quest/m0/test/` for an immediate link-CPU win in `moq-dev/moq` while `vango test` (`kixel-ai/rust2` `m1`) matures; everything lives under `src/test/` and retires wholesale in [retire-swole-test](/quest/m2/retire-swole-test.md).
- ✅ Activation and CLI: default-on on native Linux ELF host builds with `--no-dynamic-link` opt-out, shared between `swole test` and `swole check` (rejected: opt-in `--dynamic-link`; default-on with no opt-out flag).

Implementation guidance:

- **Wrapper dispatch (`crates/cargo-swole/src/test/link.rs`)**:
  - Keep all implementation under `crates/cargo-swole/src/test/` (plus a thin argv[0] dispatch in `crates/cargo-swole/src/lib.rs`) so [retire-swole-test](/quest/m2/retire-swole-test.md) deletes it cleanly once `vango test` lands.
  - Because Cargo's `target.<triple>.linker` takes a single executable path rather than an argv array, expose the wrapper through a `swole-link` symlink pointing to `perf::helper()` and pass configuration (underlying linker, deps dir, workspace crate names, `lld` flag) via `SWOLE_LINK_*` environment variables. Strip `SWOLE_LINK_*` from captured test launch environments in `crates/cargo-swole/src/test.rs` alongside `CARGO_ENCODED_RUSTFLAGS`.
  - Enable on native Linux host ELF builds when `--no-dynamic-link` and `--cross` are unset, wrapping the resolved host linker (Cargo's configured `target.<triple>.linker` / `CARGO_TARGET_<TRIPLE>_LINKER`, or `cc` by default) rather than overriding Nix/system toolchains. Pass non-test links (`build_script_*`, proc-macro `.so`s, `cdylib`/`dylib` crates) straight through to the underlying linker without `libdeps_3p.so` rewriting.
- **Single-threaded `lld`**:
  - Inject `-Wl,--threads=1` inside the linker wrapper whenever the link targets `lld` (explicit `-fuse-ld=lld` or `rustc`'s default `rust-lld` on `x86_64-unknown-linux-gnu`, skipping linkers that reject `--threads=1` such as GNU `ld.bfd`). Keeping this flag inside the linker wrapper rather than `RUSTFLAGS` ensures `.rlib` `mbx` compile cache keys stay byte-identical to plain `cargo`.
- **Cached third-party `libdeps_3p-<hash>.so`**:
  - Expand `@response` files emitted by `rustc` and partition linked `.rlib` inputs into workspace crates vs third-party `.rlib`s.
  - Deterministically inspect each third-party `.rlib`'s archive members with `object` (already in `cargo-swole/Cargo.toml`) before grouping: keep any `.rlib` containing non-PIC native `.o` relocations (such as `R_X86_64_32` / `R_X86_64_32S` in `-sys` C/asm archives like `ring`, `openh264`, or `ffmpeg`) linked directly into the test binary so `cc -shared` never fails on non-PIC objects and there is no silent runtime fallback.
  - Key `libdeps_3p-<hash>.so` by BLAKE3 over the content hashes of the sorted eligible third-party `.rlib`s, underlying linker identity/version, and relevant link flags. Store it at `<target>/<profile>/deps/libdeps_3p-<hash>.so` using a per-hash `flock` and atomic temp-file rename so parallel test binary links build it once and reuse it safely.
  - Build with `<linker> -shared -Wl,--allow-shlib-undefined -Wl,--whole-archive <3p.rlib>... -Wl,--no-whole-archive` (plus `-Wl,--threads=1` when `lld` is active). Fail loudly if creating the shared library fails.
  - Rewrite the test binary link to replace those third-party `.rlib`s with `-L <deps_dir> -l deps_3p-<hash> -Wl,-rpath,$ORIGIN`. Using `$ORIGIN` avoids embedding any checkout path (preserving cross-checkout `mbx-cache` test verdict sharing), avoids `LD_LIBRARY_PATH` mutation, and works automatically under `sandbox.rs`'s existing read access to the executable's directory.
- **Test cache closure soundness and `swole check` parity**:
  - Extend `digest()` / `image_digest()` in `crates/cargo-swole/src/test.rs` to parse ELF `DT_NEEDED` and `DT_RUNPATH`/`DT_RPATH` (expanding `$ORIGIN`), recursively resolve every non-system shared library (outside `test/cache.rs`'s `SYSTEM` paths), hash each library's loaded ELF segments (`PT_LOAD` with section-table header fields zeroed and `.note.gnu.build-id` excluded) into the binary's digest, and scan its loaded bytes for checkout paths (`has_checkout`). Fail loudly if a non-system `DT_NEEDED` library cannot be resolved or read.
  - Include the dynamic-link setting (`--no-dynamic-link`) in `packages.rs` pre-build cache keys and in the `BuildConfig` shared with [swole check](/quest/m0/test/check.md) so `swole check` followed by `swole test` reuses both `target/` and `libdeps_3p-<hash>.so`.
  - Verify compatibility with `test_shim.rs` (`LD_PRELOAD`) and `sandbox.rs` (user/mount namespaces and Landlock).
- **Verification and measurements**:
  - Add integration tests covering: (1) negative control where only a dynamically loaded `.so` changes and the cached test verdict misses and reruns; (2) cross-checkout verdict sharing confirming `$ORIGIN`-linked binaries do not embed checkout paths (`has_checkout == false`); (3) `--no-dynamic-link` static fallback and `.rlib` compile-key preservation; and (4) deterministic exclusion of a non-PIC archive member from `libdeps_3p.so`.
  - Measure warm `edit-leaf`, `edit-hub`, and `test-edit` wall time (including loader startup), link CPU-seconds, and retired instructions on `swole` and `moq-dev/moq` before and after, recording the rerunnable benchmark script and numbers in the PR.

## Hosts

- linux - ELF linker wrapper, `libdeps_3p.so`, Landlock sandbox, and loaded-ELF cache digest integration require Linux

## Closes

- [#311](https://github.com/kixel-ai/swole/issues/311)

## Related

- [swole check: compile and lint using swole test's exact build without running tests](/quest/m0/test/check.md) - shares `BuildConfig` and `--no-dynamic-link` so `swole check` and `swole test` reuse the same links and `libdeps_3p.so`
- [Retire swole test and swole check once vango test reaches parity](/quest/m2/retire-swole-test.md) - deletes this linker wrapper along with `src/test/` once `vango test` lands
