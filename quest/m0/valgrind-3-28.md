# [S] Count under Valgrind 3.28

## Goal

swole counts under Valgrind 3.28.0 (released 2026-10-23): `flake.nix` pins `3.28.0`, and the README's description of the CPU Valgrind presents matches what 3.28 reports.

## Plan

- swole's nixpkgs follows `quest/nixpkgs` (`flake.nix`), so the `quest` bump that first brings in a nixpkgs with Valgrind 3.28 fails evaluation, since `flake.nix` throws on any version but its pin; take this quest in that PR's place, or on that PR.
- 3.28 advertises LZCNT on amd64 through its CPUID emulation, so code that picks an implementation at runtime may count differently: the fingerprint's Valgrind version starts new series, as intended. Re-check the README's `GenuineIntel` family/model paragraph against a run under 3.28.
- Rebase `nix/valgrind-guest-rdtsc-rdrand.patch` onto 3.28.0 (it touches `VEX/pub/libvex.h`'s `VexControl`, `VEX/priv/main_main.c`, `VEX/priv/guest_amd64_helpers.c`'s RDTSC helpers, `VEX/priv/guest_amd64_toIR.c`'s CPUID and RDRAND decode, `coregrind/m_main.c`'s options, and `none/tests/cmdline2.stdout.exp`), rerun `cargo test -p cargo-swole --test run -- time_stamp_counter without_the_patch_pinning_rdtsc`, and move the README's and `supported()`'s "3.27.1 built with swole's patch" to 3.28.0.
- Its new `VALGRIND_RUNNING_VERSION` client request adds nothing swole needs: the fingerprint already reads `valgrind --version`.
- Maintainer kept this follow-up when picking https://github.com/kixel-ai/swole/pull/8 to merge (2026-11-26).

## Waiting

- kixel-ai/quest: its locked nixpkgs carries Valgrind 3.28.0, after [NixOS/nixpkgs#579391](https://github.com/NixOS/nixpkgs/pull/579391) (`valgrind: 3.27.1 -> 3.28.0`, against `staging`) reaches `nixpkgs-unstable` and quest's `flake.lock` moves past it; check with `nix eval --raw github:NixOS/nixpkgs/$(nix flake metadata github:kixel-ai/quest --json | jq -r .locks.nodes.nixpkgs.locked.rev)#valgrind.version`.
