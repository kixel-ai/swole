# [XS] Try and announce swole

## Goal

The maintainer has tried `swole` from crates.io on a real workspace and announced it, now that `swole`, `swole-macros`, and `cargo-swole` are published.

## Plan

Decided 2026-12-10 (maintainer, `/quest-plan`): ✅ move from `m1` to `m2` so this maintainer action stops blocking `m1` closure and `m2` audits, and update its stale `0.1.2` release reference (rejected: keeping in `m1`; deleting).

The maintainer writes the announcement; agents leave copy as a stub. Notes on what to cover:

- What swole is: plain `#[bench]` functions measured two ways (`sim` for deterministic instruction/cycle counts and `bench` for paired wall-clock timing with basic hardware counters), plus `inspect` (Callgrind and `--native` PEBS/IBS line/assembly diffs).
- Install: `cargo install --locked cargo-swole`, and `cargo add --dev swole`; compatibility is governed by `SWOLE_PROTOCOL` (only breaking wire changes require upgrading both together).
- Valgrind 3.20 or later on `PATH` for `sim` and `inspect` (until SwoleSim replaces it).
- Prebuilt, attested binaries (`cargo binstall cargo-swole` or crabx) for glibc Linux and macOS (x86_64 and aarch64) and x86_64 Windows (shipped since `0.1.3`; `v0.2.0` release PR is [kixel-ai/swole#214](https://github.com/kixel-ai/swole/pull/214)).

## Waiting

- Maintainer (action): install `cargo-swole` from crates.io, run `swole sim` on a real workspace such as moq or rind, then write and post the announcement wherever you announce your projects (verify the install command and the README example still work from a clean machine first).
