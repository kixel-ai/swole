# [M] Build Linux and macOS preload cdylibs from Rattle + minimal C interpose glue

## Goal

Move all preload data structures and deterministic state machines (`crates/cargo-swole/{allocs,interpose,lock,pinned,preload_bench,preload_linux,preload_math,preload_test,test_interpose,test_shim}.rs`) into proven Rattle (`rattle/swole_preload_core`) compiled with `mir2llvm` `no-libc-malloc` `cdylib` mode plus thin audited C ELF (`LD_PRELOAD`) and Mach-O (`__DATA,__interpose`) symbol-interposition shims for `x86_64-unknown-linux-gnu`, `aarch64-unknown-linux-gnu`, `aarch64-apple-darwin`, and `x86_64-apple-darwin`, ready for `rattle/swole_cli` to embed via `include_bytes!`.

Non-goals: deleting the legacy Rust preload files, `crates/cargo-swole/build.rs`, or `just _lint-preloads` yet (those stay intact so Rust `cargo install --locked cargo-swole` and `.github/workflows/check.yml` remain green until [rattle-native-cli-macos-windows-and-release](/quest/m4/rattle-native-cli-macos-windows-and-release.md) retires Rust `cargo-swole` atomically); adding Windows DLL heap injection (explicit `VISION.md` anti-goal); relaxing `allocs.rs`'s `EINTR`/concurrent-`fork()`/reentrancy invariants or `test-preload.so`'s strict timeout/RNG/clock/sorted-`readdir` determinism guarantees.

## Plan

1. **Create `rattle/swole_preload_core` (`#![never_panics]`, `#![total]`, `specs/Allows.antt`):**
   - Port `allocs.rs` + `preload_math.rs` (open-addressed live-block hash table backed by anonymous `mmap`/`munmap` pages, peak/retained/total accounting, bootstrap-arena fallback bounds) with proven bounds and zero host-`malloc` calls.
   - Port `pinned.rs` (SplitMix64 deterministic RNG, monotonic virtual clock advancing deterministically without host wall-clock reads) and the pure state machines of `test_shim.rs` (heapsort for `readdir` entry ordering, ELF `PT_INTERP`/shebang inspection, path-trace framing).
2. **Minimal audited C symbol-interposition glue (Linux ELF + macOS Mach-O):**
   - Linux (`x86_64-unknown-linux-gnu`, `aarch64-unknown-linux-gnu`): thin C11 interposers calling `rattle/swole_preload_core` for `threads.so` (`pthread_create`/`thrd_create`), `heap-threads.so` (`malloc`/`calloc`/`free`/`realloc`/`reallocarray`/`posix_memalign`/`aligned_alloc`/`memalign`/`valloc`/`pvalloc` + `__register_atfork` + `dlsym(RTLD_NEXT)` bootstrap), and `test-preload.so` (clock/RNG/timeout/syscall/fs/`exec*`/`readdir` interposers).
   - macOS (`aarch64-apple-darwin` and `x86_64-apple-darwin`): thin C11 Mach-O `__DATA,__interpose` + `__DATA,__mod_init_func` glue calling `rattle/swole_preload_core` for `heap-threads.dylib` and `test-interpose.dylib`.
3. **Artifact staging for `rattle/swole_cli` (zero interim Rust breakage):**
   - Wire `snek` `cdylib` build + `include_bytes!` artifact staging for `rattle/swole_cli` (and `SKILL.md`), keeping `crates/cargo-swole/build.rs`, the 10 legacy Rust preload `.rs` files, and `just _lint-preloads` untouched until `rattle-native-cli-macos-windows-and-release.md` cuts over `cargo-swole` and `.github/workflows/check.yml` together.
4. **Verify:**
   - Run the full `allocs`, `bypass`, `preload/test.rs`, and `tests/integration/{bench,test}.rs` suites (including `EINTR`, concurrent `fork()`, recursive `dlsym` init, and `test-preload` determinism tests) against the new Rattle+C preload libraries on x86-64 Linux, ARM64 Linux, ARM64 macOS, and x86-64 macOS (Rosetta/cross-check); pass `snek prove --check` and `nix develop --command quest gate just ci`.

## Hosts

- linux
- x86_64 - build and verify Linux ELF preloads
- aarch64 - verify ARM64 Linux ELF preloads
- macos - build and verify Mach-O `__DATA,__interpose` dylibs (`aarch64-apple-darwin` and `x86_64-apple-darwin`)

## Waiting

- kixel-ai/rattle: `include_bytes!` landed in `library/core` ([kixel-ai/rattle#210](https://github.com/kixel-ai/rattle/pull/210) + `#30`) and pinned
- kixel-ai/snek: interposition `cdylib` builds (`no-libc-malloc`) and `include_bytes!` artifact staging ([kixel-ai/snek#941](https://github.com/kixel-ai/snek/issues/941)) landed and pinned

## Required

- [snek-workspace-bootstrap](/quest/m4/snek-workspace-bootstrap.md) - establishes `snek.toml`, `rattle/`, and CI proving gates
- [runner-and-harness-hot-path-cleanup](/quest/m3/runner-and-harness-hot-path-cleanup.md) - shards `heap-threads.so` off its single global spinlock in `allocs.rs`/`lock.rs` before porting
