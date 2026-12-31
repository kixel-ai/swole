# [M] Fix preload UB, data races, atfork safety, and live-table corruption

## Goal

Eliminate all undefined behavior, data races, torn-state `fork()` hazards, and open-addressing table corruption in `cargo-swole`'s `bench` and `test` preload libraries (`preload_bench.rs`, `interpose.rs`, `allocs.rs`, `lock.rs`, `preload_test.rs`, `test_shim.rs`), backed by property tests and multi-threaded stress proofs.

Non-goals: adding new preload features, changing `SWOLE_PROTOCOL`, or interposing new allocator families beyond fixing correctness in the shipped preloads.

## Plan

1. **Fix `heap::real()` data race and eager init (`crates/cargo-swole/preload_bench.rs`):**
   - In `heap::real()` (`preload_bench.rs:79-116`), return early after `compare_exchange(UNFOUND, FINDING, ...)` fails and `STATE.load(Acquire) == FOUND` instead of falling through and overwriting `*REAL.0.get()` concurrently while other threads hold `&'static Real` references.
   - Eagerly invoke `heap::real()` from `init()` (`preload_bench.rs:11-22`) so concurrent threads calling `posix_memalign`, `aligned_alloc`, `memalign`, `valloc`, or `pvalloc` never see `None` during `FINDING` and call `abort()`.
2. **Fix `heap::bootstrap()` integer overflow (`crates/cargo-swole/preload_bench.rs:124-137`):**
   - Replace unchecked `HEADER + size.div_ceil(HEADER) * HEADER` and `at + need > ARENA` (which wrap under `-Copt-level=3`) with checked arithmetic (`checked_add`, `checked_mul`, and compare-exchange or checked `at + need`) so a huge allocation before `STATE == FOUND` refuses cleanly instead of writing out-of-bounds of `BOOT`.
3. **Fix torn `Table` across `fork()` via full `prepare`/`parent`/`child` `atfork` handlers (`crates/cargo-swole/preload_bench.rs:16`, `interpose.rs:47`, `test_shim.rs:346`, `allocs.rs`, `lock.rs`):**
   - Register `prepare` (acquire `TABLE` lock), `parent` (release `TABLE` lock), and `child` (reset/unlock `TABLE` cleanly) with `__register_atfork` on Linux and `pthread_atfork` on macOS, covering both `allocs::TABLE` and `test_shim::TABLE`.
   - Ensure a multi-threaded parent forking mid-`grow()`/`insert()`/`remove()` never leaves the child with a partially mutated or rehashed table.
4. **Fix `allocs::Table::insert()` tombstone duplicate-key bug and `live` leak (`crates/cargo-swole/allocs.rs:124-143`):**
   - Continue probing past `REMOVED` slots until reaching either `EMPTY` or an existing matching `at` entry, recording the first `REMOVED` slot to reuse only if `at` is not already present later in the probe chain.
   - When overwriting an existing entry (`was == at`) belonging to the current generation (a block freed past the interposer and reused), subtract the overwritten block's size from `self.live` before adding the new block so `live`/`peak`/`retained` stay consistent.
5. **Fix `preload_test.rs`, `test_shim.rs`, and `interpose.rs` C-ABI safety bugs:**
   - `crates/cargo-swole/preload_test.rs:108-116`: check `buf.is_null() && len > 0` in `getentropy()` and return `-1` with `EFAULT` (matching `getrandom` and macOS `test_interpose.rs:135`).
   - `crates/cargo-swole/test_shim.rs:321-348`: synchronize lazy initialization of `TRACE` / `FD_VALUE` / `ID_VALUE` / `PRELOAD_VALUE` / `__register_atfork` with proper `Acquire`/`Release` once-state so concurrent `.init_array` threads cannot observe partially initialized globals.
   - `crates/cargo-swole/interpose.rs:62-68`: strip trailing NUL with `line.strip_suffix(b"\0").unwrap_or(line)` instead of `line.len().saturating_sub(1)`.
6. **Mechanical proofs & tests:**
   - Add a seeded property test over `allocs::Table` driving randomized `alloc`/`realloc`/`free`/`start`/`stop` plus bypassed-free address reuse against a reference `HashMap`, asserting zero duplicate keys and exact `live`/`peak`/`retained`.
   - Add multi-threaded startup stress tests exercising concurrent `malloc`/`posix_memalign`/`aligned_alloc` during `heap::real()` initialization, mid-mutation `Table::grow()`/`insert()` + `fork()` tests (closing the gap in `crates/cargo-swole/src/heap/test.rs:5-76`), a `malloc(usize::MAX)` bootstrap overflow test, and a `getentropy(NULL, 16)` `EFAULT` test.
   - Verify on Linux (`x86_64` and `aarch64` if available) and macOS (`interpose.rs`).

## Related

- [test-cache-and-sandbox-soundness](/quest/m2/test-cache-and-sandbox-soundness.md) - fixes `test_shim.rs` exec/shebang tracing and cache classification bugs
- [ci-preload-lints-schema-contracts-and-test-gates](/quest/m2/ci-preload-lints-schema-contracts-and-test-gates.md) - adds CI preload linting on macOS and aarch64

## Hosts

- linux
- macos
