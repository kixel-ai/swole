# [S] Re-review PRs merged under quest v0.27.0-v0.29.0

## Goal

Re-review non-bot PRs merged in `kixel-ai/swole` while `quest` ran the flat `0/1/2`
risk-tier review policy (commit `556d816002` / `v0.27.0` through `v0.29.0`,
before `v0.30.0`'s 7-rung `(size + risk)` reviewer ladder from
https://github.com/kixel-ai/quest/pull/957), triage any real bugs still present
on `main`, and fix straightforward ones or file follow-up quests (linking the
originating PR under `## Plan` and recording `## Caused by` in every merged
fixing PR's body).

Under `quest` `v0.27.0`–`v0.29.0`, PRs were under-reviewed relative to the
`v0.30.0` ladder in four ways:

1. `low` PRs received zero local review (`passed with no local reviewer`)
   instead of Sol (`medium`/`high`/`xhigh`, or Sol + Opus on `L`/`XL`).
2. `XS` and `S` `medium` PRs ran `sol("low")` / `sol("medium")` instead of
   `sol("high")` / `sol("xhigh")`.
3. `M`, `L`, and `XL` `medium` PRs ran only 1 seat (Sol alone) instead of 2
   seats (Sol `xhigh` + Opus `medium`/`high`).
4. `XS`, `S`, and `M` `high` PRs ran Sol below `xhigh` (`low`/`medium`/`high`).

Non-goals: re-reviewing `moq-bot` pin bumps, pure `quest/` plan deletions, or
diffs already superseded or reverted on `main`.

## Plan

Decided 2026-11-27 (maintainer): file re-review quests across active Quest
repositories scoped by the `quest` versions used during the `0/1/2` window.

Repository window:

- `quest` versions observed in `kixel-ai/swole`: `v0.28.0` ([#9](https://github.com/kixel-ai/swole/pull/9)), `v0.28.1` ([#11](https://github.com/kixel-ai/swole/pull/11)), `v0.29.0` ([#24](https://github.com/kixel-ai/swole/pull/24)).
- Lower bound: `2026-11-25T07:34:04Z` (when `kixel-ai/quest#882` merged and hosts began adopting the flat policy; first repo bump was `v0.28.0` in #9).
- Upper bound: `2026-11-27T22:58:19Z`, when [#32](https://github.com/kixel-ai/swole/pull/32) (`chore: bump quest to v0.30.0`, commit `ce152bd`) merged.
- Volume in the window: 18 non-bot PRs ([#3](https://github.com/kixel-ai/swole/pull/3), #5-#8, #12, #14-#19, #21-#23, #25, #28, #30).
- Known `passed with no local reviewer` PRs include #28, #30.

Steps:

1. Enumerate every non-bot PR merged in `kixel-ai/swole` from
   the window's lower bound through its upper bound. Then also take every
   non-bot PR merged after it that shows a flat-policy review: a recorded
   outcome only the flat policy produces, such as `passed with no local
   reviewer`, or a review run under an in-scope pin (`556d816002` or
   `v0.27.0`–`v0.29.0`). A review record omits the Quest version, so a review
   from a stale dev shell shows only through its outcome; where neither the
   pin nor the outcome settles it, check the merged diff's coverage against
   its rung. Record every PR still open that carries such a review as a
   candidate, and check its merged diff when it lands, so none escapes by
   merging after the enumeration. Keep a PR on the audit list until recorded
   reviews verified to cover the merged diff satisfy every required seat and
   effort of its `v0.30.0` rung.
2. For each enumerated PR, apply `v0.30.0`'s risk rules to its merged diff
   (including the rule that any change adding or editing lines under `quest/`
   is at least `medium`, even if historically classified `low` before
   `v0.28.1`) to determine its target `v0.30.0` `(size, risk)` rung:
   - Rung 0 (`XS low`): Sol `medium` (or fallback Opus `medium`)
   - Rung 1 (`XS med`, `S low`): Sol `high` (or fallback Opus `medium`)
   - Rung 2 (`XS high`, `S med`, `M low`): Sol `xhigh` (or fallback Opus `high`)
   - Rung 3 (`S high`, `M med`, `L low`): Sol `xhigh` + Opus `medium`
   - Rung 4 (`M high`, `L med`, `XL low`): Sol `xhigh` + Opus `high`
   - Rung 5 (`L high`, `XL med`): Sol `xhigh` + Opus `high`
   - Rung 6 (`XL high`): Sol `xhigh` + Opus `xhigh`

   Inspect the PR's `quest review` commit statuses, `## Review` body record,
   and Kixel Quest review runs, using each run's recorded base and head to
   credit only runs that covered the merged diff (or an identical diff).
   Exclude only `moq-bot` pin bumps, pure `quest/` plan deletions (keep active
   quest/plan additions and edits), diffs already reverted or superseded on
   `main`, and any PR whose merged diff already has qualifying coverage at its
   target rung (from recorded runs or equivalent prior replays).
3. Schedule every PR retained by step 2 for the exact missing reviewer seat(s)
   and/or effort upgrade its `v0.30.0` rung requires (read-only against its
   merged diff). Use the following priority order solely to order the queue,
   never to drop a retained PR or lower its required effort:
   - First: under-effort `high`-risk PRs (`XS`/`S`/`M` `high` needing Sol `xhigh`, or any missing second seat).
   - Second: zero-review (`passed with no local reviewer`) PRs.
   - Third: under-effort `XS`/`S` `medium` PRs.
   - Fourth: single-seat `M`/`L`/`XL` `medium` and `L`/`XL` `low` PRs missing their second seat or Sol `xhigh`.
4. Verify every reported `high` or `medium` finding against current `main`,
   drop false positives and already-fixed issues, and either fix small clear
   bugs directly (with tests) or file follow-up quests in `quest/` citing the
   originating PR under `## Plan`. Put `## Caused by` in the body of every
   merged PR that lands a fix (both direct fixes and fixes for follow-up
   quests), where Quest's breakage tracker reads it.
