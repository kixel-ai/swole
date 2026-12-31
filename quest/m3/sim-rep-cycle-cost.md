# [S] Cost REP string instructions by bytes/elements in simulated cycles

## Goal

Cost x86-64 `REP` string instructions by bytes/elements in `sim`'s `estimated cycles`—closing the ~32× base-cycle distortion on L1-resident `rep movsb` copies (which in `#582`'s Intel Arrow Lake `rind` `rustls_bulk[aes128-gcm/rind]` trace puts 5.26M of 8.83M `sim` instructions in `__memcpy_avx_unaligned_erms` and skews `estimated cycles`, hot functions, `swole inspect`, suite triage, and `compare`)—while keeping Callgrind's per-iteration `Ir` unchanged and bumping `profile::CYCLES` cleanly so `Fingerprint::label()` starts a new series without compatibility shims or config knobs.

Non-goals: replacing `estimated cycles` with an out-of-order core model (kept no-go in [docs/sim-cycle-model.md](/docs/sim-cycle-model.md)), changing Callgrind's per-iteration `Ir` definition, exposing the internal base-cycle accumulator as a new public measure, bumping `SWOLE_PROTOCOL`, or parameterizing `REP` cost by direction, alignment, or host microarchitecture.

## Plan

Decided 2026-12-31 (orchestrator, `/quest-import` for https://github.com/kixel-ai/swole/issues/582):

- ✅ Cost `REP` string instructions by bytes/elements in `estimated cycles` via a single additive non-negative base-cycle accumulator from `swolesim` to `cargo-swole`, while keeping Callgrind's per-iteration `Ir` unchanged and bumping `profile::CYCLES` cleanly with no compat shims or config knobs (rejected: closing #582 and only documenting the discrepancy, which leaves ERMS distortion in hot functions, top-50 suite triage, `inspect`, and `compare`; counting `Ir = 1` per `REP` instruction, which makes large L1-resident copies cost 1 cycle and breaks Callgrind's per-iteration `Ir` definition; keeping the old formula under a versioned name or parameterizing `REP` by direction, alignment, or host class — backward `DF=1` copies are rare in Rust/glibc and keeping the cost uniform avoids microarchitecture-specific branching).

Implementation steps:

1. **Tag `REP` operation kind in JIT and trace (`crates/swolesim/src/jit.rs`, `crates/swolesim/src/trace.rs`):**
   - Add a minimal `RepKind` enum (`Movs`, `Stos`, `Lods`, `Cmps`, `Scas`) to `Kind::Rep` (`trace.rs:23-30`) and `Record::Rep` (`trace.rs:144-150`, decoded in `decode_vector` at `trace.rs:221-246`).
   - Populate `RepKind` in `jit.rs:635-655` (alongside `is_string` at `jit.rs:1384-1408`) so `lods` and `scas` are distinguishable (today both map to `(Read, None)`). Update `observe.rs:352-359` pattern matches as needed.
2. **Track an additive non-negative base-cycle accumulator in `swolesim` (`crates/swolesim/src/sim.rs`, `crates/swolesim/src/dispatch/mod.rs`, `crates/swolesim/src/implementation.rs`):**
   - Extend `sim::Costs` (`sim.rs:65-79`) with one internal non-negative `u64` base-cycle accumulator alongside the 13 Callgrind events (`1` per non-`REP` instruction; for `REP`: `1` when `count == 0`, `20 + (count * size).div_ceil(32)` for `Movs`/`Stos`, `2 * count` for `Cmps`/`Scas`, and `count` for `Lods`). Keeping the accumulator strictly non-negative preserves block, function, caller, line, and instruction additivity and `inspect`'s `sum == total` conservation even for small `count` where `20 + bytes.div_ceil(32) > count`.
   - Replace the hard-coded `0..13` loops in `Costs::add` (`sim.rs:83`) and `Sim::pop` (`sim.rs:263`) with iteration over all slots (so caller inclusive base cycles are never silently dropped), and update `Sim::count`, `Sim::record`, `Sim::block_costs`, and `Walk::block` (`sim.rs:354-361, 380-428, 464-480`) to maintain the base-cycle accumulator through `Sim.costs`, `Sim.shadow.total`, `Sim.calls`, and `Sim.detail.events`.
   - Update `Dbt::dump` and `Dbt::detail` (`dispatch/mod.rs:644-740`, subtracting `runs` from both `IR` and the base-cycle slot on `Kind::Rep { .. }` at line 730 before adding `detail.events`) and the internal `swolesim`↔`cargo-swole` `Dump`/`Instr` wire types (`implementation.rs:393-415`; safe because `cargo-swole` pins `swolesim` with `=<version>`). Keep Callgrind's per-iteration `Ir` unchanged.
