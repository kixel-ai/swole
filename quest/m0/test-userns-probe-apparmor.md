# [XS] Probe user namespaces under the test binary's own AppArmor confinement

## Goal

`cargo test --locked -p cargo-swole --test test isolates_the_network_files_and_environment_of_each_batch` passes on hosts where AppArmor grants user namespaces per executable (such as Ubuntu with `kernel.apparmor_restrict_unprivileged_userns=1` and a profile covering only Nix's `unshare`), because its independent kernel probe runs under the same confinement as the code it checks, so `just ci` and `.githooks/pre-push` stop failing there. Non-goal: changing swole's own fail-closed namespace setup or its `--no-sandbox` hint, which already behave correctly.

## Plan

Decided 2026-12-06 (maintainer, `/quest-run`): ✅ track [kixel-ai/swole#217](https://github.com/kixel-ai/swole/issues/217) as its own `m0` quest and start it at once, since it blocks every PR's pre-push `just ci` on such hosts (rejected: folding it into the `m0/sim-cache-symlink-target` PR; granting the test binaries userns through host AppArmor and leaving the test as is).

Culprit: the test at `crates/cargo-swole/tests/test.rs:961` runs the dev shell's `unshare` binary as its "independent probe of the kernel", but AppArmor decides user-namespace permission per executable, so the probe succeeds while swole's binary is refused with `/proc/self/uid_map: Operation not permitted`.

Implementation guidance:

- An earlier unpushed attempt, commit `fa241bf` ("test(test): probe user namespaces as swole's own binary is confined"), probes from a fork of the test binary (calling `unshare(CLONE_NEWUSER)` and writing `uid_map`) and requires the probe to agree with swole in both directions. Review it critically, then adopt it or replace it.
- Verify on this repository's Ubuntu dev host (where the test fails on `main`) and on a host without the AppArmor restriction, where the probe and swole must both succeed.

## Hosts

- linux - user namespaces and AppArmor are Linux-only

## Closes

- [#217](https://github.com/kixel-ai/swole/issues/217)
