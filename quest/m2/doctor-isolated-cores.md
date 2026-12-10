# [XS] Add the isolated-core check to swole doctor

## Goal

`swole doctor` and `bench`'s `capabilities` report whether the host isolates whole cores swole may time on (`isolcpus=`), as an `isolated_cores` check with the kernel boot parameter as its fix, reusing the whole-core eligibility [isolated-bench-cores](/quest/m1/isolated-bench-cores.md) adds rather than reading `/sys/devices/system/cpu/isolated` separately.

## Plan

Decided 2026-12-03 (maintainer, `/quest-plan`): ✅ ship read-only `swole doctor` with both text and `--json` output, plus inline stderr hints and structured `capabilities` / `environment_hints` in `--report` (rejected: text-only `swole doctor` without `--json` or `--report` capabilities; auto-mutating host sysctls or mounts).

Everything but this check shipped in the PR that rewrote this quest, which folded `environment_hints` into each check's `fix` pending the maintainer's pick there; follow `crates/cargo-swole/src/doctor.rs`'s other checks.

Decided 2026-12-10 (maintainer, `/quest-plan`): ✅ move this remaining `[XS]` check from `quest/m1/agent-profiling/doctor.md` to `m2` so `agent-profiling` can close in `m1` without waiting on an `isolcpus` host (while [isolated-bench-cores](/quest/m1/isolated-bench-cores.md) stays in `m1` while draft [kixel-ai/swole#124](https://github.com/kixel-ai/swole/pull/124) remains open) (rejected: keeping in `m1`).

## Required

- [Host-isolated cores for bench](/quest/m1/isolated-bench-cores.md) - whole-core `isolcpus` eligibility

## Closes

- [#160](https://github.com/kixel-ai/swole/issues/160)
