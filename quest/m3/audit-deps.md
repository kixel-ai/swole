# [M] Audit dependencies

## Goal

Direct dependencies across every ecosystem (Cargo manifests, flake inputs, toolchains, CI actions, pins) are current, healthy, and worth their weight. Check releases since the baseline below for useful features, used deprecations, and removable workarounds, flag archived or unmaintained upstreams, and drop dead weight; non-trivial upgrades are follow-ups. Record the cutoff date as the next baseline.

## Plan

- Baseline: 2026-12-22. Check releases published since then.
- Every run: `cargo deny check advisories` over `Cargo.lock` (RustSec advisories, unmaintained notices, and yanked crates), fixing or filing each hit. The offline `just check` policy covers licenses, bans, and sources, and deliberately skips the live advisory database.
- Out of scope: `rust-toolchain.toml`, pinned to moq's build toolchain on purpose; it moves with moq.
- Check first:
  - `actions/create-github-app-token` (`v3.5.0`, released 2026-12-18; inside the 7-day cooldown during the 2026-12-22 run).
  - `libc` (`0.2.192`), `inventory` (`0.3.27`), `mbx-cache-protocol` (`0.5.25`), and `tokio` (`1.55.0`, drops `parking_lot` from `full`) — all inside the 7-day cooldown during the 2026-12-22 run.
  - `addr2line` (`0.27.1` still pulls `object 0.40.0` beside `cargo-swole`'s `object 0.41.1`) and `enumflags2` via `landlock` (`0.7.12` still pulls `syn 2` beside `syn 3`).
  - `kixel-ai/crabx` `pipeline-v*` tags (ignored in Dependabot so release pins stay on deliberate tags).

## Role

- advice

## Scheduled

- 2026-12-29 - a week after the last run

## Required

- [m2](/quest/m2/README.md) - runs once per milestone
