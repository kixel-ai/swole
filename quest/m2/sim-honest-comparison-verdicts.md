# [S] Make sim comparison verdicts honest on one-sided spreads, scope changes, and throughput changes

## Goal

Eliminate three ways `swole sim <base>` currently compares incomparable measurements or misranks/mislabels uncertainty in Markdown tables, details, attribution, and `--report`/`--json`:

1. **One-sided sampled spread:** When one side is exact (`v`) and the other is sampled (`[least, most]`), treat the exact side as the degenerate interval `[v, v]` and reuse `metrics::overlap` consistently across table ranking, detail rows, JSON verdicts, and `diagnose::sim_cause`—so an exact count inside the sampled spread is `Rank::Held` / `"within_spread"` (never falsely promoted as a move), while a real shift outside the spread (e.g. exact `1M` → `~10M (9.9M to 10.1M)`) stays `Rank::Moved` / `"beyond_spread"` with its regression cause. For `alloc_churn` (which has no spread interval of its own when sampled), emit `"verdict": "unresolved", "reason": "no_spread"` instead of omitting `"verdict"`.
2. **`self_timed` scope mismatch:** When `base.self_timed != head.self_timed`, rank the row under `Rank::OneSide`, append `, scope changed` in the Markdown table, update the caveat below the table so only both-sided `self_timed` benchmarks claim both counts span the whole call (with a dedicated note naming which side is `self_timed`), mark shared detail rows `unresolved`, suppress `diagnose::sim_cause` and function/site attribution, and emit `"verdict": "unresolved", "reason": "scope_changed"` on its `change` entries alongside `"scope_changed": { "base_self_timed": bool, "head_self_timed": bool }`.
3. **Declared throughput mismatch:** When both sides declare throughput and `base.throughput != head.throughput` (different amount or unit), rank the row under `Rank::OneSide`, append `, throughput changed` in the Markdown table, mark raw per-call detail rows `unresolved` while keeping same-unit normalized per-byte/per-item rows (`*/byte`, `*/item`) comparable, suppress `diagnose::sim_cause` and raw function/site attribution, and emit `"verdict": "unresolved", "reason": "throughput_changed"` on raw per-call `change` entries.

Non-goals: changing how two exact counts or two sampled spreads (`"within_spread"` / `"beyond_spread"`) are compared when scopes and declared throughputs match, changing `sim` fingerprints or SwoleSim execution, or touching `cargo.rs`/`compare.rs` Cargo feature/resolver heuristics (frozen per `quest/README.md`).

## Plan

Decided 2026-12-28 (afk, /quest-afk):

- ✅ Treat an exact count `v` beside a sampled spread `[least, most]` as `[v, v]` under `metrics::overlap` across `compare.rs::table`, `metrics::verdict`, `metrics::held`, `metrics::changes`, and `diagnose::sim_cause` (dropping the `m.base.sampled == m.head.sampled` gate in `diagnose.rs:264-271` while keeping `m.head.least > m.base.most`), and emit `"verdict": "unresolved", "reason": "no_spread"` on sampled `alloc_churn` entries that have no interval of their own (rejected: marking every one-sided spread `Rank::OneSide` / `unresolved`, which would hide real 10× regressions when a PR spawns a worker thread; keeping `a_spread.zip(b_spread).is_none_or(...)`, which falsely promotes an exact count inside a sampled spread to `Rank::Moved`).
- ✅ Reuse `swole bench`'s `"verdict": "unresolved"` + `"reason"` convention for `"scope_changed"` and `"throughput_changed"` (plus `"no_spread"` for sampled `alloc_churn`), rank `scope_changed` and `throughput_changed` rows under `Rank::OneSide`, mark incomparable detail rows `"unresolved"` via `metrics::details`'s `paired` map, and suppress `diagnose::sim_cause` and `attribution::table`/`sites`/`report` for those rows (rejected: leaving raw `+300%` detail rows and function/site movers unlabeled below a `throughput changed` headline; failing the entire `sim <base>` run when one benchmark changes scope or throughput).
- ✅ Keep same-unit normalized throughput rows (`*/byte` or `*/item`) comparable when only the throughput amount changed (`bytes = 1024` → `bytes = 4096`), while marking raw per-call count entries (`instructions`, `estimated cycles`, heap counts, `alloc_churn`, raw `Counter` sums) `"verdict": "unresolved", "reason": "throughput_changed"`; and treat `None <-> Some` throughput additions/removals as normal comparisons (rejected: suppressing normalized per-byte comparisons too; flagging `None <-> Some` as `throughput_changed`).
- ✅ Keep `"base"` and `"head"` pure measure maps, keep top-level `"self_timed": true` strictly when every present side is `self_timed`, and when `base.self_timed != head.self_timed` omit the ambiguous top-level `"self_timed": true` and emit `"scope_changed": { "base_self_timed": bool, "head_self_timed": bool }` alongside `"verdict": "unresolved", "reason": "scope_changed"` on every `change` entry (rejected: keeping merged `"self_timed": true` when only one side is `self_timed`; mixing non-measure metadata into the `base`/`head` measure maps).
- ✅ Bump `sim` `SCHEMA_VERSION` from `3` to `4` (`crates/cargo-swole/src/metrics.rs:25`) and use a breaking conventional PR title (`feat(sim)!: ...`) because `change.<metric>` gains `"verdict"` on one-sided/sampled/mismatched comparisons and mismatched `self_timed` changes shape (rejected: keeping `schema_version: 3`).

