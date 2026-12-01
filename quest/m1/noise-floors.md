# [M] Paired bench timing that byte-identical code never moves

## Goal

`swole bench <base>` reports no timing change between two byte-identical executables, and still flags a known slowdown, on a GitHub-hosted runner as well as a local host. A change inside what two timings of identical code differ by, such as the layout and process effects a paired interval within one run does not span, is never reported as moved. moq-dev/kodecs turns on its Nightly regression gate once this is verified. `swole quick <base>` already learns and reports its own floors ([README](/README.md#noise-floors)).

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
- Every flagged case was slower, none faster, and turning ASLR off flagged more cases. That points to a bias that stays fixed for each side, not random noise: something that differs between the base's process and the head's even when their bytes match. Candidates: the executable's path, which lands in `argv[0]`, `AT_EXECFN`, and the environment and so shifts the stack's alignment (the base runs from the compare's worktree, the head from `target/`); what each side's environment holds; and which side starts first. An A/A floor timed from a second process of the *same* executable at the *same* path, as planned, shares those and would not see such a bias. See Waiting.

### Implementation

1. Reproduce the witness and find its cause before choosing a fix. Swap the sides (time the head's executable from the base's path and the reverse) to tell a per-path bias from a per-role one, and say in the PR what moved it.
2. Fix the cause. If the change is in how each side launches, apply it the same way to `quick`'s and `sim`'s launches only where it changes nothing they promise: `sim`'s counts stay bit-exact under its existing padding and fingerprint.
3. Where noise still remains after the fix, add the A/A floors with the recommendations below, timing the A/A pair with the same launch differences a base and head have.
4. Prove it with a test that fails today. A fixture with byte-identical sides must report no change, and a fixture with an injected slowdown must report it.
5. Verify on a GitHub-hosted runner. swole is public and nothing waits on this run, so a `workflow_dispatch` job may use one. On kodecs `main`, compare byte-identical kodecs-rtmp executables (all 39 cases, no flags), then inject a known slowdown into one `chunk_interleaving` case (that case flagged, the rest not). Inject a slowdown no larger than one the run's own interval or floor says it can tell. Record the swole revision, both run URLs, the injected size, and each case's interval or floor in the PR. Then post the revision and the run URLs on kodecs's bench-nightly quest, so kodecs can update its swole pin.

Recommendations for the floors, if step 3 needs them:

- Reuse `crates/cargo-swole/src/noise.rs`: its store, groups, lock, series key, and verdict take any measure's repeated draws. `bench` records each A/A run's paired ratio's spread as a group of its own, and judges a change by the larger of its interval and the floor.
- Time the A/A pair with the existing `paired` machinery, once per benchmark with no floor yet and once more otherwise, for only the benchmarks that need it, as `quick` does.
- A GitHub-hosted runner starts with an empty `~/.cache/swole/noise`, and its CPU, and so its fingerprint, can differ between runs. A floor must hold on the run that learns it, not only on a host that kept one.
- Annotate `bench`'s table and `--report` as `quick`'s are.

## Waiting

- Maintainer: What should this quest commit to fixing, now that the kodecs witness shows a fixed bias rather than random noise? In moq-dev/kodecs, `swole bench` flagged 14 of 39 byte-identical kodecs-rtmp cases as slower (up to 8.9%) and none as faster, and 19 of 39 with ASLR off. The plan so far was an A/A floor: time the head against a second process of the same executable, and treat any change smaller than that spread as noise. That floor shares the path and environment the bias may come from, so it may not catch it.
  - Outcome first (Recommended) - commit to the Goal (identical code flags nothing, a known slowdown is flagged, verified on a hosted runner); find the bias's cause and fix it, then add A/A floors only for the noise left over. Fixes the bias instead of widening every verdict to hide it.
  - A/A floors as planned - keep the plan as it was; ships the designed mechanism, but may leave the bias, and the kodecs gate's false regressions, in place.
  - Floors timed across the two paths - learn the floor from the head's executable run from both sides' paths, so the floor includes the bias; flags nothing on identical code, but hides real changes up to the bias's size (8.9% here) behind it.

## Related

- [Host-isolated cores](/quest/m1/isolated-bench-cores.md) - a quieter core narrows the paired interval, but cannot remove a bias that stays fixed for each side.