3. **Wire base cycles into `cargo-swole`, bump `inspect --json` schema version, and audit downstream consumers (`crates/cargo-swole/src/`):**
   - Update `profile::Costs` (`profile.rs:12-89`) to carry the internal base-cycle accumulator (without emitting it as a new public measure in `Costs::counts()`/`measures()`, so `SWOLE_PROTOCOL` stays unchanged), use it as the base term in `Costs::cycles()`, and update `profile::CYCLES` (`profile.rs:17`) to describe the `REP` byte/element term. That automatically updates `Fingerprint.simulation` and `Fingerprint::label()` (`fingerprint.rs:93, 144-164`) to isolate new `metrics.json` series and `sim` report series (so `sim` report keeps `schema_version: 4`, since its fingerprint distinguishes old and new formulas per `docs/reference.md:1673`).
   - Bump `sim` `inspect --json`'s `schema_version` from `1` to `2` in `crates/cargo-swole/src/inspect/json.rs:54-58` (since `inspect --json` carries no fingerprint and its emitted `cycles` field changes meaning), update its schema snapshot test, and update the schema-version table at `docs/reference.md:1668`.
   - Update `swolesim/mod.rs:484, 520-528, 577-609` to decode the expanded `Dump`/`Instr` arrays and keep `instructions()`'s `sum == *total` conservation check covering both the 13 Callgrind events and the base-cycle accumulator.
   - Audit `diagnose.rs`, `compare.rs` (`1348-1390, 1654`), `hot.rs` (`38-58`), `inspect.rs` (`644-1352`), `inspect/json.rs` (`66, 75`), and `lib.rs` (`1166-1186, 1256-1262`) for any implicit `cycles >= ir` assumption, since `estimated cycles < Ir` is now valid on `rep movsb`-heavy code.
4. **Update documentation (`docs/reference.md`, `docs/sim-cycle-model.md`, `skills/swole/SKILL.md`):**
   - Update `docs/reference.md:335-365` (`Simulated cycles`) to document the `REP` byte/element base-cycle cost in `estimated cycles` and note that `estimated cycles` may be lower than `Ir` on `REP`-heavy code.
   - Amend `docs/sim-cycle-model.md:1-20` to note that `REP` string costing changed separately under `#582`, while keeping the no-go verdict on replacing `estimated cycles` with an out-of-order core intact.
   - Update `skills/swole/SKILL.md:200` (and its mirror `crates/cargo-swole/SKILL.md:200`) to note `REP` string width/bytes alongside caches and branches as a cause when `cycles` moves at equal `Ir`.
5. **Verification:**
   - Add unit and property tests in `crates/swolesim/src/sim/test.rs` (`58-102, 164-184`) covering `count == 0`, forward and backward (`DF=1`) direction, early exit on `cmps`/`scas`, all five `RepKind` variants (`movs`/`stos`/`lods`/`cmps`/`scas`), `process`/`detail` conservation, and a call-edge test verifying that a caller's inclusive base cycles match its callee's (catching any missed slot in `Sim::pop`).
   - Update `crates/swolesim/src/jit/test.rs:43-76` and `crates/swolesim/src/trace/test.rs:83-135, 369-388` for `RepKind`.
   - Keep `crates/swolesim/src/test/oracle.rs:1389-1434` (`expected_rep_ir`) unchanged to prove `Ir` stays per-iteration.
   - Add a test in `crates/cargo-swole/src/fingerprint.rs` asserting that `profile::CYCLES` differs from the old KCachegrind-only formula string and moves `Fingerprint::label()` when plugged into `simulation`.
   - Run `just ci` in `nix develop`.

## Closes

- [#582](https://github.com/kixel-ai/swole/issues/582)

## Related

- [docs/sim-cycle-model.md](/docs/sim-cycle-model.md)
- [docs/reference.md](/docs/reference.md)
- [quest/m3/swolesim-aarch64/core.md](/quest/m3/swolesim-aarch64/core.md)