Why this matters:

- In `crates/cargo-swole/src/compare.rs:1197-1220`, when one side is sampled (`threaded`) and the other is exact, `a_spread.zip(b_spread)` is `None`, so `is_none_or(...)` returns `true` and promotes the row to `Rank::Moved` even when the exact count sits inside the sampled spread. Meanwhile `crates/cargo-swole/src/metrics.rs:518-529` sets `"sampled": true` and omits `"verdict"`, `metrics::verdict` (`metrics.rs:719-731`) and `metrics::held` (`metrics.rs:743-746`) ignore one-sided spreads, and `diagnose::sim_cause` (`diagnose.rs:264-271`) refuses to diagnose even a 10× regression when one side is exact and the other is threaded.
- In `crates/cargo-swole/src/metrics.rs:451-484` and `crates/cargo-swole/src/compare.rs:154,1174-1230`, `base.self_timed != head.self_timed` compares a function-scoped call directly against a `self_timed` body that includes setup/teardown/timer overhead, prints a caveat falsely claiming both sides time themselves, runs `diagnose::sim_cause` and function attribution, and merges both into one `"self_timed": true` boolean.
- `Counts` (`crates/cargo-swole/src/lib.rs:1037`) already stores `pub throughput: BTreeMap<String, metrics::Throughput>`, yet neither `compare.rs` nor `metrics.rs` checks whether `base.throughput.get(name)` and `head.throughput.get(name)` disagree, so doubling a benchmark's input size (`bytes = 1024` → `bytes = 4096`) renders as a headline `+300%` regression with unlabeled raw `+300%` detail rows, `sim_cause`, and function/site blame.

Implementation steps:

1. **Compute comparison compatibility per benchmark (`crates/cargo-swole/src/metrics.rs`, `crates/cargo-swole/src/compare.rs`):**
   - Introduce `SimCompareGuard` (in `metrics.rs`) computed from `(base: &Counts, head: &Counts, name: &str)`:
     - `scope_changed: bool` = `base.self_timed.contains(name) != head.self_timed.contains(name)`
     - `throughput_changed: Option<(Throughput, Throughput)>` = `match (base.throughput.get(name), head.throughput.get(name)) { (Some(&b), Some(&h)) if b != h => Some((b, h)), _ => None }`
   - Helper `is_per_throughput_unit(name: &str, same_unit: bool) -> bool`: true when `same_unit` is true (both `Bytes` or both `Items`) and `name.ends_with("/byte") || name.ends_with("/item")`.
2. **Unify one-sided spread handling with `[v, v]` overlap (`crates/cargo-swole/src/metrics.rs`, `crates/cargo-swole/src/compare.rs`, `crates/cargo-swole/src/diagnose.rs`):**
   - In `compare.rs:1197`: replace `a_spread.zip(b_spread).is_none_or(|(a, b)| !metrics::overlap(b, a))` with `let b_range = b_spread.unwrap_or((b, b)); let a_range = a_spread.unwrap_or((a, a)); let shifted = a != b && !metrics::overlap(b_range, a_range);`.
   - In `metrics.rs:719-731` (`fn verdict`) and `metrics.rs:743-746` (`fn held`): whenever `base_spread.is_some() || head_spread.is_some()`, compare `base_spread.unwrap_or((base, base))` against `head_spread.unwrap_or((head, head))` via `overlap` so Markdown change cells print `(within spread)` / `(beyond spread)` and `held` treats one-sided overlaps as held.
   - In `diagnose.rs:264-271` (`pub fn sim_cause`): drop the `m.base.sampled == m.head.sampled` condition while keeping `m.head.least > m.base.most` (note `m.base.least == m.base.most == value` for exact sides, so only shifts strictly outside the spread get a regression cause), and update its doc comment accordingly.
3. **Update `metrics::changes` and `metrics::report` (`crates/cargo-swole/src/metrics.rs:425-540`):**
   - Bump `SCHEMA_VERSION` from `3` to `4` (`metrics.rs:25`).
   - Pass `(b_sampled: bool, h_sampled: bool)` (derived from `b.spread.is_some()` / `h.spread.is_some()` for normal measures and `(bs, hs)` from `heap::churn` for `alloc_churn`) and `guard: SimCompareGuard` into `changes`:
     - If `guard.scope_changed`: emit `"verdict": "unresolved", "reason": "scope_changed"` on every `change` entry (keeping `delta`, `ratio`, `unit`, and `sampled` as diagnostic data).
     - Else if `guard.throughput_changed.is_some()` and the measure is NOT a same-unit normalized per-byte/per-item measure: emit `"verdict": "unresolved", "reason": "throughput_changed"`.
     - Else if `b.spread.is_some() || h.spread.is_some()`: compare `b.spread.unwrap_or((b.value, b.value))` against `h.spread.unwrap_or((h.value, h.value))` via `overlap` and emit `"verdict": "within_spread"` or `"beyond_spread"` (with `"sampled": true`).
     - Else if `b_sampled || h_sampled` (`alloc_churn`, ratio of medians with no spread interval): emit `"verdict": "unresolved", "reason": "no_spread"` (with `"sampled": true`).
     - Else preserve exact comparison output cleanly.
   - In `metrics::report` (`metrics.rs:451-485`):
     - Suppress both `crate::diagnose::sim_cause(&before, &after)` and `crate::attribution::report(&mut entry, base, counts, name)` whenever `guard.scope_changed || guard.throughput_changed.is_some()`.
     - Keep `"self_timed": true` when every present side is `self_timed`; when `guard.scope_changed`, omit `"self_timed"` and emit `"scope_changed": { "base_self_timed": base_st, "head_self_timed": head_st }`.
