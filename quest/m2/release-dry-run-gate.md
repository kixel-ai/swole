# [S] Gate release dry-run builds on untagged workspace versions

## Goal

Ordinary pushes to `main` update the `release-plz` PR without building all release targets when the workspace version is already tagged, while every version that could publish is still dry-run built first and cross-target breakage still surfaces early on a scheduled `main` run.

Non-goals: changing trusted publishing; detecting releases by PR title.

## Plan

Decided 2026-12-25 (maintainer, `/quest-import`): ✅ gate `.github/workflows/release.yml`'s multi-target `crabx-dry-run.yml` job so it skips only when all three workspace-version tags (`swole-v*`, `swole-macros-v*`, `cargo-swole-v*`) already exist, and add a scheduled dry run on `main`, narrowing [#127](https://github.com/kixel-ai/swole/pull/127)'s per-push dry-run choice (rejected: keeping per-push dry runs; tag-gating without a schedule).

Implementation guidance:

- In `.github/workflows/release.yml`:
  - Add a `schedule` trigger (daily or weekly cron on `main`) in its own concurrency group (e.g. `release-${{ github.event_name == 'schedule' && 'dry-run' || 'publish' }}`) so `check` (`crabx-dry-run.yml`) runs periodically without displacing a pending release push, catching cross-target breaks (such as the earlier glibc 2.28 `gettid` link failure) before a release PR merges, since `just release` replays older release commits touching `Cargo.toml`.
  - Add a lightweight first job (read-only permissions) that reads the workspace version from `Cargo.toml` and checks whether all three release tags (`swole-v<ver>`, `swole-macros-v<ver>`, `cargo-swole-v<ver>`) already exist.
  - Skip `check` (`crabx-dry-run.yml`) only on `push` when the gate job succeeded and confirmed all three tags exist for the current workspace version; fail closed so any missing tag, `workflow_dispatch`, `schedule`, or gate error runs `check`.
  - Update `release` (`Plz`) `needs` and `if` so it runs when `check` succeeded or was intentionally skipped by the gate, never when `check` failed or was cancelled, and never on `schedule` (the scheduled trigger runs `check` only).
  - Keep workflow permissions read-only everywhere except the existing `crates-io` protected environment job (`release`).
- Validate the workflow syntax and `if:` expressions across all trigger and job-outcome combinations (`push` tagged, `push` untagged, `push` with `check` failure, `workflow_dispatch`, `schedule`).

## Closes

- [#441](https://github.com/kixel-ai/swole/issues/441)
