# [S] Hash loaded ELF segments instead of debuginfo for swole test binary digests

## Goal

In `swole test` on native Linux, `digest()` hashes each test binary's loaded ELF image (architecture, entry point, program headers, and `PT_LOAD` segment bytes excluding any `.note.gnu.build-id` range) rather than the entire raw file, so non-loaded debuginfo, symbol tables, `.comment`, and host/registry debug paths cannot bust local or cross-host `mbx-cache` test-batch keys. Whenever a process performs a content open on `/proc/self/exe` or `/proc/thread-self/exe` (not a `readlink` probe like `std::env::current_exe()`), `test_shim.rs` resolves the link in that process and `test/cache.rs` binds reads of the batch's own executable to a logical `self:exe` observation validated against the selected executable's full-file digest, so DWARF-reading tests remain sound without penalizing `current_exe()` callers.

Non-goals: altering Cargo's rebuild graph, weakening `PT_LOAD` `line!()`/`file!()` invalidation in `.rodata`, or changing benchmark binary hashing (`sim`, `quick`, `bench`).

## Plan

Decided 2026-12-08 (maintainer, `/quest-plan`):

- ✅ Goal: hash the loaded ELF image instead of non-loaded debug/symbol sections in `swole test`, alongside fresh-first batch scheduling and fail-fast in [fail-fast](/quest/m1/test/fail-fast.md) (rejected: fresh-first/fail-fast only; loaded-ELF hashing only; drop).
- ✅ Self-reading soundness: record the full executable file digest as an observed input whenever a batch performs a content open on `/proc/self/exe`, `/proc/thread-self/exe`, or its own binary path, while keeping `readlink` probes (`std::env::current_exe()`) debuginfo-immune (rejected: leaving `/proc/self/exe` content opens exempt in `PSEUDO` and risking stale passes for DWARF-reading tests).
- ✅ Milestone: place in `quest/m1/test/` so batch cache keys settle before epic wrap-up and consumer adoption (rejected: placing outside `quest/m1/test/`).

Implementation guidance:

- In `crates/cargo-swole/src/test.rs` (`digest`, lines 1934 to 1964), replace `blake3::hash(&bytes)` with a deterministic loaded-ELF hash over the loader's segments (so binaries stripped with `--strip-section-headers` are still hashed completely):
  - ELF class, endianness, machine/architecture, and entry point (`e_entry`),
  - Every `PT_LOAD`, `PT_INTERP`, `PT_DYNAMIC`, `PT_TLS`, `PT_GNU_STACK`, and `PT_GNU_RELRO` program header's metadata (`p_type`, `p_flags`, `p_vaddr`, `p_memsz`, `p_filesz`),
  - The file-backed bytes (`p_offset..p_offset + p_filesz`) of every `PT_LOAD` segment, normalizing (zeroing) the section-header-table fields in the mapped ELF header when a `PT_LOAD` segment covers file offset `0` (`e_shoff`, `e_shentsize`, `e_shnum`, `e_shstrndx`, which change whenever non-loaded sections are stripped or resized) and excluding only the byte range of `.note.gnu.build-id` when section headers are present and place it inside a `PT_LOAD` segment (since linkers compute build-id over the full output including `.debug_*`).
  - Fall back to whole-file `blake3::hash(&bytes)` if the file is not an ELF with `PT_LOAD` segments.
- Bump `SCHEMA` in `crates/cargo-swole/src/test/cache.rs:38` (to `swole-test-v2`) and bump `SCHEMA` in `crates/cargo-swole/src/test/packages.rs:32` one step past whatever version is on `main` (coordinating with [check](/quest/m1/test/check.md)'s `swole-test-pkg-v3` bump so whichever lands second bumps to `swole-test-pkg-v4`) so old full-file digest manifests never hand a whole-file `packages::Binary.digest` to a loaded-ELF batch lookup.
- In `crates/cargo-swole/test_shim.rs`:
  - Only on actual content opens (`open`, `open64`, `openat`, `openat64`, `fopen`, `fopen64`, and raw `SYS_open`/`SYS_openat`/`SYS_openat2`, NOT `readlink`/`readlinkat`/`stat` probes), if the normalized path is `/proc/self/exe` or `/proc/thread-self/exe`, resolve `/proc/self/exe` via `real!("readlink")` inside that process before emitting the `b'F'` trace record.
  - Because `readlink("/proc/self/exe")` (used by `std::env::current_exe()` and `assert_cmd::Command::cargo_bin`) is not a content open, it stays `/proc/self/exe` (ignored by `PSEUDO`) and never adds a full-binary dependency; and when a spawned child opens `/proc/self/exe`, the trace records the child's own resolved binary path rather than the parent test binary.
- In `crates/cargo-swole/src/test/cache.rs`:
  - Pass the batch's selected `executable` path into trace classification and cache lookup. Whenever a `b'F'` trace record resolves to the batch's own `executable` (whether reached via resolved `/proc/self/exe` or directly via an open of the binary's path), record a logical `self:exe` observation storing the full-file digest of that executable rather than a literal `target/debug/deps/<old-hash>` path.
  - On batch lookup, validate `self:exe` against the **selected** executable's full-file digest (preventing stale hits when two retained build outputs share a loaded-ELF digest while differing in debuginfo). During pre-build `packages::replay` (when the selected executable is not built/available on disk), treat any cached batch containing a `self:exe` observation as a cache miss.
- Update `docs/reference.md` where `swole test`'s cache key is described.
- Cover with tests:
  - Two ELF test binaries with identical `PT_LOAD` code/data that differ only in non-loaded sections (verified with an actual debug-stripped binary, for example `strip --strip-debug` or `objcopy --strip-debug`, where `e_shoff`/`e_shnum`/`e_shstrndx` move) produce the same `digest()` and hit the test cache on the second run.
  - A test binary stripped with `--strip-section-headers` still hashes its `PT_LOAD` bytes and changes `digest()` when a same-size code edit changes `.text`.
  - Modifying a `.text` or `.rodata` byte (including a `line!()` shift or assertion change) changes `digest()` and misses the cache.
  - A test that calls `std::env::current_exe()` (`readlink("/proc/self/exe")`) without opening the binary still hits the cache when non-loaded debug sections change.
  - A test that performs a content open on `/proc/self/exe` (or opens its own binary) records `self:exe`, misses the cache when debug sections change even if an older binary remains on disk, and misses pre-build replay when the selected binary is absent.
  - A spawned child opening `/proc/self/exe` records the child's binary rather than the parent test binary.

## Related

- [Schedule freshly built test binaries first and default swole test to fail-fast](/quest/m1/test/fail-fast.md)
- [Default swole test to line-tables-only debuginfo and debugless build-overrides](/quest/m1/test/build-profile.md)
- [swole check: compile and lint using swole test's exact build without running tests](/quest/m1/test/check.md)
