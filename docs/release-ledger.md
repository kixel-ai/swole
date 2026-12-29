# Release ledger spike

*Historical spike record (2026-12-04, from when `sim` ran under Valgrind Callgrind with a local
result cache; SwoleSim has since replaced Valgrind and removed that cache). Verdict: drop the
standalone release-ledger subcommand.*

## Range and setup

The window is the final 20 first-parent PR landings from
[`847200d94989`](https://github.com/kixel-ai/rind/commit/847200d94989212b77bd77bdb36f91e75e8bcb28)
through [`rind-v0.4.0`](https://github.com/kixel-ai/rind/tree/rind-v0.4.0),
inclusive of the release and exclusive of the starting revision. Rind's queue
squashed these PRs, so `git rev-list --first-parent --merges` returns zero. The
previous same-crate tag, `rind-v0.3.2`, is 562 first-parent commits back from
`rind-v0.4.0`.

The local comparison selects three AES-128-GCM seal rows in
`rind-bench/benches/aes_gcm.rs`: Rind's 32 B and 16 KiB rows and aws-lc-rs's
16 KiB row as a control. The window includes a change to the Zen 5 AES-GCM
dispatch at larger sizes. [Rind PR 1139](https://github.com/kixel-ai/rind/pull/1139)

## History-first

The prototype joined the exact first-parent SHAs against Rind's GitHub
Actions records, the source of the `kixel-metrics/metrics.json` samples Quest
ingests. It enumerated `bench.yml` runs created from the base commit through
December 4, 2026, and `queue.yml` merge-group runs during the window. It checked
all matching runs' artifact manifests and read the two available reports. This
measures source-artifact acquisition and attribution, with no builds or
Valgrind invocations. Quest's metrics UI presents histories by series, so
the prototype read the underlying artifacts for its release-wide SHA join.
It keyed each sample by its explicit `commit`, or by the workflow run's SHA
if the sample omitted it.
[Quest metrics ingestion](https://github.com/kixel-ai/quest/blob/main/docs/github-actions.md#post-ci-results)

| History measurement | Result |
| --- | ---: |
| End-to-end lookup, download, parse, and join | 14.9 s |
| Exact SHAs with a queue run | 21 / 21 |
| Exact SHAs with a queue metrics upload | 0 / 21 |
| Exact SHAs with a bench metrics upload | 2 / 21 |
| Exact SHAs with a bench upload covering the three selected rows | 1 / 21 |
| Adjacent PR edges attributable from history | 0 / 20 |

The base's dispatched report has 45 benchmarks and none of the selected rows.
The weekly run on the merge of Rind's swole upgrade has 1,694 benchmarks and
all three selected rows. The release tag has no matching report. A neighboring
observation or a PR head cannot fill that gap. The queue runs uploaded Cargo
timings or no artifact. [Base run](https://github.com/kixel-ai/rind/actions/runs/46041633097) ·
[Weekly run](https://github.com/kixel-ai/rind/actions/runs/46185734689) ·
[Release queue run](https://github.com/kixel-ai/rind/actions/runs/46205857531)

## Local walk

The cold preflight spent 57.2 s at the base before the current runner rejected
the historical harness. The timed walk used an isolated detached checkout, one
warm Cargo target directory, the release tag's bench shell, an AMD Ryzen 9
9950X, Valgrind 3.27.1 and the current runner from [`4960d7a4e95a`](https://github.com/kixel-ai/swole/commit/4960d7a4e95a52b5440764640c450841b0accc8a).
The harness dependency pointed to the same Swole tree as the runner at every
revision. The original Rind Git SHAs still identify the code changes. The
measurements describe the historical sources rebuilt under one toolchain and
harness.

Both strategies used these three benchmark IDs in `$names`.

```text
rind-bench/benches/aes_gcm.rs::aes128_gcm::rind[32B]
rind-bench/benches/aes_gcm.rs::aes128_gcm::rind[16KB]
rind-bench/benches/aes_gcm.rs::aes128_gcm::aws_lc_rs[16KB]
```

The walk ran the following command at each revision, with an empty local
result cache at the start and mbx enabled for compilation.

```sh
swole sim --jobs 1 --benchmarks "$names" --out "$metrics" --report "$report" -- -p rind-bench --bench aes_gcm
```

| Local measurement | Result |
| --- | ---: |
| Successful revisions, including the base | 21 / 21 |
| Total wall time summed over the 21 runner invocations | 195.0 s |
| Cargo-reported bench build time | 163.1 s |
| Median step after the base, runner / Cargo | 1.02 s / 0.43 s |
| Benchmark jobs reused / eligible | 45 / 63 (71%) |
| Revisions with all three rows reused / all three counted fresh | 15 / 6 |
| Release-tag rerun, reuse on / forced fresh | 1.17 s / 1.81 s |

The total excludes gate admission, shell setup, checkout, and the separate
endpoint runs. The cached and forced-fresh release-tag outputs agreed on all
three rows. The banner fingerprint was `x86_64-f8905a2111f8` throughout the
walk, distinct from the weekly artifact's `x86_64-9d154cd7ab99`. The 22.6 s
step on the bench-host configuration landing had three reuse hits and still
spent 21.3 s in Cargo. [Bench-host PR](https://github.com/kixel-ai/rind/pull/1103)

The following comparisons use the immediately preceding first-parent revision
as the base. The AES-GCM landing increased the benchmark executable's
`.text` from 2,707,038 to 2,784,734 B (+77,696 B, +2.87%). Its Rind 16 KiB
row rose from 37,064 to 37,070 instructions and from 81,784 to 81,790
estimated cycles. Callgrind exposed a Haswell-class CPU, so it could measure
the fallback but did not exercise the new Zen 5 AVX-512 path. All three rows
reported zero allocations throughout. [AES-GCM PR](https://github.com/kixel-ai/rind/pull/1139)

The 32 B row had unchanged instructions across the RSA proof and ChaCha20
landings while estimated cycles went 9,885 → 9,665 → 9,885. A ledger can
locate these shifts at their edges. It needs native or profile evidence
before calling them algorithmic wins or regressions. [RSA proof PR](https://github.com/kixel-ai/rind/pull/1143) ·
[ChaCha20 PR](https://github.com/kixel-ai/rind/pull/1144)

The local cache checks the whole benchmark executable, the libraries it loads,
its launch, and its observed inputs. A rebuild for one benchmark can
invalidate every row in its executable. Even a hit comes after Cargo and
benchmark discovery. The proposed shared sim cache could validate an exact
package candidate ahead of the build, recovering both build and Valgrind
time for already-measured inputs, including across fresh worktrees. A cache
miss still builds and measures, and sampled rows stay outside the shared
cache. The `swole test` cache applies to test results.
[Shared sim cache PR](https://github.com/kixel-ai/swole/pull/206) ·
[Test cache PR](https://github.com/kixel-ai/swole/pull/168)

## Paired native endpoints

`swole bench <base>` ran on the same Zen 5 host and the same three rows, with
the harness pin aligned in two scratch commits based on the window's endpoints.
It took 68.6 s including 52.3 s of Cargo builds. The host exposed tier L1 PMU
counters and IBS sampling. The paired ratio in the table is the median of
head/base sample ratios, with Swole's 95% confidence interval.

| AES-128-GCM seal | Paired time change (95% interval) | User instructions per call | User cycles per call |
| --- | ---: | ---: | ---: |
| Rind 16 KiB | −3.86% (−10.19% to −1.72%) | 7,666 → 7,612 | 4,137.6 → 3,042.1 |
| Rind 32 B | +2.06% (+0.95% to +4.98%) | 678 → 695 | 555.1 → 692.3 |
| aws-lc-rs 16 KiB | +0.14% (−0.45% to +0.66%) | 9,093 → 9,093 | 3,272.7 → 3,277.7 |

All three rows had zero allocations on both sides. The executable grew from
2,707,038 to 2,784,798 B (+77,760 B), matching the local walk's endpoint text
sizes. The older VAES update function dropped out of the 16 KiB endpoint
profile, consistent with the Zen 5 path change. The Haswell-class simulation
missed the large native cycle reduction, and the endpoint data leave the
32 B slowdown unattributed to any one PR.

## Comparing and attributing changes

- Walk the full first-parent sequence and join the actual landed SHA to its PR.
  A one-parent squash can contain a stack, or only the portion of a stack that
  landed. Charge the observed delta to the landing against its first parent
  and preserve direct pushes as commits. Separate staged effects and reversals
  when they appear on successive edges. A combination that only regresses once
  both parts land belongs to the edge where it manifests. A failed or
  unmeasured intermediate splits attribution even if both endpoints exist.
- Compare the same benchmark ID, quantity, unit, fingerprint, and observed
  input identity. A new, missing, or renamed row provides no numeric delta
  without a verified mapping and matching benchmark semantics. A filtered
  artifact leaves a coverage gap unless its selection proves the benchmark
  was absent. Keep sampled ranges and exact results distinct, preserve zeros
  and their absolute changes, and retain different fingerprints as separate
  series.
- Join endpoint `bench` as independent evidence of the net native change.
  Paired time and hardware counters cover the complete range together. The
  ledger must never allocate those deltas across PRs using simulated cycle
  shares. Report allocations from the measured mode, and count `.text` once
  per built executable. Swole's current full report carries `text_bytes`
  while the historical instruction upload has only the measures it published.

## Recommendation

Drop the standalone release-ledger subcommand for now. History was cheap to
read but yielded zero attributable PRs. The local walk covered every edge
for three narrow rows, with most of its time still in Cargo despite reuse.
The paired endpoints confirmed that simulation alone can miss a hardware
win. For release investigations with named rows, use paired native endpoints
and a targeted local walk, carrying missing or incomparable edges through to
the report.

Revisit a history-first view if a consumer starts retaining comparable
per-landing samples (`unified-report` was dropped in the 2026-12-10 feature
pruning plan). Any future ledger still needs coverage by landed SHA, identities
that survive toolchain and harness churn, and paired native evidence for the
net release result.
