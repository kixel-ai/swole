# [S] Add permanent path/ASLR repeatability tests and aarch64 Linux CI

## Goal

The six path-leak probes from `docs/sim-compare-worktree.md` plus ASLR (`setarch -R` vs. ASLR on), checkout-path-length, and environment-length/order perturbation tests run permanently in `just test`, and `.github/workflows/check.yml` runs native `aarch64-unknown-linux-gnu` tests on `ubuntu-24.04-arm` after pushes to `main` alongside `macos-15` and `windows-2025`.

Non-goals: adding self-hosted ARM64 PR runners (per CI policy, PRs run no CI), changing `sim` fingerprints, or adding `swole sim` on `aarch64` Linux.

## Plan

Decided 2026-12-29 (maintainer, `/quest-plan`): ✅ turn `docs/sim-compare-worktree.md`'s ad-hoc repeatability probes into permanent integration tests and close the complete lack of `aarch64-unknown-linux-gnu` CI coverage in `check.yml` (rejected: leaving repeatability probes only in an archived spike commit; leaving `aarch64` Linux untested in CI).

1. **Add permanent repeatability perturbation tests (`crates/cargo-swole/tests/integration/`):**
   - Port the six path-leak probes from `docs/sim-compare-worktree.md` (`env!("CARGO_MANIFEST_DIR")`, `env!("OUT_DIR")`, `build.rs` `cargo:rustc-env`, setup `current_dir()`, setup runtime `CARGO_MANIFEST_DIR`, and `build.rs` directory-name conditional) into a permanent integration test verifying `swole sim HEAD` produces zero diffs on identical sources across all six probes.
   - Add an x86-64 Linux integration test verifying exact `swole sim --json` parity (all 13 events, heap totals, `alloc_sites`, `functions`, `fingerprint`, and `env` hash) across:
     - ASLR on vs. `personality(ADDR_NO_RANDOMIZE)` (no external `setarch` binary required);
     - value-length changes (e.g., 16 KiB unrelated value bloat) and reordering under the **same** set of launch environment variable names (while adding a new unrelated variable name asserts that the `env` hash deliberately changes per `docs/reference.md:412-421,476-502`, matching `swolesim_series_follow_setup_inputs_wherever_the_build_is`);
     - comparing identical fixture binaries run from two directories of different path lengths (verifying SwoleSim's fixed `/tmp/swole-0000000000000000/<name>` pinning).
   - Reuse `common::fixture()` / `common::non_timing()` helpers so test wall time stays minimal.
2. **Add an `aarch64-unknown-linux-gnu` job to `.github/workflows/check.yml`:**
   - Add an `aarch64-linux` job on GitHub-hosted `ubuntu-24.04-arm` (guarded by `if: ${{ !inputs.kodecs }}`, mirroring `macos` and `windows`) that sets up Nix via `kixel-ai/quest/.github/actions/setup-nix`, restores/saves the Cargo cache keyed by runner OS/arch, and runs `nix develop .#ci --command just test-doc` (exercising `bench`, `list`, `doctor`, `test`, `check`, and `aarch64` preloads/PMU once landed).
   - Keep every action SHA-pinned with its tag comment so `just _lint-action-pins` and `actionlint` pass.
3. **Validate:**
   - Run `just ci` in `nix develop` (including `actionlint` and `_lint-action-pins`).

## Related

- [Enable bench heap allocation and thread-detection preloads on aarch64 Linux](/quest/m2/bench-aarch64-linux-preload.md) - gains continuous CI coverage from `check.yml`'s new `ubuntu-24.04-arm` job
- [Enable Linux hardware PMU counters in bench on aarch64 Linux](/quest/m2/bench-aarch64-linux-pmu.md) - gains continuous CI coverage on `ubuntu-24.04-arm`
- [Keep sim comparison bases warm with canonical-path mount namespaces](/quest/m2/sim-canonical-mount-warm-base.md) - uses the permanent six-probe path-leak suite as its soundness gate
