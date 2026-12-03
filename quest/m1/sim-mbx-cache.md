# [M] Cross-host exact sim result caching via mbx-cache

## Goal

Exact `swole sim` results (instruction and simulated cache/branch event counts, estimated cycles, and Callgrind per-function attribution) are shared across hosts over Tailscale via `mbx-cache` v1 using the same HTTP client as `swole test`, keyed by `binary_hash`, the `sim` environment fingerprint, and traced setup inputs, turning `swole sim <base>` base-side measurements and merge-queue reruns into 0-Valgrind hits.

## Plan

Decided 2026-11-28 (maintainer, `/quest-plan`):

- ✅ Keep local exact `sim` and single-threaded `quick` reuse in `m0` (shipped: [Reuse](/README.md#reuse), `crates/cargo-swole/src/reuse.rs`, whose record's keyed parts and observations are what this uploads), and add cross-host `mbx-cache` sharing for exact `sim` in `m1` reusing `swole test`'s `mbx-cache` v1 HTTP client so `m0` (`0.1.0` publish) is not delayed (rejected: shipping remote `mbx-cache` for `sim` directly in `m0`; keeping `sim` local-only).
- `swole quick` stays local-only because native perf counters depend on exact host CPU/PMU state and hardware interrupt variation.
- Keep threaded/sampled (`~`) `sim` benchmarks out of `mbx-cache` reads and writes, and honor `--no-cache` to bypass both lookup and upload.

Recommendations for the implementer:

- Reuse the shared `mbx-cache` v1 HTTP client `swole test`'s cache built, `mbx::Remote` in `crates/cargo-swole/src/mbx.rs`, which reads mbx's own remote settings (`mbx settings get`, which folds in `MBX_REMOTE_URL`, `MBX_REMOTE_TOKEN_FILE`, `MBX_REMOTE_NAMESPACE`, `MBX_HTTP_RETRIES` and `MBX_REMOTE_TRUST_WRITES`), publishes only where `remote.trust_writes` is set, and fails soft on unreachable Tailscale peers; `crates/cargo-swole/tests/common/mbx.rs` is its in-process mock server.
- Store exact counts, all 13 simulated events, estimated cycles, and Callgrind per-function attribution in the cached action result so remote hits satisfy `swole sim`, `swole sim <base>`, `--out`, and `--report` without invoking Valgrind.
- Index commit/package-level exact `sim` candidate manifests in two stages (matching `mbx`'s manifest model so a fresh worktree can discover candidates before building or tracing):
  1. Pre-run primary manifest key (computable without building or tracing), modeled on `swole test`'s pre-build package manifests (`crates/cargo-swole/src/test/packages.rs`), whose request key and per-package source closures it can share: `blake3("swole-sim-pkg-v1" || package_source_closure || lockfile || toolchain_id || normalized_effective_rustflags || linker || profile || resolved_features || sim_host_fingerprint)`, normalizing the local workspace source path inside `--remap-path-prefix=<workspace>=<dest>` (while preserving destination and flag order) so different checkout paths share the same key.
  2. Candidate validation: fetch the candidate manifest entries from `mbx-cache`; each candidate records the benchmark's observed build/runtime environment variables by name and keyed digest (distinguishing unset from empty, never uploading raw environment values, with the verification key held only by authorized runners/clients) and traced setup inputs (workspace-relative and external regular fixture digests from [sim-external-file-contents](/quest/m1/sim-external-file-contents.md), canonical sorted directory memberships, and missing-path `ENOENT` observations). Validate those recorded observations against the current environment, workspace, and external fixtures locally, and reuse the concrete action result (with 0 builds and 0 Valgrind invocations) only on an exact match.
- Verify end-to-end against an in-process mock `mbx-cache` v1 server: a cold run from worktree A uploads exact `sim` results, attribution, and candidate manifests; `swole sim <base>` from a different checkout path (worktree B) gets a 0-build, 0-Valgrind hit on `<base>` matching a fresh run even for a benchmark that reads setup env vars and fixtures; changing `RUSTFLAGS`, linker, features, a traced setup env var or fixture (workspace or external), or the `sim` fingerprint misses; threaded benchmarks and `--no-cache` runs neither read nor write remote entries.

## Required

- [Include external regular setup file contents in exact sim series](/quest/m1/sim-external-file-contents.md) - defines external regular fixture digests that remote candidates must revalidate locally before serving an exact hit
