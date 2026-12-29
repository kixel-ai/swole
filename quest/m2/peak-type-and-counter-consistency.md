# [S] Split swole::Peak from Counter and enforce suite-wide counter consistency

## Goal

Eliminate two counter misuse bugs at the API and runner boundaries:

1. Split `swole::Peak` (`Peak::new`, `.in_ns()`, `.in_bytes()`, `.record(n)`) out of `swole::Counter` (`Counter::new`, `.in_ns()`, `.in_bytes()`, `.add(n)`), removing `Counter::max` so calling `.add(1)` inside a loop can never silently perform `fetch_max(1)`.
2. Enforce suite-wide counter declaration consistency across all benchmarks in `head` (and between matched benchmarks across `base` and `head`) in `swole sim` and `swole bench` before printing tables or writing `--report`/`--out`, failing closed whenever two benchmarks in `head`—or the same benchmark across `base` and `head`—record the same metric name with different aggregations (`sum` vs `max`) or different units (`count`, `ns`, `bytes`), while warning rather than failing on pre-existing conflicts wholly inside `base` so a fix PR can pass the merge gate.

Non-goals: changing the `swole recorded <sum|max> <unit> <value> <name> <bench>` wire format or bumping `SWOLE_PROTOCOL`, allowing multiple `static` declarations of the same counter name in a single process, or changing `metrics.json` series naming.

## Plan

Decided 2026-12-28 (afk, /quest-afk):

- ✅ Split `swole::Peak` with `.record(n)` from `swole::Counter` with `.add(n)` and remove `Counter::max` directly with no deprecation shim per `AGENTS.md`'s pre-announcement breaking-change rule (`Counter::max` shipped in `swole-v0.4.0`, so `0.4.0` callers break and all four downstreams—`moq`, `rind`, `kodecs`, and `moq.pro`—must be checked and updated before release) (rejected: keeping `Counter::max` with `.add(n)`; adding a deprecated alias).
- ✅ Back both `Counter` and `Peak` with a shared internal `Recorded` struct on the existing lock-free linked list (`HEAD`), removing the per-call `match self.aggregation` branch from the hot path while keeping the wire protocol unchanged (rejected: separate linked lists for `Counter` and `Peak`; keeping the runtime `match` on every call).
- ✅ Enforce suite-wide `(unit, aggregation)` consistency across all benchmarks in `head` unconditionally (both standalone and compare, both `sim` and `bench`) plus matched benchmarks across `base` and `head` (`recorded::compare`), while emitting a stderr warning instead of failing on pre-existing conflicts wholly inside `base` (so a PR fixing a conflict that already existed on `main` is never deadlocked in `swole sim <base>` / `swole bench <base>`), and also enforce aggregation agreement inside `recorded::series` so `--out` never writes a corrupt merged `metrics.json` series (rejected: failing on conflicts wholly inside `base`; checking only same-name benchmarks across base/head; checking only units inside `--out`).
- ✅ Keep single-process duplicate-static rejection in `crates/swole/src/recorded.rs` and improve its hint to tell authors to share one module-level `static` across benchmarks (preventing copy-paste drift between function-local statics that passes under separate-process `swole sim` but fails under single-process `cargo bench`) (rejected: relaxing in-process duplicate detection).

Why this matters:

- In `crates/swole/src/recorded.rs:61-167`, `Counter::new` and `Counter::max` share both the type `Counter` and the verb `.add(n)`. Calling `PEAK.add(1)` inside a loop looks like accumulating a per-call count whose peak is taken across calls, when it actually computes `fetch_max(1)` and silently reports `1`.
- In `crates/cargo-swole/src/recorded.rs:95-128`, `recorded::compare` checks only matching benchmark names between `base` and `head`, and `recorded::series` checks only `unit` conflicts (not `aggregation` conflicts) and only when `--out` is passed. Two different benchmarks in the same suite can declare `Counter::new("frames")` (sum, count) and `Peak::new("frames")` (max, count) — or conflicting units — and `swole sim`, `swole bench`, `--report`, and `--out` either silently accept them or merge sum and max readings into one `metrics.json` series.

Implementation steps:

