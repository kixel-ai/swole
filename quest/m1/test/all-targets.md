# [S] Default swole test to compiling --all-targets while running only tests

## Goal

When invoked without explicit Cargo target-selection flags (`--lib`, `--bin`, `--bins`, `--test`, `--tests`, `--bench`, `--benches`, `--example`, `--examples`, `--all-targets`), `swole test` compiles `--all-targets` so its fused `clippy-driver` lints libs, bins, tests, benches, and examples in one build, while skipping execution of `kind == "bench"` targets unless the caller explicitly passed `--bench` or `--benches`. Feature selection stays with the caller (`--features`, `--all-features`); `swole test` does not auto-enable targets' `required-features`, and `--doc` stays rejected.

## Plan

Decided 2026-12-07 (maintainer, `/quest-plan`):

- ✅ Scope: ship opinionated build defaults for `swole test` and `swole` bench builds only, keeping `swole check` and `swole build` out of scope (rejected: adding `swole check`/`swole build`; drop).
- ✅ Test target scope: default `swole test` to compiling `--all-targets` while running only test targets, skipping `kind == "bench"` execution unless `--bench` or `--benches` is explicitly passed (rejected: keeping `--tests` as the default; invoking `cargo test --doc` inside `swole test`).
- ✅ Feature selection: leave feature selection to the caller (`--features`, `--all-features`) rather than auto-enabling targets' `required-features`, which can name mutually exclusive, OS-specific, or optional native-library features in arbitrary workspaces (rejected: opt-in `--required-features` flag; auto-enabling `required-features` by default).
- ✅ Milestone: place in `quest/m1/test/` so it lands before the `swole test` epic wrap-up and consumer adoption (rejected: `quest/m0/`; separate `m1` epic).

Implementation guidance:

- In `crates/cargo-swole/src/test.rs` (`shared_args`), emit `--all-targets` instead of `--tests` when `options.cargo` (before `--`) selects no explicit target flag (`--lib`, `--bin`, `--bins`, `--test`, `--tests`, `--bench`, `--benches`, `--example`, `--examples`, `--all-targets`).
- Track whether the caller explicitly requested bench execution (`--bench`, `--bench=...`, or `--benches` in `options.cargo` before `--`). When they did not, exclude `kind == "bench"` test artifacts from execution and batch recording while still cleanly draining their `__capture` launch records from `cargo test` (since `cargo test --all-targets` builds `[[bench]]` targets with `profile.test == true` and invokes the capturing runner for them).
- Keep `packages::Built` (`crates/cargo-swole/src/test/packages.rs`) recording the compiled dep-info inputs of bench and example targets built during `--all-targets` so editing a bench or example source file invalidates the pre-build test cache and re-lints it on the next `swole test` run.
- Update `USAGE` in `crates/cargo-swole/src/test.rs` and `docs/reference.md`.
- Cover with integration tests:
  - A clippy warning or compile error in a `[[bench]]` or `[[example]]` target fails plain `swole test` by default.
  - A bench target (both `harness = false` and default-harness) that panics or aborts if executed is compiled and linted by plain `swole test` without running, and *does* run when `--benches` or `--bench <name>` is passed explicitly.
  - Explicit `--lib` / `--tests` / `--test <name>` still build only the requested targets.
  - Editing a bench or example source file invalidates the pre-build cache on a subsequent `swole test` run.

## Related

- [Default swole test to line-tables-only debuginfo and debugless build-overrides](/quest/m1/test/build-profile.md)
