# [S] Publish cargo-swole to nix.kixel.quest

## Goal

Publish `packages.${system}.default` (`cargo-swole`) for `x86_64-linux` and `aarch64-linux` to `https://nix.kixel.quest` (`public-ci`) via `.github/workflows/nix-cache.yml` on `main` pushes, daily schedule, and manual dispatch, verified post-merge on `main` by an idempotent second push and signed fresh-store substitution so downstream hosted CI jobs substitute `cargo-swole` instead of compiling it from source.

Non-goals: publishing the full `devShells.default` closure; adding a `cargo-swole-v*` tag ruleset for permanent `public-release` cache retention; publishing `aarch64-darwin` now (deferred until Darwin build cost justifies it); or coupling this work to any `nix.kixel.quest` backend migration.

## Plan

Decided 2026-12-17 (maintainer, `/quest-import`, [#381](https://github.com/kixel-ai/swole/issues/381)):

- ✅ Linux `x86_64` + `aarch64` on `main` + daily schedule + `workflow_dispatch` via `public-ci` (rejected: add `cargo-swole-v*` tag ruleset for permanent `public-release` tags, include `aarch64-darwin` now, close).

Implementation guidance:

- **Workflow path and permissions (`.github/workflows/nix-cache.yml`)**:
  - Use the exact path `.github/workflows/nix-cache.yml`, which the `nix.kixel.quest` Worker hardcodes in its OIDC claim check.
  - Model the workflow on `kixel-ai/quest`'s `.github/workflows/nix-cache.yml`:
    - Triggers: `push` (`branches: [main]`), daily `schedule` (`cron` at an off-peak UTC minute, keeping `public-ci`'s 30-day TTL / 7-day refresh active), and `workflow_dispatch`.
    - Concurrency: `group: nix-cache-${{ github.ref }}` with `cancel-in-progress: false` so an in-progress upload never leaves orphaned NARs.
    - Top-level `permissions: { contents: read }`; job-level `permissions: { contents: read, id-token: write }` on the `push` job with `if: github.ref == 'refs/heads/main'` (staying read-only on non-`main` refs).
    - Matrix: `runner: [ubuntu-latest, ubuntu-24.04-arm]` (`x86_64-linux` and `aarch64-linux`) with `fail-fast: false` and `timeout-minutes: 60`.
    - Pin every external action to a 40-char commit SHA with `# vX.Y.Z` comment (matching `actions/checkout` in `.github/workflows/check.yml` and reusing `./.github/actions/nix`) so `justfile`'s `yq`/`actionlint` checks pass.
- **Publish only `packages.${system}.default` (`cargo-swole`)**:
  - Build and push only `packages.${system}.default` (`cargo-swole` in `flake.nix:85-89`), not `devShells.default`.
  - Use `quest cache push` (shipped by `flake.nix`'s `packages.${system}.quest` / `devShells.default`): either add a minimal `quest.toml` with `[repo]\ncache = ["packages.default"]` (confirming `just check` / `taplo` / `quest check` pass cleanly) or build `.#default` into a rooted profile/out-link and pass its store path to `quest cache push <path>`.
  - Capture `quest cache push` output, verify it reports `^quest: pushed [0-9]+ paths to public-ci$`, and set `uploaded=true|false` so the heavier verification steps run whenever paths were uploaded, on `schedule`, or on `workflow_dispatch`.
  - Verification steps in the workflow:
    1. Run a second `quest cache push` and assert output matches ` 0 for public-ci to upload$` (idempotent closure publish + refresh check).
    2. Copy the built `.#default` package store path from `https://nix.kixel.quest` into a fresh temporary store (`$RUNNER_TEMP/fresh`) trusting only `nix.kixel.quest-2:VxG5pPqlpBKsAoH+pudaBvTehL5DRBbkMtblKZnK8qY=` so signed substitution is proven without allowing a local source build to mask a miss.
- **Verification and post-merge follow-through**:
  - Before merging, run `just check` (covering `actionlint`, `yq` action-SHA pinning, `taplo`, `nixfmt`, `quest check`) and locally verify `nix build --no-link --print-out-paths .#default` on Linux.
  - After merging to `main`, observe the live `nix-cache.yml` run on `main` across both `ubuntu-latest` (`x86_64-linux`) and `ubuntu-24.04-arm` (`aarch64-linux`) and confirm both the idempotent second push and signed fresh-store substitution succeed.
  - Note for downstreams: `public-ci` publishes `main` revisions going forward (it does not retroactively warm historical pins); downstream repos (`moq-dev/kodecs`, `moq-dev/moq`, `kixel-ai/rind`, `kixel-ai/rust2`) will substitute from `nix.kixel.quest` once their `flake.lock` bumps `swole` to a published `main` revision.

## Closes

- [#381](https://github.com/kixel-ai/swole/issues/381)
