# [S] Scope benchmark target runner refusal to active build targets

## Goal

`swole sim`, `swole bench`, `swole inspect`, and `swole list` succeed on workspaces and hosts whose `.cargo/config.toml`, `~/.cargo/config.toml`, or environment defines target runners for unrelated cross targets (such as `wasm32-unknown-unknown`, `aarch64-unknown-linux-gnu`, or embedded targets), and refuse before building only when a runner applies to an active build target—naming the exact offending config key or environment variable and how to resolve it.

Non-goals: chaining arbitrary user target runners for benchmarks (Swole must remain the benchmark capture runner); changing `swole test` or `swole check`'s target-runner behavior.

## Plan

Decided 2026-12-26 (maintainer): ✅ when any runner is configured, ask Cargo for the active target triple(s) and `rustc` via existing `cargo::probe` and check `cargo::runner` only for those active target(s) instead of rejecting every `target.*.runner` or `CARGO_TARGET_*_RUNNER` entry globally (rejected: keeping the blanket refusal, which blocks any developer with a global wasm/embedded/cross runner in `~/.cargo/config.toml` or workspace `.cargo/config.toml`, or re-implementing Cargo's target selection by hand).

Implementation guidance:

- **Scope `configured_runner` to active build targets via `cargo::probe` (`crates/cargo-swole/src/cargo.rs`):**
  - Keep a zero-cost fast-path check in `configured_runner` (called from `cargo::build`) for whether *any* runner is configured across `env`, config files, or `--config`: when none is configured, return `Ok(None)` immediately with no extra subprocess.
  - Only when some runner is configured, invoke `cargo::probe` (already used by `check.rs` specifically so swole never re-implements Cargo's target precedence—handling `--target host-tuple`, `CARGO_BUILD_TARGET`, `build.target`, and `--config`) to obtain the exact active target triple(s) and `rustc`, then check `cargo::runner(dir, args, env, triple, rustc)` for each active triple (evaluating `CARGO_TARGET_<TRIPLE>_RUNNER`, `target.<triple>.runner`, `target.'cfg(...)'.runner`, and `--config target.<...>.runner=...`).
  - Only refuse when an active target resolves a runner. Keep the existing post-build check (`launches.remove(&target.executable).ok_or(...)`) as defense-in-depth so an unexpected runner can never silently replace Swole's capture wrapper.
- **Actionable refusal message (`crates/cargo-swole/src/cargo.rs`):**
  - When an active target has a configured runner, include the offending target triple, config source and key (or exact `CARGO_TARGET_<TRIPLE>_RUNNER` variable name), and a concrete fix hint (unsetting the env var or removing the runner key for that target while running swole).
- **Docs & tests (`docs/reference.md`, `crates/cargo-swole/src/cargo.rs`, `tests/integration/run.rs`):**
  - Update `docs/reference.md` where it currently states that a runner for *any* target fails the run.
  - Add unit and integration tests verifying:
    1. Setting `[target.wasm32-unknown-unknown] runner = "wasm-bindgen-test-runner"` in `.cargo/config.toml` or exporting `CARGO_TARGET_WASM32_UNKNOWN_UNKNOWN_RUNNER` allows native `swole list` / `swole sim` / `swole bench` to run cleanly.
    2. Setting a runner for the active host target (via `[target.<host>]`, matching `target.'cfg(...)'`, `--config`, or `CARGO_TARGET_<HOST>_RUNNER`) still fails before building and names both the source and offending target key/variable.
    3. Setting a runner for a cross target (or using `-- --target host-tuple` with a host runner configured) still fails before building when that target is active.
