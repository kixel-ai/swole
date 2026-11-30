# Commits

PRs into `main` land as squash commits, so the PR title becomes the commit subject.

Use conventional-commit subjects (`feat: ...`, `fix(harness): ...`, `chore: ...`, `docs: ...`).

# PRs

Keep the body short and structured, not narrated.
Have at least these sections:

- **Problem**: a summary of the problem and why this PR is needed.
- **Approach**: a summary of the approach taken to solve the problem.
- **Impact**: a bullet point for every public API change, including the harness's attribute, the command line, `metrics.json`, and what changes a count's fingerprint.
- **Alternatives**: any alternative approaches considered.
- **Follow-ups**: the quests it adds, and work for another repository's quest tree, named with that repository.

# Landing

A PR lands once `just ci` passes locally on the head it lands and its `quest review` rounds pass, since CI runs no checks on pull requests; queue the reviewed head with `quest merge --squash --land <reviewed head's full SHA> <pr>`.
The admin bypass of `main`'s rulesets is for emergencies.

# Releasing

A release is a PR that bumps `version` in the workspace's `Cargo.toml` and the exact `swole-macros` pin in `crates/swole/Cargo.toml` with it.
Once it lands, `.github/workflows/release.yml` runs on that push to `main` and publishes `swole-macros`, `swole`, and `cargo-swole` at that version to crates.io; a push that bumps nothing publishes nothing.
Every run skips what is already published, so to finish a failed release, dispatch a new run (`gh workflow run release.yml --ref main`) rather than re-running its failed jobs, which reuse the old run's list of crates to publish.
crates.io trusts only that workflow, in its `crates-io` environment, which only `main` may deploy to.
