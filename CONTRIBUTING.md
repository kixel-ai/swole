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
- **Follow-ups**: file issues for out-of-scope work in the relevant repositories and link them here. If an open PR already owns the work, link it.

# Landing

A PR lands once `just ci` passes locally on the head it lands and its `quest review` rounds pass, since CI runs no checks on pull requests; queue the reviewed head with `quest merge --squash --land <reviewed head's full SHA> <pr>`.
The admin bypass of `main`'s rulesets is for emergencies.

# Releasing

release-plz owns the crates' versions and changelogs: after each push to `main` that touches a crate, `.github/workflows/release.yml` opens or updates a release PR that bumps the workspace's `version` and the exact `swole-macros` pin, and adds each crate's `CHANGELOG.md` entry.
It picks the bump from the commit titles (`feat:` and `fix:`, `!` for a breaking change, which a `0.x` crate takes as the next minor), so write them as conventional commits.
Never push a commit to a release PR's branch: release-plz closes a PR carrying one and opens a new one. Correct a changelog entry on `main` instead, in `.release-plz.toml`'s `[changelog]`.
The release PR lands through the merge queue like any PR, and publishes nothing before that (`release_always = false`).
Once it lands, the same workflow publishes `swole-macros`, `swole`, and `cargo-swole` at that version to crates.io and tags each `<crate>-v<version>`, without anyone dispatching it.
`just release` also tries every commit that changed `Cargo.toml` since the last tag, since a newer push replaces a pending run, and a release PR's own run can be the one replaced.
To finish a release whose run failed, dispatch the workflow (`gh workflow run release.yml --ref main`).
The release job publishes through crates.io trusted publishing, so no registry token is stored: crates.io trusts only `release.yml` in its `crates-io` environment, which only `main` may deploy to, and that environment also holds the GitHub App key (`APP_CLIENT_ID` and `APP_PRIVATE_KEY`) release-plz opens its PR with.
Trusted publishing cannot create a crate, so a new crate's first version is published by hand.
