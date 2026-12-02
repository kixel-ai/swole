# [M] Reuse pre-linked base executables in swole bench

## Goal

`swole bench <base>` can export a clean head commit's linked benchmark executables to a directory and reuse a previously exported directory for the base side on a later run (such as `moq` Nightly CI on fresh hosted runners) after validating the base commit, build inputs, host codegen compatibility, and digests, skipping the base Cargo build and fat-LTO link while still checking out `<base>` for package-relative fixtures and timing both sides live on the current runner.

Non-goal: reusing native wall-clock timing or hardware-counter results across hosts, exporting builds from a dirty working tree, or storing large LTO bench binaries in `mbx-cache`.

## Plan

Decided 2026-12-02 (maintainer, `/quest-import`, [kixel-ai/swole#120](https://github.com/kixel-ai/swole/issues/120)):

- ✅ Exchange pre-linked executables via explicit validated directory flags (for example `--save-builds <dir>` / `--base-builds <dir>`), working directly with GitHub Actions artifacts today with no `mbx-cache` dependency, and falling back to a fresh base build on manifest or compatibility mismatch (rejected: automatic `mbx-cache` storage via `MBX_REMOTE_URL`).

Implementation guidance:

- Add explicit CLI options on `swole bench` (for example `--save-builds <dir>` to export the head side's linked benchmark executables and manifest, and `--base-builds <dir>` to load a base side's prebuilt executables when valid).
- Refuse `--save-builds <dir>` when the working tree has uncommitted or untracked changes relative to `HEAD`, and build exported executables from an isolated checkout of the recorded commit SHA (so ignored local files such as `.cargo/config.toml` cannot alter the exported binaries while Git reports a clean tree). Record any external build inputs that affect compilation (such as Cargo config/env inputs) in the manifest and validate them on reuse.
- Write a self-contained manifest alongside the exported executables recording:
  - the exact base commit SHA (verified clean at export time);
  - resolved cargo selectors, packages/targets, profile, features, target triple, toolchain identity, `swole` harness/protocol version, and both effective `rustflags` and `HostFlags.resolved` (the resolved target CPU and `target_feature` set from `rustc --print target-cpus` / `rustc --print cfg`, so `-C target-cpu=native` builds never reuse across incompatible microarchitectures such as AVX-512 vs AVX2);
  - host compatibility inputs (OS, architecture, mapped libc identity/version where applicable);
  - each benchmark executable's relative path, package-relative working directory, declared benchmark names, and content digest.
- On `--base-builds <dir>`:
  - verify the directory exists, the manifest parses cleanly, the recorded commit matches the resolved `<base>` SHA, build inputs, `swole` harness version, resolved target CPU/features, and host compatibility match the current run, and every referenced executable matches its digest;
  - if any check fails (or a saved binary fails to list/run due to runtime incompatibility), log clearly why the saved builds were skipped and fall back to building `<base>` from scratch;
  - keep the base worktree checkout so reused base executables run with `<base>`'s package-relative working directory and fixture files (never head's), skipping only the base Cargo build and link, and time both sides live on the current runner.
- Document in `README.md` that `--base-builds` executes binaries from that directory and must only point to trusted build artifacts.
- Verify with integration tests:
  - exporting builds from a clean commit on run 1 and passing them as `--base-builds` on run 2 skips building `<base>`, runs base binaries from `<base>`'s package directory (reading base's package-relative fixture rather than head's), and produces a valid paired bench comparison;
  - `--save-builds` on a dirty working tree refuses export with a clear error;
  - mismatched commit SHA, mismatched cargo selectors/rustflags/resolved target features, mismatched harness version, tampered executable digest, or missing manifest cleanly falls back to a fresh base build.

## Closes

- [#120](https://github.com/kixel-ai/swole/issues/120)

## Related

- [Cross-host exact sim result caching via mbx-cache](/quest/m1/sim-mbx-cache.md) - `sim` caches exact results across hosts; `bench` always times live
