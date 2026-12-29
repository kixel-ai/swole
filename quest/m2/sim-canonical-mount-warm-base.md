# [M] Keep sim comparison bases warm with canonical-path mount namespaces

## Goal

`swole sim <base>` keeps `<base>`'s checkout and target directory warm across consecutive head edits—delivering the 1.28×–2.01× edit turnaround win and avoiding 2m+ cold base rebuilds measured in [docs/sim-compare-worktree.md](/docs/sim-compare-worktree.md)—while passing all six compile-time and runtime path-leak probes bit-identically by bind-mounting each side's checkout and target directory onto one fixed canonical mount path inside an unprivileged Linux user+mount namespace (falling back cleanly to the single-worktree path where unprivileged namespaces are unavailable).

Non-goals: adding new Cargo resolver/feature-unification heuristics in `cargo.rs`/`compare.rs`, dropping start-of-run working-tree snapshotting or ignored-file rules, or requiring root privileges.

## Plan

Decided 2026-12-29 (maintainer, `/quest-plan`): ✅ solve `#541`'s sole blocker (compile-time and runtime path drift across separate directories) with unprivileged Linux user+mount namespaces—already proven in `crates/cargo-swole/src/test/sandbox.rs`—so `swole sim <base>` keeps `<base>` warm without rebuilding it on every head edit (rejected: leaving `sim <base>` permanently rebuilding `<base>` in a single shared worktree).

1. **Prototype and prove zero path leakage first (Step-1 soundness gate):**
   - Add a lightweight single-threaded mount helper (reusing the `CLONE_NEWUSER | CLONE_NEWNS` + `uid_map`/`gid_map` + `MS_PRIVATE | MS_REC` + `MS_BIND` pattern from `crates/cargo-swole/src/test/sandbox.rs`, keeping the host network namespace so Cargo and `mbx` loopback caches continue working).
   - Mount each side's checkout at one fixed canonical path (e.g., `<cache>/mount/src`) and its own target directory at `<cache>/mount/target` (backed on the host by separate `<cache>/<repo>/base` + `<cache>/<repo>/base-target` and `<cache>/<repo>/head` + `<cache>/<repo>/head-target`, while honoring explicit `--target-dir` / `CARGO_TARGET_DIR` / `CARGO_BUILD_TARGET_DIR` / `build.target-dir`).
   - Preserve exact snapshot semantics: snapshot the working tree into `<cache>/<repo>/head` at start-of-run so the caller's index, untracked files, and ignored-file exclusions behave identically to the single-worktree path.
   - **Hard soundness gate:** verify byte-identical `swole sim HEAD --json` output across all six path-leak probes from `docs/sim-compare-worktree.md` (`env!("CARGO_MANIFEST_DIR")`, `env!("OUT_DIR")`, `build.rs` `cargo:rustc-env`, setup `current_dir()`, setup runtime `CARGO_MANIFEST_DIR`, and `build.rs` directory-name conditional) plus `swole` fixture, `moq-net` `varint`, and `rind-bench` `sha2`.
2. **Integrate warm-base canonical-mount execution in `compare` (`crates/cargo-swole/src/compare*`):**
   - Probe unprivileged user+mount namespace support once (or reuse `sandbox` namespace probing); when supported, run `<base>` and `<head>` builds, discovery, and SwoleSim launches through the canonical mount path with separate persistent base/head worktrees and target directories under `~/.cache/swole` (swept under the same 14-day retention and lock protocol).
   - Where unprivileged user+mount namespaces are denied (containers, restrictive AppArmor), fall back cleanly to the existing single-worktree compare path with no user config needed.
   - Ensure `mbx` remote/local compiler caches see consistent paths (checking `share_workspace_root` / `--remap-path-prefix` interaction so `mbx` hit rates stay high).
3. **Measure and validate:**
   - Record before/after `sim HEAD` edit-turnaround measurements on `moq` and `rind` in `docs/sim-compare-worktree.md` (superseding its no-go verdict for namespace-capable Linux hosts).
   - Add integration tests verifying zero-diff parity across all six path probes, repeated head edits not recompiling `<base>`, and clean fallback when namespaces are disabled/unavailable.
   - Run `just ci` in `nix develop`.

## Hosts

- linux
- x86_64

## Related

- [Add permanent path/ASLR repeatability tests and aarch64 Linux CI](/quest/m2/repeatability-perturbation-and-aarch64-ci.md) - provides the permanent six-probe path-leak suite
- [Split cargo.rs, compare.rs, and tests/integration/run.rs into focused submodules](/quest/m2/split-cargo-compare-and-run-tests.md) - decomposes `compare.rs` ahead of or alongside this change
