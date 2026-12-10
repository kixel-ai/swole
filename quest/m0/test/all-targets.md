# [S] Default swole test to compiling benches and examples alongside --tests while running only tests

## Goal

When invoked without explicit Cargo target-selection flags (`--lib`, `--bin`, `--bins`, `--test`, `--tests`, `--bench`, `--benches`, `--example`, `--examples`, `--all-targets`), `swole test` compiles benches and examples alongside `--tests` so its fused `clippy-driver` lints libs, bins, tests, benches, and examples in one build while strictly honoring `[lib]`/`[[bin]]` `test = false` opt-outs (such as `rind-python`'s `cdylib`), and skips execution of `kind == "bench"` targets unless the caller explicitly passed `--bench` or `--benches`. Feature selection stays with the caller (`--features`, `--all-features`); `swole test` does not auto-enable targets' `required-features`, and `--doc` stays rejected.

## Plan

Decided 2026-12-07 (maintainer, `/quest-plan` and review of [kixel-ai/swole#285](https://github.com/kixel-ai/swole/pull/285)):

- ✅ Scope: ship opinionated build defaults for `swole test` only, keeping `swole check` and `swole build` out of scope and keeping `swole` bench builds on `-Cdebuginfo=limited -Cstrip=none` in `RUSTFLAGS` (rejected: adding `swole check`/`swole build`; moving bench builds to `line-tables-only` or `--config profile.bench.*`, which breaks inlined-frame attribution and flips `DEBUG=true` for C build scripts; narrowing bench builds to `build-override.debug = false` only; drop). Subsequently extended 2026-12-07 to share these defaults with [swole check](/quest/m0/test/check.md) (`swole test`'s `--emit=metadata,link` build with `--no-run`); `swole build` stays out of scope.
- ✅ Test target scope: keep `--tests` (honoring `test = false` on `[lib]`/`[[bin]]`) and add bench and example targets in the same Cargo build while skipping execution of `kind == "bench"` unless `--bench` or `--benches` is explicitly passed (rejected: passing `--all-targets`, which ignores `[lib] test = false` and links `rind-python` against `libpython`; keeping `--tests` alone without default bench/example linting; adding a second `cargo check` pass for `test = false` leaf crates; running `cargo test --doc` inside `swole test`).
- ✅ Feature selection: leave feature selection to the caller (`--features`, `--all-features`) rather than auto-enabling targets' `required-features`, which can name mutually exclusive, OS-specific, or optional native-library features in arbitrary workspaces (rejected: opt-in `--required-features` flag; auto-enabling `required-features` by default).
- ✅ Milestone: originally placed in `quest/m1/test/` so it lands before the `swole test` epic wrap-up and consumer adoption (rejected: `quest/m0/` outside the epic; separate `m1` epic); promoted with the `test/` epic to `quest/m0/test/` on 2026-12-10.

Implementation guidance:

- In `crates/cargo-swole/src/test.rs` (`shared_args`), when `options.cargo` (before `--`) selects no explicit target flag (`--lib`, `--bin`, `--bins`, `--test`, `--tests`, `--bench`, `--benches`, `--example`, `--examples`, `--all-targets`):
  - Always include `--tests` and `--examples` (`--examples` compiles `[[example]]` targets with satisfied `required-features` without touching `[lib]` or `[[bin]]` targets).
  - Inspect the selected packages from `cargo metadata` (passing the caller's `--manifest-path`, `--features`, `--all-features`, `--no-default-features`, `--offline`, `--frozen`, `--locked` flags so resolved features match the build):
    - If no selected package has a `lib` or `bin` target with `test = false` and `bench = true`, append `--benches` directly (Cargo natively skips any `[[bench]]` whose `required-features` are unsatisfied).
    - Otherwise (for workspaces with crates like `rind-python` whose `[lib]` sets `test = false` while leaving `bench` at its default `true`), do not pass `--benches` (which would link that `[lib]` as a test binary); instead emit `--bench <name>` for each distinct `[[bench]]` target name in the selected packages whose `required-features` are satisfied on every selected package defining a `[[bench]]` of that name (avoiding Cargo's error when another selected package defines a same-named bench with unsatisfied `required-features`).
- Track whether the caller explicitly requested bench execution (`--bench`, `--bench=...`, or `--benches` in `options.cargo` before `--`). When they did not, exclude `kind == "bench"` test artifacts from execution and batch recording while still cleanly draining their `__capture` launch records from `cargo test` (since `cargo test` builds `[[bench]]` targets with `profile.test == true` and invokes the capturing runner for them).
- Keep `packages::Built` (`crates/cargo-swole/src/test/packages.rs`) recording the compiled dep-info inputs of bench and example targets built in the default run so editing a bench or example source file invalidates the pre-build test cache and re-lints it on the next `swole test` run.
- Update `USAGE` in `crates/cargo-swole/src/test.rs` and `docs/reference.md`.
- Cover with integration tests:
  - A clippy warning or compile error in a `[[bench]]` or `[[example]]` target fails plain `swole test` by default.
  - A workspace member with `[lib] test = false` (and default `bench = true`, like `rind-python`) is not linked as a test binary by plain `swole test`, while sibling `[[bench]]` targets in the workspace still compile and lint.
  - A bench target (both `harness = false` and default-harness) that panics or aborts if executed is compiled and linted by plain `swole test` without running, and *does* run when `--benches` or `--bench <name>` is passed explicitly.
  - Explicit `--lib` / `--tests` / `--test <name>` still build only the requested targets.
  - Editing a bench or example source file invalidates the pre-build cache on a subsequent `swole test` run.

## Related

- [Default swole test to line-tables-only debuginfo and debugless build-overrides](/quest/m0/test/build-profile.md)
