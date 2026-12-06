# [XS] Probe user namespaces under the test binary's own AppArmor confinement

## Goal

`cargo test --locked -p cargo-swole --test test isolates_the_network_files_and_environment_of_each_batch` passes on hosts where AppArmor grants user namespaces per executable (such as Ubuntu with `kernel.apparmor_restrict_unprivileged_userns=1` and a profile covering only Nix's `unshare`), because its independent kernel probe is confined as swole's own binary, which sets up the namespaces, is rather than as the dev shell's `unshare`, so `just ci` and `.githooks/pre-push` stop failing there. Non-goal: changing swole's own fail-closed namespace setup or its `--no-sandbox` hint, which already behave correctly.

## Plan

Decided 2026-12-06 (maintainer, `/quest-run`): ✅ track [kixel-ai/swole#217](https://github.com/kixel-ai/swole/issues/217) as its own `m0` quest and start it at once, since it blocks every PR's pre-push `just ci` on such hosts (rejected: folding it into the `m0/sim-cache-symlink-target` PR; granting the test binaries userns through host AppArmor and leaving the test as is).

Culprit: the test at `crates/cargo-swole/tests/test.rs:957` runs the dev shell's `unshare` binary as its "independent probe of the kernel", but AppArmor decides user-namespace permission per executable, so the probe succeeds while swole's binary is refused with `/proc/self/uid_map: Operation not permitted`.

Implementation guidance:

- Probe as an executable AppArmor confines like swole's, never through the dev shell's `unshare`: call `unshare(CLONE_NEWUSER | CLONE_NEWNET | CLONE_NEWIPC | CLONE_NEWNS)` and write `/proc/self/uid_map`, the first steps of swole's `namespaces()` in `crates/cargo-swole/src/test/sandbox.rs`, and require the probe to agree with swole in both directions. swole reports `cannot set up the test namespaces` for any failure in `namespaces()`, including its later loopback socket and `SECBIT` steps, so assert agreement only where the probe covers the same steps (or mirror the whole function), never on a failure the probe cannot see. An earlier unpushed attempt, commit `fa241bf` on a local branch, forks the test binary to do this; that is sound only where the test binary and `swole` share an AppArmor profile, so check which executable carries the profile on this host (for instance by running the probe from `CARGO_BIN_EXE_swole`, or an equivalent that stays correct when only `swole` has a profile) before adopting that shape.
- `runs_through_a_runner_where_user_namespaces_are_blocked` (`crates/cargo-swole/tests/test.rs:636`) also decides `blockable` from the dev shell's `unshare`; decide in the PR whether it is affected on the AppArmor host and run it there too.
- Verify on this repository's Ubuntu dev host (where the test fails on `main`) and on a host without the AppArmor restriction, where the probe and swole must both succeed.

## Hosts

- linux - user namespaces and AppArmor are Linux-only

## Closes

- [#217](https://github.com/kixel-ai/swole/issues/217)
