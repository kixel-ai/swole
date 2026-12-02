# [S] Label each side of a paired bench export with its own build fingerprint

## Goal

In a paired `swole bench <base>` run, base and head build fingerprints are computed independently from each side's own effective rustflags so `--out metrics.json` labels each side's exported `time`, allocation (`alloc_*`), and recorded counter series with that side's own build fingerprint, `--report` records optional `base_fingerprint` and `base_host` when they differ from head (keeping `SCHEMA_VERSION = 1`), and `bench`'s table notes `environment changed` as `sim`/`quick` comparisons do.

Non-goals: forbidding paired `bench` runs when base and head rustflags differ.

## Plan

Decided 2026-12-01 (maintainer, `/quest-import`, [kixel-ai/swole#114](https://github.com/kixel-ai/swole/issues/114)):

- ✅ Compute base and head build fingerprints independently and label each side's exported measurements with its own fingerprint (rejected: keeping head's single fingerprint on both sides).
- ✅ Also surface differing base/head build fingerprints in `--report` via additive `base_fingerprint`/`base_host` fields (keeping `SCHEMA_VERSION = 1`) and mark `environment changed` in `bench`'s table matching `compare.rs` (rejected: fixing `--out metrics.json` alone).

Culprit: [kixel-ai/swole#61](https://github.com/kixel-ai/swole/pull/61) (`crates/cargo-swole/src/bench.rs:210-215, 584-585, 635-636, 1536-1582` extracted rustflags only from `after` and passed one `host` label to `file()` for both sides).

- In `crates/cargo-swole/src/bench.rs`, capture `[base_rustflags, head_rustflags]` from `before` and `after` (falling back to the other side when one side has no jobs, such as when all selected benchmarks were added or removed) and compute `[base_host, head_host]` from `native.with_rustflags(...)`.
- Pass both labels to `file()` (`bench.rs:1536-1582`) so `samples[0]` (base) uses `base_host` for `time`/`own time`, `heap::fingerprint(base_host, false)`, and `recorded::series(allocs, base_host)`, and `samples[1]` (head) uses `head_host`, registering both sides' series in `units`. Update shared `bench --out` export test helpers so they accept multiple `time (...)` keys when base and head fingerprints differ and select the expected key per side.
- In `report()` (`bench.rs:1586-1637`), add optional top-level `base_fingerprint` and `base_host` when `base_host != head_host` (omitted when identical), and print `environment changed` in `bench`'s table when `base_host != head_host`.
- Add an integration test with a working-tree-only `.cargo/config.toml` adding `rustflags = ["--cfg", "audit_side"]` comparing `swole bench HEAD --out metrics.json --report report.json` against standalone runs of base and head, asserting base's `time` and `alloc_*` series match standalone base's fingerprint, head's match standalone head's fingerprint, and `--report` records `base_fingerprint`/`base_host`.

## Closes

- [#114](https://github.com/kixel-ai/swole/issues/114)
