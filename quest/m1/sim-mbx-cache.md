# [M] Cross-host exact sim result caching via mbx-cache

## Goal

Exact `swole sim` results (instruction and simulated cache/branch event counts, estimated cycles, and Callgrind per-function attribution and footprints) are shared across hosts over Tailscale via `mbx-cache` v1 using the same HTTP client as `swole test`, keyed by `binary_hash`, the `sim` environment fingerprint, and traced setup inputs, turning `swole sim <base>` base-side measurements and merge-queue reruns into 0-Valgrind hits.

## Plan

Decided 2026-11-28 (maintainer, `/quest-plan`):

- ✅ Keep local exact `sim` and single-threaded `quick` reuse in `m0` ([sim-result-reuse.md](/quest/m0/sim-result-reuse.md)), and add cross-host `mbx-cache` sharing for exact `sim` in `m1` reusing `swole test`'s `mbx-cache` v1 HTTP client so `m0` (`0.1.0` publish) is not delayed (rejected: shipping remote `mbx-cache` for `sim` directly in `m0`; keeping `sim` local-only).
- `swole quick` stays local-only because native perf counters depend on exact host CPU/PMU state and hardware interrupt variation.
- Keep threaded/sampled (`~`) `sim` benchmarks out of `mbx-cache` reads and writes, and honor `--no-cache` to bypass both lookup and upload.

Recommendations for the implementer:

- Reuse the shared `mbx-cache` v1 HTTP client built for [swole test caching](/quest/m1/test/mbx-cache.md) (`MBX_REMOTE_URL`, `MBX_REMOTE_TOKEN_FILE`, `MBX_REMOTE_NAMESPACE`, `MBX_HTTP_RETRIES`, `MBX_REMOTE_TRUST_WRITES`, failing soft on unreachable Tailscale peers).
- Store exact counts, all 13 simulated events, estimated cycles, Callgrind per-function attribution, and executed source-file/function footprints in the cached action result so remote hits satisfy `swole sim`, `swole sim <base>`, `--out`, `--report`, and footprint ordering without invoking Valgrind.
- Also index commit/package-level exact `sim` manifests by `(package source closure, lockfile, toolchain/devShell identity, effective encoded RUSTFLAGS, linker selection, profile, resolved feature set, sim fingerprint, per-benchmark env hash, and traced setup inputs including fixtures, directory memberships, and missing-path observations)` so `swole sim <base>` can resolve an already-measured `origin/main` `<base>` side with 0 builds and 0 Valgrind invocations without ever colliding across different build flags, features, or inputs.
- Verify end-to-end against an in-process mock `mbx-cache` v1 server: a cold run from worktree A uploads exact `sim` results and attribution; `swole sim <base>` from worktree B gets a 0-Valgrind hit on `<base>` matching a fresh run; changing `RUSTFLAGS`, linker, features, a traced setup fixture, or the `sim` fingerprint misses; threaded benchmarks and `--no-cache` runs neither read nor write remote entries.

## Required

- [Reuse verified local sim and quick results](/quest/m0/sim-result-reuse.md) - defines exact `sim` cache keys, local reuse, and input validation
- [Cross-host content-addressed test-result caching via mbx-cache](/quest/m1/test/mbx-cache.md) - provides the shared `mbx-cache` v1 HTTP client and manifest schema

## Related

- [Diff-scoped benchmark selection and Callgrind footprint ordering](/quest/m0/diff-selection.md) - consumes cached Callgrind footprints for ordering
