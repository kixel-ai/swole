# [XS] Adopt Quest's reusable nix-cache-publish workflow

## Goal

Add a root `quest.toml` listing `packages.default` in `[repo] cache`, add the top-level `nixConfig` for `https://nix.kixel.quest` that `[repo] cache` requires to `flake.nix`, and replace `.github/workflows/nix-cache.yml`'s inline build-and-push job with a release-pinned call to `kixel-ai/quest/.github/workflows/nix-cache-publish.yml`, keeping the `nix-cache` workflow name, main-branch path scoping (updated for `quest.toml` and without `.github/actions/nix/**`), weekly refresh schedule, and non-cancelling concurrency, then confirm the first migrated run publishes and substitutes on both Linux architectures with `verify: true` once.

Non-goals: publishing `devShells.default` to `nix.kixel.quest` (rejected in [audit-cost](/quest/m3/audit-cost.md)), removing `packages.quest` from `flake.nix` (kept per [audit-code](/quest/m3/audit-code.md)), or migrating other workflows off `./.github/actions/nix` (owned by [adopt-quest-mkflake](/quest/m2/adopt-quest-mkflake.md)).

## Plan

Decided 2026-12-25 (`/quest-import` triage): ✅ track [#455](https://github.com/kixel-ai/swole/issues/455) as its own blocked `[XS]` quest in `m2`, since adopting `nix-cache-publish.yml` waits on deploying `packages/cache` with [kixel-ai/quest#2582](https://github.com/kixel-ai/quest/pull/2582) and cutting a `kixel-ai/quest` release carrying the reusable workflow (rejected: fixing immediately — blocked on upstream deploy and release; folding into [adopt-quest-mkflake](/quest/m2/adopt-quest-mkflake.md) — would block a ready quest; closing — deduplicating `nix-cache.yml` onto Quest's shared publisher across kixel-ai repositories is worthwhile).

- **Create root `quest.toml` and add `nixConfig` to `flake.nix`:**
  - Add `[repo]` with `cache = ["packages.default"]` in `quest.toml`, leaving all other `[repo]` keys at their defaults (`merge = "main"`, `stable = "stable"`, `auto_merge = true`) and adding no `[tests.*]` or `task_cache` entries.
  - Keep `cache` limited to `["packages.default"]` (do not add `devShells.default`).
  - Add a top-level `nixConfig` block to `flake.nix` (required by `quest check` whenever `quest.toml` declares `[repo] cache`):
    ```nix
    nixConfig = {
      extra-substituters = [ "https://nix.kixel.quest" ];
      extra-trusted-public-keys = [ "nix.kixel.quest-2:VxG5pPqlpBKsAoH+pudaBvTehL5DRBbkMtblKZnK8qY=" ];
    };
    ```
    Note that top-level `nixConfig` causes Nix to prompt flake users without `accept-flake-config = true` to trust `nix.kixel.quest` and its public key.
- **Switch `.github/workflows/nix-cache.yml` to `kixel-ai/quest/.github/workflows/nix-cache-publish.yml`:**
  - Keep the file path `.github/workflows/nix-cache.yml` (the only caller path `packages/cache` accepts) and `name: nix-cache` (`.github/workflows/alert.yml` watches `nix-cache`).
  - Keep `on.push.branches: [main]`, `on.schedule` (`cron: "17 3 * * 0"`), `on.workflow_dispatch:`, `concurrency` (`group: nix-cache-${{ github.ref }}`, `cancel-in-progress: false`), and top-level `permissions: { contents: read }`.
  - Update `on.push.paths`: keep `"Cargo.toml"`, `"Cargo.lock"`, `"README.md"`, `"crates/**"`, `"flake.nix"`, `"flake.lock"`, `"rust-toolchain.toml"`, and `".github/workflows/nix-cache.yml"`, add `"quest.toml"`, and drop `".github/actions/nix/**"` if still present.
  - Replace the inline `push` job with a caller job (`publish`) gated by `if: github.ref == 'refs/heads/main'` with `permissions: { contents: read, id-token: write }` and `uses: kixel-ai/quest/.github/workflows/nix-cache-publish.yml@<40-hex> # vX.Y.Z`, pinned to the commit of a tagged `kixel-ai/quest` release carrying the workflow (matching `justfile`'s pinned-action check).
  - Omit `runners` and `submodules` so the workflow's defaults (`'["ubuntu-24.04", "ubuntu-24.04-arm"]'` and `"false"`) publish on both `x86_64-linux` and `aarch64-linux`.
  - Pass `with: verify: ${{ github.event_name != 'push' }}` so ordinary `main` pushes stay fast while manual `workflow_dispatch` and weekly scheduled runs verify fresh-store signed substitution from `nix.kixel.quest` on both architectures without needing a follow-up PR to disable `verify`.
- **Coordinate with [adopt-quest-mkflake](/quest/m2/adopt-quest-mkflake.md):**
  - Either quest can land first. Both touch `flake.nix` and `.github/workflows/nix-cache.yml`.
  - If `adopt-quest-mkflake` lands first, `nix-cache.yml` will already have dropped `.github/actions/nix/**`; add top-level `nixConfig` to the `mkFlake`-based `flake.nix` (which `setup-nix` also trusts), replace `nix-cache.yml`'s job, and add `"quest.toml"` to `paths`.
  - If this quest lands first, drop `".github/actions/nix/**"` from `nix-cache.yml`'s `paths` here and leave `.github/actions/nix/action.yml`, `check.yml`, `release.yml`, and [audit-code](/quest/m3/audit-code.md) for `adopt-quest-mkflake`; when `adopt-quest-mkflake` rewrites `flake.nix`, it must keep top-level `nixConfig` (which `quest check` enforces once `quest.toml` declares `[repo] cache`).
- **Validation:**
  - Run `just ci` (`actionlint`, the pinned-action check, `tombi format --offline --check`, `nixfmt --check flake.nix`, `quest check`, and tests).
  - Note in PR `## Validation` that `nix-cache.yml` runs only on `main` (not in the merge queue), so the PR's queue run does not execute `nix-cache-publish.yml`.
  - After landing, watch the `main` push run of `nix-cache` and trigger one manual dispatch (`gh workflow run nix-cache.yml --ref main`) so `verify: true` confirms publishing and fresh-store signed substitution on both `ubuntu-24.04` and `ubuntu-24.04-arm`, keeping a revert ready if `nix.kixel.quest` returns `403`.

## Waiting

- kixel-ai/quest: deploy `packages/cache` with [kixel-ai/quest#2582](https://github.com/kixel-ai/quest/pull/2582) so `nix.kixel.quest` accepts `kixel-ai/quest/.github/workflows/nix-cache-publish.yml`'s `job_workflow_ref` (pushes return 403 beforehand); confirm via the cache deploy status or a migrated public repository's green `nix-cache` run
- kixel-ai/quest: a tagged release newer than `v0.39.33` carrying `.github/workflows/nix-cache-publish.yml` ([kixel-ai/quest#2582](https://github.com/kixel-ai/quest/pull/2582)); check `gh release list --repo kixel-ai/quest` and verify `.github/workflows/nix-cache-publish.yml` at that tag's commit

## Closes

- [#455](https://github.com/kixel-ai/swole/issues/455)

## Related

- [adopt-quest-mkflake](/quest/m2/adopt-quest-mkflake.md) - also edits `flake.nix` and `.github/workflows/nix-cache.yml` and removes `.github/actions/nix`
- [queue-run-action](/quest/m2/queue-run-action.md) - also awaits a `kixel-ai/quest` release tag for a shared GitHub workflow/action