1. **Split `swole::Peak` from `swole::Counter` (`crates/swole/src/recorded.rs`, `crates/swole/src/lib.rs`):**
   - Extract a private `struct Recorded` holding `name`, `value: AtomicU64`, `aggregation`, `unit`, `touched`, `claimed`, `next: AtomicPtr<Recorded>`, along with the existing `const fn make` validation (1–28 bytes `[a-z0-9_]`, reserved-name check) and lock-free `register` / `HEAD` traversal.
   - Define `pub struct Counter(Recorded);` with `pub const fn new(name: &'static str) -> Self`, `#[must_use] pub const fn in_ns(self) -> Self`, `#[must_use] pub const fn in_bytes(self) -> Self`, and `#[inline] pub fn add(&'static self, n: u64)` (directly performing `fetch_add` with overflow check—no aggregation branch).
   - Define `pub struct Peak(Recorded);` with `pub const fn new(name: &'static str) -> Self`, `#[must_use] pub const fn in_ns(self) -> Self`, `#[must_use] pub const fn in_bytes(self) -> Self`, and `#[inline] pub fn record(&'static self, n: u64)` (directly performing `fetch_max`—no aggregation branch).
   - Remove `Counter::max` and re-export `Peak` alongside `Counter` in `crates/swole/src/lib.rs`.
   - Keep `Misuse::Duplicate` rejecting two statics with the same name in one process (including a `Counter` and a `Peak` sharing a name), and clarify its message to recommend sharing one module-level `static` across benchmarks.
   - Update `crates/swole/benches/recorded.rs` and `crates/swole/src/recorded.rs` doctests/unit tests to use `Peak::new(...).record(...)`.
2. **Enforce suite-wide counter consistency (`crates/cargo-swole/src/recorded.rs`, `crates/cargo-swole/src/lib.rs`, `crates/cargo-swole/src/compare.rs`, `crates/cargo-swole/src/bench.rs`):**
   - Add `recorded::validate_suite(measures: &BTreeMap<String, Vec<Measure>>) -> Result<(), String>` that builds a map `metric_name -> (first_bench, unit, aggregation)` across every benchmark in a single side and fails closed on any unit or aggregation conflict, naming both benchmarks and their declared units/aggregations.
   - Call `recorded::validate_suite` on `head` unconditionally before rendering output or writing `--report`/`--out`:
     - Standalone `sim` (`crates/cargo-swole/src/lib.rs`, right after collecting `Counts`).
     - Comparison `sim <base>` (`crates/cargo-swole/src/compare.rs:147`): run `recorded::validate_suite(&after.details)?` and keep `recorded::compare(&before.details, &after.details)?` (matched benchmarks across `base` and `head`); if `recorded::validate_suite(&before.details)` returns `Err(err)`, print a stderr warning (`swole: warning: base commit has conflicting counter declarations ({err})`) instead of failing, so a PR fixing a pre-existing conflict in `base` can pass the merge gate.
     - Standalone and paired `bench` (`crates/cargo-swole/src/bench.rs:557`): same rule—fail on `validate_suite(&details[1])?` and `recorded::compare(&details[0], &details[1])?`, warn on stderr if `paired && validate_suite(&details[0]).is_err()`.
   - Also extend `recorded::series` (`crates/cargo-swole/src/recorded.rs:114`) so `File` writers check both `unit` and `aggregation` consistency and never silently merge `Sum` and `Max` into one `metrics.json` series (including when `bench --out` writes both `base` and `head` into one file).
   - Update `crates/cargo-swole/src/recorded.rs` error strings (`"its swole::Counter ..."` → distinguish `swole::Counter` vs `swole::Peak` using `aggregation`).
3. **Update docs and tests:**
   - Update `docs/reference.md`, `crates/swole/README.md`, `README.md`, and `skills/swole/SKILL.md` to document `swole::Counter` (`.add`) and `swole::Peak` (`.record`) and the suite-wide consistency rule.
   - Add unit tests in `crates/swole/src/recorded.rs` (`Peak::new`/`record`/`in_ns`/`in_bytes`, compile-fail reserved/invalid names on `Peak`, duplicate name between `Counter` and `Peak` in one process).
   - Add unit and integration tests in `crates/cargo-swole` triggering failure on: (a) two different benchmarks in standalone `sim` declaring the same name as `Counter` vs `Peak`, (b) two different benchmarks in standalone `sim` declaring different units, (c) `bench` standalone and paired runs with cross-benchmark conflicts in `head`, (d) matched benchmark across `base` → `head` changing aggregation or unit, and (e) a regression test verifying that a PR fixing a pre-existing cross-benchmark conflict in `base` PASSES `sim <base>` / `bench <base>` (warning on stderr rather than failing) while `recorded::series` still rejects merging `Sum` and `Max` into one `metrics.json`.
   - Mark the PR title breaking (`refactor(swole)!: ...`), note in the PR summary that `swole-v0.4.0` callers of `Counter::max` must migrate to `swole::Peak`, and check all four downstream consumers (`moq-dev/moq`, `kixel-ai/rind`, `moq-dev/kodecs`, and `moq-dev/moq.pro`) for any `Counter::max` usage before release.
   - Run `just ci` in `nix develop`.

## Related

- [Catch unpolled futures, dual throughput, and invalid counts at compile time](/quest/m2/bench-compile-time-guards.md) - sibling `crates/swole` API anti-misuse cleanup
- [Try and announce swole](/quest/m2/announce-swole.md) - gated on this pre-announcement breaking change
