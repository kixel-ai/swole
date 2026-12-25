# [XS] Build queue candidates with Quest's queue-run action

## Goal

`.github/workflows/queue-build.yml` builds merge-queue candidates through a release-pinned `kixel-ai/quest/.github/actions/queue-run` composite action instead of hand-writing the ref check, checkout, `mbx setup --yes`, and `just ci` steps, while keeping its job name (`Check`), `runs-on`, `timeout-minutes`, `env.CARGO_INCREMENTAL`, and `if:` trust conditions unchanged apart from adding `!github.event.deleted`.

## Plan

Decided 2026-12-25 (`/quest-import` triage): ✅ track this as its own blocked `[XS]` quest, since the action is not yet merged or released (rejected: fixing immediately, blocked on the upstream release; folding it into [adopt-quest-mkflake](/quest/m2/adopt-quest-mkflake.md), which would block a ready quest that shares no files; closing, since sharing the ref guard and checkout across kixel-ai repositories is worthwhile).

- Replace all four `steps` of the `check` job with one `uses: kixel-ai/quest/.github/actions/queue-run@<40-hex> # vX.Y.Z`, the commit of a tagged Quest release, which `justfile`'s pinned-action check accepts. Never pin the test merge commit GitHub makes for [kixel-ai/quest#2583](https://github.com/kixel-ai/quest/pull/2583).
- At that pull request's head the action's defaults match today's steps, so it needs no inputs. Confirm at the release's commit that they still do: the case-sensitive `$GITHUB_REF` test against `refs/heads/quest-queue/main/candidate`, checkout with `persist-credentials: false`, `mbx setup --yes`, then `nix develop --command just ci`.
- Add `&& !github.event.deleted` to the job's `if:`, so deleting the candidate branch takes no runner. Keep the other conditions, which must pass before the job takes a self-hosted runner.
- Keep `name: Check`: the `Quest land` ruleset requires `Queue / Check`.
- **Validation:** run `just ci` (`actionlint` and the pinned-action check). The merge queue runs `queue-build.yml` from `main`, so this pull request's own queue run does not execute the new pin. Say so in its `## Validation`, watch the first candidate run after it lands, and keep a revert ready.

## Waiting

- kixel-ai/quest: a tagged release containing .github/actions/queue-run (https://github.com/kixel-ai/quest/pull/2583); check `gh release list --repo kixel-ai/quest` and verify `.github/actions/queue-run/action.yml` at that tag

## Closes

- [#453](https://github.com/kixel-ai/swole/issues/453)