4. **Update `compare.rs` headline table, caveats, details, and attribution (`crates/cargo-swole/src/compare.rs:147-171,1158-1240`):**
   - In `compare.rs::table`:
     - On `scope_changed`: rank `Rank::OneSide`, append `", scope changed"` to the change cell, suppress `cause` (`None`).
     - On `throughput_changed`: rank `Rank::OneSide`, append `", throughput changed"` to the change cell, suppress `cause` (`None`).
     - Otherwise use the `[v, v]` overlap logic above so one-sided overlaps rank `Rank::Held` (no `cause`) and one-sided shifts outside the spread rank `Rank::Moved` (with `sim_cause` if regressed).
     - `metrics::headline` (`metrics.rs:851-854`) already marks every `row.rank != Rank::Held` row in `order`, so `metrics::Pick` automatically includes `Rank::OneSide` rows in `metrics::details`.
   - In `compare.rs:152-170`:
     - Populate `caveats.self_timed` strictly with benchmarks that are `self_timed` on every side where they exist (matched both-`self_timed`, plus single-sided added/removed `self_timed`), and emit a dedicated scope-changed note below the table naming each scope-changed benchmark and which side is `self_timed`.
     - Build a `paired: BTreeMap<String, BTreeMap<String, metrics::Paired>>` override map passed to `metrics::details`: for `scope_changed`, mark every shared detail measure `Paired { change: "unresolved".to_owned(), held: false }`; for `throughput_changed`, mark every raw per-call shared detail measure `"unresolved"` while leaving same-unit normalized `*/byte` and `*/item` rows un-overridden so their real normalized changes print.
     - Filter `scope_changed` and `throughput_changed` benchmarks out of `pick.names()` when calling `attribution::table` and `attribution::sites` so function/site mover tables never blame a scope or workload-size change.
5. **Update docs and tests:**
   - Update `docs/reference.md`, `skills/swole/SKILL.md`, and `docs/agent-workflow.md` to document `sim` `schema_version: 4`, one-sided `[v, v]` spread comparison, and `"verdict": "unresolved"` reasons (`"scope_changed"`, `"throughput_changed"`, `"no_spread"`).
   - Unit tests in `crates/cargo-swole/src/compare.rs` / `compare/test.rs`, `crates/cargo-swole/src/metrics.rs`, and `crates/cargo-swole/src/diagnose.rs` covering:
     - One-sided spread inside `[lo, hi]` → `Rank::Held`, `"within_spread"`, `held = true`, no `sim_cause`; outside `[lo, hi]` (e.g. exact `1M` → `~10M (9.9M to 10.1M)`) → `Rank::Moved`, `"beyond_spread"`, `sim_cause` emitted.
     - Sampled `alloc_churn` (both one-sided and two-sided) → `"verdict": "unresolved", "reason": "no_spread"`.
     - `scope_changed` → `Rank::OneSide`, `", scope changed"`, accurate per-side caveat note (not claiming both sides are self-timed), detail rows marked `unresolved`, `sim_cause` and `attribution` suppressed, JSON `"scope_changed"` object and `"verdict": "unresolved", "reason": "scope_changed"`.
     - `throughput_changed` → `Rank::OneSide`, `", throughput changed"`, raw detail rows marked `unresolved`, same-unit `instructions/byte` preserved as a real change in both Markdown details and JSON `change`, `sim_cause` and `attribution` suppressed, and `None <-> Some` throughput addition staying normal.
   - Integration test(s) in `crates/cargo-swole/tests/integration/` exercising `sim <base>` with a throughput change (`bytes = 64` → `bytes = 256`) and a `self_timed` toggle.
   - Run `just ci` in `nix develop` and check downstream consumers (`moq`, `rind`, `kodecs`, `moq.pro`) for any scripts parsing `sim` `--report` `schema_version` or `self_timed`.

## Related

- [Make bench verdicts honest and guard per-call clock overhead](/quest/m2/bench-honest-verdicts-and-clock-overhead.md) - parallel `bench` verdict cleanup sharing the `"unresolved"` + `"reason"` convention
- [Try and announce swole](/quest/m2/announce-swole.md) - gated on this pre-announcement breaking change
