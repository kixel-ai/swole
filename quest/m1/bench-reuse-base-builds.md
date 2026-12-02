# [M] Reuse pre-linked base executables in swole bench

## Goal

`swole bench <base>` can export the head side's linked benchmark executables to a directory and reuse a previously exported directory for the base side on a later run (such as `moq` Nightly CI on fresh hosted runners) after validating the base commit, build inputs, and digests, skipping the base build and fat-LTO link while still timing both sides live on the current runner.

Non-goal: reusing native wall-clock timing or hardware-counter results across hosts, or storing large LTO bench binaries in `mbx-cache`.

## Plan

Decided 2026-12-02 (maintainer, `/quest-import`, [kixel-ai/swole#120](https://github.com/kixel-ai/swole/issues/120)):

- ✅ Exchange pre-linked executables via explicit validated directory flags (for example `--save-builds <dir>` / `--base-builds <dir>`), working directly with GitHub Actions artifacts today with no `mbx-cache` dependency, and falling back to a fresh base build on manifest or compatibility mismatch (rejected: automatic `mbx-cache` storage via `MBX_REMOTE_URL`).

Implementation guidance:

- Add explicit CLI options on `swole bench` (for example `--save-builds <dir>` to export the head side's linked benchmark executables and manifest, and `--base-builds <dir>` to load a base side's prebuilt executables when valid).
- Write a self-contained manifest alongside the exported executables recording:
  - the exact base commit SHA;
  - resolved cargo selectors, packages/targets, profile, features, target triple, toolchain identity, and effective/resolved rustflags;
  - host compatibility inputs (OS, architecture, mapped libc identity/version where applicable);
  - each benchmark executable's relative path, declared benchmark names, and content digest.
- On `--base-builds <dir>`:
  - verify the directory exists, the manifest parses cleanly, the recorded commit matches the resolved `<base>` SHA, build inputs and host compatibility match the current run's selectors/environment, and every referenced executable matches its digest;
  - if any check fails (or a saved binary fails to list/run due to runtime incompatibility), log clearly why the saved builds were skipped and fall back to checking out and building `<base>` from scratch;
  - skip the base checkout and Cargo build completely on a full match, and time both the reused base executables and freshly built head executables live on the current runner.
- Document in `README.md` that `--base-builds` executes binaries from that directory and must only point to trusted build artifacts.
- Verify with integration tests:
  - exporting head builds on run 1 and passing them as `--base-builds` on run 2 skips building `<base>` and produces a valid paired bench comparison;
  - mismatched commit SHA, mismatched cargo selectors/rustflags, tampered executable digest, or missing manifest cleanly falls back to a fresh base build.

## Closes

- [#120](https://github.com/kixel-ai/swole/issues/120)

## Related

- [Cross-host exact sim result caching via mbx-cache](/quest/m1/sim-mbx-cache.md) - `sim` caches exact results across hosts; `bench` always times live
