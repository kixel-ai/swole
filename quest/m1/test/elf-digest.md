# [S] Hash loaded ELF sections instead of debuginfo for swole test binary digests

## Goal

In `swole test` on native Linux, `digest()` hashes each test binary's loaded ELF image (entry point, program-header layout, and `SHF_ALLOC` sections excluding `.note.gnu.build-id`) rather than the entire raw file, so non-`ALLOC` debuginfo, symbol tables, `.comment`, and host/registry debug paths cannot bust local or cross-host `mbx-cache` test-batch keys. Whenever a test batch opens `/proc/self/exe` or `/proc/thread-self/exe` directly (for example `std::backtrace::Backtrace::force_capture()` symbolizing DWARF), `test/cache.rs` records the executable's full file hash as an observed input so DWARF-reading tests remain sound.

Non-goals: altering Cargo's rebuild graph, weakening `SHF_ALLOC` `line!()`/`file!()` invalidation in `.rodata`, or changing benchmark binary hashing (`sim`, `quick`, `bench`).

## Plan

Decided 2026-12-08 (maintainer, `/quest-plan`):

- ✅ Goal: hash the loaded ELF image instead of non-`ALLOC` debug/symbol sections in `swole test`, alongside fresh-first batch scheduling and fail-fast in [fail-fast](/quest/m1/test/fail-fast.md) (rejected: fresh-first/fail-fast only; loaded-ELF hashing only; drop).
- ✅ Self-reading soundness: intercept `/proc/self/exe` and `/proc/thread-self/exe` before `PSEUDO` in `crates/cargo-swole/src/test/cache.rs` and record the test binary's full file path (under `roots`) as an observed input whenever a batch opens them, matching how `std::env::current_exe()` is already keyed at `cache.rs:606` (rejected: leaving `/proc/self/exe` exempt in `PSEUDO` and risking stale passes for DWARF-reading tests).
- ✅ Milestone: place in `quest/m1/test/` so batch cache keys settle before epic wrap-up and consumer adoption (rejected: placing outside `quest/m1/test/`).

Implementation guidance:

- In `crates/cargo-swole/src/test.rs` (`digest`, lines 1934 to 1964), `object::File::parse` already parses the ELF to scan `SHF_ALLOC` sections for checkout-path pinning (`pinned`). Replace `blake3::hash(&bytes)` with a deterministic loaded-ELF hash over:
  - ELF architecture/class/endianness and entry point (`e_entry`),
  - Every `PT_LOAD`, `PT_INTERP`, `PT_DYNAMIC`, `PT_TLS`, `PT_GNU_STACK`, and `PT_GNU_RELRO` program header's metadata (type, flags, virtual address, memory size, file size),
  - Every `SHF_ALLOC` section's name, type, flags, virtual address, size, and contents (for `SHT_NOBITS` sections such as `.bss` / `.tbss`, hash the metadata and size with empty data), skipping `.note.gnu.build-id` (which linkers compute over the full output including `.debug_*`).
  - Fall back to hashing the whole file (or fail loudly if unparseable) only for non-ELF binaries; on native Linux, `digest` runs only on ELF binaries.
- Bump `SCHEMA` in `crates/cargo-swole/src/test/cache.rs:38` (to `swole-test-v2`) and bump `SCHEMA` in `crates/cargo-swole/src/test/packages.rs:32` so old full-file digest manifests never hand a whole-file `packages::Binary.digest` to a loaded-ELF batch lookup.
- In `crates/cargo-swole/src/test/cache.rs` (`classify`, lines 548 to 573), pass the batch's `executable` path into trace classification and match `/proc/self/exe` and `/proc/thread-self/exe` before `PSEUDO`: resolve them to the batch's `executable` under `self.roots` (recording it as a plain file input via `observe(&path, false)`, identical to a direct open of `std::env::current_exe()`). If `executable` lies outside `self.roots`, fail the batch cache recording cleanly as an uncacheable host path.
- Update `docs/reference.md` where `swole test`'s cache key is described.
- Cover with tests:
  - Two builds of the same test binary that differ only in debuginfo (for example `debug = true` vs `debug = "line-tables-only"`, or stripped non-`ALLOC` `.debug_*`/`.comment` sections) produce the exact same `digest()` and hit the test cache on the second run.
  - Modifying a `.text` or `.rodata` (`SHF_ALLOC`) byte (including a `line!()` shift or assertion change) changes `digest()` and misses the cache.
  - A test that opens `/proc/self/exe` records the full executable file as an observed input and misses the cache when non-`ALLOC` debug sections change.

## Related

- [Schedule freshly built test binaries first and default swole test to fail-fast](/quest/m1/test/fail-fast.md)
- [Default swole test to line-tables-only debuginfo and debugless build-overrides](/quest/m1/test/build-profile.md)
