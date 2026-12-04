# [M] Add swole doctor and structured degraded-host hints

## Goal

A read-only `swole doctor` subcommand (text by default, plus `--json`) reports every optional benchmarking and testing capability this host supports, what each missing opt-in unlocks, and the exact remediation command to enable it; and `sim`, `quick`, and `bench` emit concise inline `hint:` lines plus a structured `capabilities` object in `--report` whenever a run runs degraded so agents can diagnose and fix host setup directly.

## Plan

Decided 2026-12-03 (maintainer, `/quest-plan`): ✅ ship read-only `swole doctor` with both text and `--json` output, plus inline stderr hints and structured `capabilities` / `environment_hints` in `--report` (rejected: text-only `swole doctor` without `--json` or `--report` capabilities; auto-mutating host sysctls or mounts).

Implementation guidance:

- Reuse the exact probes the runner trusts (`perf::Host::probe`, `offcpu::Tracing::probe`, `cores.rs` cpufreq/isolation checks, Valgrind version + hidden CPU features, `objdump` lookup, `ulimit -s` stack check, `/tmp` exec/same-filesystem check, and `swole test` Landlock/io_uring sandbox readiness). Never duplicate probe logic, and never lease a core, write cpufreq, or build/run benchmarks.
- Distinguish four states clearly for each check: `available`, `denied` (fixable permission/sysctl), `unsupported` (hardware/OS lacks it), and `indeterminate`, and name the exact executable being probed (flagging when `cargo swole` lacks a standalone `swole` wrapper's `CAP_PERFMON`).
- Include exact remediation commands (`sudo sysctl`, `sudo setcap`, NixOS `security.wrappers`, `mount`/`fstab` for `tracefs`, `tmpfiles.d` for `cpufreq`, kernel `isolcpus=`).
- Exit 0 on missing optional capabilities (non-zero only if a probe itself errors unexpectedly).
- Reuse whole-core `isolcpus` eligibility from [isolated-bench-cores](/quest/m1/isolated-bench-cores.md) once [kixel-ai/swole#124](https://github.com/kixel-ai/swole/pull/124) merges.
- In `sim`, `quick`, and `bench`, emit a single concise `hint:` line on stderr pointing to `swole doctor` when capabilities are degraded, and include structured `capabilities` (additive, `schema_version: 1`) in `--report` JSON.

## Closes

- [#160](https://github.com/kixel-ai/swole/issues/160)

## Related

- [Host-isolated cores for bench](/quest/m1/isolated-bench-cores.md) - whole-core `isolcpus` check
- [Surface Valgrind-hidden CPU features and native-only rows](/quest/m1/agent-profiling/valgrind-cpu-features.md) - hidden CPU features check
