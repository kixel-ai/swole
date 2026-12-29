# [S] Parallelize lint, slim macOS CI Nix setup, and gate binaries workflow

## Goal

Cut local/CI lint, compile, and workflow overhead in `swole` itself by adding fast dev/test debug defaults to root `Cargo.toml`, narrowing `tokio` dev-dependency features, parallelizing independent checks in `just _lint`, eliminating double/bloated `nix develop` startup on macOS CI, and gating `.github/workflows/binaries.yml` so docs/quest-only pushes to `main` stop triggering unnecessary runs.

Non-goals: weakening any lint, test, or supply-chain gate in `just ci`; removing `rust-analyzer` or `rust-src` from developers' default `nix develop` shell; or changing published crate dependencies or release behavior.

## Plan

Verified wastes from live CI logs (`Queue` run `52420813044`, macOS `Check` run `52162432861`, `gh run list`) and configs:

- **Missing `[profile.dev]` debug defaults (`Cargo.toml`):** Root `Cargo.toml` has no `[profile.dev]` settings even though `swole test` explicitly sets `debug = "line-tables-only"`, `split-debuginfo = "packed"` (macOS), and `build-override.debug = false` for consumer repos (`crates/cargo-swole/src/cargo.rs`). Because `just test` runs plain `cargo test`, macOS CI (`28.38s` build with `[unoptimized + debuginfo]`), Windows CI, and local worktrees without `CARGO_PROFILE_DEV_DEBUG=0` emit full DWARF debuginfo for all dependencies and build scripts.
- **Over-broad `tokio` dev-dependency (`crates/cargo-swole/Cargo.toml:67`, `tests/integration/run.rs:5734`):** Pulls `features = ["full"]` even though `tests/integration/run/reactor.rs` only uses `rt`, `rt-multi-thread`, `net`, `time`, `sync`, and `io-util`.
- **Sequential `just _lint` (`justfile:10-29`):** Runs 10 independent linters strictly sequentially (~9.3s in Queue CI).
- **Double `nix develop` + unused tools on macOS CI (`.github/workflows/check.yml:54-55`, `flake.nix:74-82`):** `check.yml`'s `macos` job runs `nix develop --command just test` and `nix develop --command just doc` as two separate steps, burning **60s** entering `nix develop` (`19:51:18` → `19:52:18` in run `52162432861`) and fetching `cargo-shear`, `cargo-deny`, `cargo-semver-checks`, `release-plz`, `yq-go`, and `tombi`—none of which macOS `check.yml` executes.
- **Unfiltered `binaries.yml` triggers (`.github/workflows/binaries.yml:6-10`):** Triggers on every push to `main` with no `paths:` filter, firing `Binaries` + `Alert` workflow runs on pure `docs(quest)` commits.

Implementation plan:

1. **Fast dev/test profile & narrower `tokio`:**
   - Add `[profile.dev]` (`debug = "line-tables-only"`), `[profile.dev.build-override]` (`debug = false`), and `[profile.dev.package."*"]` (`debug = false`) to root `Cargo.toml` (keeping panic line numbers intact for workspace crates while slashing disk/link/dsymutil cost on dependencies).
   - Replace `tokio` `features = ["full"]` in `crates/cargo-swole/Cargo.toml` and `tests/integration/run.rs` with the minimal feature set (`["rt", "rt-multi-thread", "net", "time", "sync", "io-util"]`, verifying compilation).
2. **Parallelize `just _lint`:** Run the independent non-Cargo checks (`cargo fmt --all --check`, `cargo deny`, `actionlint`, file-sync `cmp`/`git ls-files`, `yq` action-pin check, `tombi`, `nixfmt`, `quest check`) concurrently with `cargo clippy --target x86_64-pc-windows-msvc` and `cargo shear` (capturing failures cleanly so every failure still prints and exits non-zero).
3. **Slim macOS `check.yml` Nix setup:** Combine `just test` and `just doc` into a single `nix develop` invocation in `.github/workflows/check.yml`, and expose a lightweight `devShells.ci` (or minimal macOS shell in `flake.nix` containing only the host Rust toolchain + `just`, without `release-plz`/`cargo-semver-checks`/`cargo-deny`/`cargo-shear`/`tombi`/`yq-go`/`rust-analyzer`/`rust-src`) for `check.yml`'s `macos` job while keeping `devShells.default` unchanged for developers and Linux `just ci`.
4. **Filter `binaries.yml`:** Add a `paths:` filter to `.github/workflows/binaries.yml`'s `push` trigger matching crate/packaging paths (`crates/**`, `Cargo.toml`, `Cargo.lock`, `README.md`, `.github/workflows/binaries.yml`), keeping `tags: ["v*", "*-v*"]`, `schedule`, and `workflow_dispatch` unchanged so releases and daily checks still run.
5. **Verify:** Run `just ci` (including `actionlint`, `nixfmt --check`, `tombi`, `quest check`) and confirm macOS/CI devShell evaluation succeeds cleanly.

## Related

- [Deduplicate integration test target dirs and cap inner test parallelism](/quest/m2/test-suite-target-reuse-and-pacing.md) - complementary CI test speedup
- [Try and announce swole](/quest/m2/announce-swole.md) - stays unblocked
