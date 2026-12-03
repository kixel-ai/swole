# [M] Paired bench timing that byte-identical code never moves

## Goal

`swole bench <base>` reports no timing change between two byte-identical executables, and still flags a known slowdown, on a GitHub-hosted runner as well as a local host. moq-dev/kodecs turns on its Nightly regression gate once this is verified. `swole quick <base>` already learns and reports its own floors ([README](/README.md#noise-floors)).

## Plan

Decided 2026-11-25 (maintainer, `/quest-plan` in kixel-ai/rust2):

- ✅ Defer to m1 (rejected: including in m0; dropping). Needs multi-metric series history first and eliminates arbitrary acceptance thresholds once in place.

Decided 2026-11-29 (maintainer, [kixel-ai/swole#77](https://github.com/kixel-ai/swole/pull/77)):

- ✅ `quick`'s floors judge a change only against groups within `SCALE` of the pair's mean, on that mean (rejected: plain absolute spread; a scaled floor with the reviewer's fixes; `/quest-advise`).
- ✅ `bench`'s A/A floors are this quest, which joins the adaptive stopping of [kixel-ai/swole#73](https://github.com/kixel-ai/swole/pull/73) and the spread floor of [kixel-ai/swole#69](https://github.com/kixel-ai/swole/pull/69), both landed (rejected: landing them in #77).
- ✅ Floors stay out of `metrics.json`, and live in `--report` (rejected: a floor beside each headline sample).

Decided 2026-12-01 (maintainer, [moq-dev/kodecs#30](https://github.com/moq-dev/kodecs/pull/30), [decision](https://github.com/moq-dev/kodecs/pull/30#issuecomment-7318377260)):

- ✅ kodecs ships its Nightly benchmark comparison as a report only, and turns on its regression gate once this quest's fix is verified on a GitHub-hosted runner (rejected: gate now with wider intervals; report only, permanently). The kodecs side is its `quest/m1/bench-nightly.md`, added in that PR, which waits on this one.

### The kodecs witness

With swole pinned at `325c12c8` (the first crates.io publish, which already has `quick`'s floors from #77), a local `swole bench` comparison of byte-identical kodecs-rtmp executables flagged 14 of its 39 cases as slower, the largest estimated slowdown 8.9%. With ASLR disabled, 19 of 39 were still flagged. Reproduce with kodecs-rtmp's `chunk_interleaving` benchmark on moq-dev/kodecs `main`, for example `swole bench HEAD -- -p kodecs-rtmp --bench chunk_interleaving` from a clean kodecs checkout in its dev shell. Check that the two executables' bytes match before trusting a result.

The witness undercuts both the README and the floor design below:

- [Bench](/README.md#bench) says two processes of one build differ by "a few tenths of a percent". Here they differ by up to 8.9%. Correct that line once the cause is known.
- Every flagged case was slower, none faster, and turning ASLR off flagged more cases. That points to a bias that stays fixed for each side, not random noise: something that differs between the base's process and the head's even when their bytes match. Candidates: the executable's path, which lands in `argv[0]`, `AT_EXECFN`, and the environment and so shifts the stack's alignment (the base runs from the compare's worktree, the head from `target/`); what each side's environment holds; and which side starts first. An A/A floor timed from a second process of the *same* executable at the *same* path, as planned, shares those and would not see such a bias.

Decided 2026-12-01 (maintainer, /quest-run, [decision](https://github.com/kixel-ai/swole/pull/96#issuecomment-7324544121)): ✅ outcome first: commit to the Goal (byte-identical executables flag nothing, and a known slowdown is flagged, verified on a GitHub-hosted runner), find and fix the bias's cause, and add noise floors only for the noise that remains (rejected: noise floors as planned; noise floors measured across both paths).

Decided 2026-12-03 (maintainer, /quest-run, [decision](https://github.com/kixel-ai/swole/pull/96#issuecomment-7370674937)):

- ✅ `bench --report` adds the timing verdict alongside the raw interval, exercised on unchanged and slowed cases through the hosted kodecs Nightly reader (rejected: redefine the interval).
- ✅ Control the chance of any false timing flag across the whole 39-case suite: keep the zero-flag A/A check and inject a slowdown just above the resulting detection cutoff (rejected: per-case threshold allowing some false flags).

Decided 2026-12-03 (maintainer, /quest-run, [decision](https://github.com/kixel-ai/swole/pull/96#issuecomment-7381999106)), refining the cutoff the two decisions above reference:

- ✅ The detection cutoff is the smallest slowdown the verdict flags with stated power (80%) at the suite-wide false-flag rate, and the hosted check injects its slowdown at that cutoff, so the end-to-end verification isn't a coin flip (rejected: merge as is, where a slowdown just above the significance threshold is flagged only about half the time; `/quest-advice`).

Decided 2026-12-03 (maintainer, /quest-run, [decision](https://github.com/kixel-ai/swole/pull/159#issuecomment-7386178462)): ✅ replicate each comparison: time each benchmark across several fresh process pairs per side (around 4) in one sampling loop, so one bad process placement moves only a minority of pairs, and learn the A/A floors the same way (rejected: heavier-tailed floors; land as is; /quest-advice).

### Implementation

1. Reproduce the witness and find its cause before choosing a fix. Swap the sides (time the head's executable from the base's path and the reverse) to tell a per-path bias from a per-role one, and say in the PR what moved it.
2. Fix the cause. If the change is in how each side launches, apply it the same way to `quick`'s and `sim`'s launches only where it changes nothing they promise: `sim`'s counts stay bit-exact under its existing padding and fingerprint.
3. Where noise still remains after the fix, add the A/A floors with the recommendations below. Each A/A pair launches both sides exactly as the fixed base and head launch (same path rules, environment, and start order), so the floor measures only the noise that remains and cannot absorb a per-path or per-role bias step 2 left behind.
4. Add the timing verdict (unchanged, faster, or slower) to `--report` beside each case's raw interval, which keeps its meaning. The verdict controls the chance of any false flag across every case a run compares, not per case, for example by splitting the interval's 5% significance across the cases compared (Bonferroni), so a 39-case suite of byte-identical executables flags nothing. Report each case's detection cutoff: the smallest slowdown that case's verdict flags with 80% power at that suite-wide rate, from its interval's width and any floor. A slowdown just past the significance threshold alone is flagged only about half the time.
5. Prove the verdict with tests that drive its cutoff and floor logic with synthetic paired ratios: identical sides across a full suite report no change, and a slowdown injected at the cutoff is flagged at the stated power. A timing fixture in the test suite would depend on host load and may never reproduce the witness's host-specific bias, so the end-to-end proof is step 6's hosted run.
6. Verify on a GitHub-hosted runner. swole is public and nothing waits on this run, so a `workflow_dispatch` job may use one. On kodecs `main`, compare byte-identical kodecs-rtmp executables (all 39 cases, no flags), then inject a slowdown at that case's reported detection cutoff (80% power) into one `chunk_interleaving` case (that case flagged, the rest not). Read both runs' verdicts through the kodecs Nightly reader, not swole's table. Record the swole revision, both run URLs, the injected size, and each case's interval, cutoff, and verdict in the PR. Then post the revision and the run URLs on kodecs's bench-nightly quest, so kodecs can update its swole pin.

Recommendations for the floors, if step 3 needs them:

- Derive the floor from the size of the deviations themselves: a quantile of |median paired ratio - 1| over freshly launched A/A process pairs, one deviation per pair. A spread of paired ratios within one pair of processes shares that pair's launch and layout, so it cannot see the noise the witness shows between processes; and a spread *between* deviations (what `noise.rs`'s `Group` records) reads a fixed offset as no noise at all.
- Reuse `crates/cargo-swole/src/noise.rs`'s store, lock, and series key, but not its `Group` spread, `SCALE` coverage, or `Floors::verdict`: those take the largest difference between draws and match by mean scale, which breaks for deviations near 0 that change sign, and set no false-flag rate. `bench` judges a change by the larger of its interval and the floor, at the suite-wide false-flag rate above.
- Launch each A/A pair with the existing `paired` machinery, as many pairs as the floor needs for a benchmark with no floor yet and one more otherwise, for only the benchmarks that need it, as `quick` does.
- A GitHub-hosted runner starts with an empty `~/.cache/swole/noise`, and its CPU, and so its fingerprint, can differ between runs. A floor must hold on the run that learns it, not only on a host that kept one.
- Annotate `bench`'s table and `--report` as `quick`'s are.

## Related

- [Host-isolated cores](/quest/m1/isolated-bench-cores.md) - a quieter core narrows the paired interval, but cannot remove a bias that stays fixed for each side.
