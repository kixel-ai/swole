# [S] Count under Valgrind 3.28

## Goal

swole counts under Valgrind 3.28.0 (released 2026-10-23): `flake.nix` pins `3.28.0`, and the [reference](/docs/reference.md#fingerprints)'s description of the CPU Valgrind presents matches what 3.28 reports.

## Plan

- swole's nixpkgs follows `quest/nixpkgs` (`flake.nix`), so the `quest` bump that first brings in a nixpkgs with Valgrind 3.28 fails evaluation, since `flake.nix` throws on any version but its pin; take this quest in that PR's place, or on that PR.
- 3.28 advertises LZCNT on amd64 through its CPUID emulation, so code that picks an implementation at runtime may count differently: the fingerprint's Valgrind version starts new series, as intended. Re-check the reference's `GenuineIntel` family/model paragraph against a run under 3.28.
- Its new `VALGRIND_RUNNING_VERSION` client request adds nothing swole needs: the fingerprint already reads `valgrind --version`.
- Maintainer kept this follow-up when picking https://github.com/kixel-ai/swole/pull/8 to merge (2026-11-26).
- Decided 2026-12-10 (maintainer, `/quest-plan`): ✅ move from `m0` to `m2` so this indefinite nixpkgs wait stops blocking `m0` closure and `m1` audits while preserving the pin-bump instructions if nixpkgs bumps Valgrind before [SwoleSim cutover](/quest/m1/swole-sim/cutover.md) retires it (rejected: deleting now; keeping in `m0`).

## Waiting

- kixel-ai/quest: its locked nixpkgs carries Valgrind 3.28.0, after [NixOS/nixpkgs#579391](https://github.com/NixOS/nixpkgs/pull/579391) (`valgrind: 3.27.1 -> 3.28.0`, against `staging`) reaches `nixpkgs-unstable` and quest's `flake.lock` moves past it; check with `nix eval --raw github:NixOS/nixpkgs/$(nix flake metadata github:kixel-ai/quest --json | jq -r .locks.nodes.nixpkgs.locked.rev)#valgrind.version`.
