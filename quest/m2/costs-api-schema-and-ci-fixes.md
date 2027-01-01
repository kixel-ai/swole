# [S] Encapsulate 14-slot Costs, fix inspect/bench schema contracts, and close AArch64 CI cross-check gap

## Goal

Replace the raw `[u64; 14]` `Costs` positional footgun from [#585](https://github.com/kixel-ai/swole/pull/585) with a self-describing type, bump `inspect --json` (`sim`) `schema_version` (`2` → `3`) for the un-fingerprinted `cycles` semantic change, fix the broken paired `bench` golden schema fixture from [#596](https://github.com/kixel-ai/swole/pull/596), extend `justfile` `_lint-arm` to cross-check `swolesim` on Linux so shared-type changes cannot break AArch64 post-merge as in [#616](https://github.com/kixel-ai/swole/pull/616), and clean up the small CI/compare/changelog defects surfaced in the audit.

Non-goals: changing the REP cycle formula or `estimated cycles` numbers; disabling SIMD hashing (`NEON`/`AVX-512`) in shipped `Cargo.toml` builds; lifting the freeze on `compare.rs`/`cargo.rs` feature-unification heuristics.

## Plan

Decided 2027-01-01 (maintainer, `/quest-plan` after 35h `main` audit):

- ✅ Fix the `Costs` 14-slot API footgun, bump `inspect --json` (`sim`) `schema_version` (`2` → `3`), fix the `#596` paired `bench.json` phantom `"findings": []` fixture, and close the AArch64 `swolesim` CI cross-check gap in one `m2` `[S]` quest (rejected: skipping `Costs`/`schema_version` cleanup; leaving AArch64 `swolesim` unchecked on x86-64 merge-queue runs).

Implementation steps:

1. **Encapsulate `Costs` and remove 3-way `REP` subtraction duplication (`#585`):**
   - Replace `pub struct Costs(pub [u64; 14])` in `crates/swolesim/src/sim.rs` and raw `[u64; 14]` across `crates/swolesim/src/implementation.rs` (`Dump`, `Instr`) and `crates/cargo-swole/src/profile.rs` with a named struct (`Costs { pub events: [u64; 13], pub base_cycles: u64 }` or equivalent with `Costs::from_events([u64; 13])` setting `base_cycles = events[0]`) so callers and test helpers cannot silently leave `base_cycles` zeroed.
   - Deduplicate the 3-way `i.reps` / `Kind::Rep` base-cycle adjustment across `Sim::block_costs`, `Walk::block`, and `Dbt::detail` (`crates/swolesim/src/sim.rs`, `dispatch/mod.rs`), and fix stale doc comments in `crates/cargo-swole/src/profile.rs:40, 78` (`events` length and linearity statement).
   - Update `crates/swolesim/src/aarch64/linux/test/oracle/repeat.rs` / `azure-arm.txt` only if serialized test formatting changes; keep all 13 emitted events and `estimated cycles` bit-identical.

2. **Fix `inspect --json` (`sim`) `schema_version` and `#596` paired `bench` schema fixtures:**
   - Bump `inspect --json` (`sim`) `schema_version` from `2` to `3` in `crates/cargo-swole/src/inspect/json.rs:55` (because `#585` changed `cycles` semantics on an output that carries no `fingerprint`, per `AGENTS.md`), and update `docs/reference.md` and `crates/cargo-swole/src/schema/` snapshots (and `SKILL.md` if it names the `inspect` schema version; note that any `SKILL.md` edit requires maintainer review under agent-rules governance).
   - Fix `crates/cargo-swole/src/bench/report/test.rs:285`: pass `findings: &BTreeMap::new()` (matching real paired runs in `crates/cargo-swole/src/bench/mod.rs:549-553`), remove the workaround comment at lines `251-252`, and regenerate `crates/cargo-swole/src/schema/bench.json` and `bench-windows.json` so paired rows omit `"findings"` instead of asserting a phantom `"findings": []`.

3. **Close the AArch64 `swolesim` cross-check CI gap (`#616` root cause):**
   - Leave shipped `crates/swolesim/Cargo.toml` untouched so `blake3` keeps NEON on AArch64 and AVX-512 on x86-64 for multi-megabyte binary/file hashing (`inputs::hash_contents`, `observe.rs`).
   - Extend `_lint-arm` in `justfile:93-95` to also cross-clippy `-p swolesim --all-targets` for `aarch64-unknown-linux-gnu` without weakening shipped features (e.g., passing `CARGO_FEATURE_NO_NEON=1` in `_lint-arm` if Cargo forwards it to `blake3`'s `build.rs`, or adding an AArch64 cross-`cc` only in `flake.nix`'s `shell` if needed), and verify `just _lint-arm aarch64-unknown-linux-gnu` compiles `crates/swolesim`'s `--all-targets` (including `aarch64/linux/test/oracle.rs` and `aarch64/linux/jit.rs`) cleanly on `x86_64-unknown-linux-gnu`.

4. **Small audit hygiene fixes:**
   - Add `"CLAUDE.md"` to `.github/workflows/check.yml:11-15` `paths-ignore` alongside `AGENTS.md` and `VISION.md`.
   - Fix the 404 compare URL (`swolesim-v0.4.0...swolesim-v0.5.0`) in `crates/swolesim/CHANGELOG.md:10`.
   - Replace the ad-hoc `.cargo/config[.toml]` TOML `target-dir` read in `crates/cargo-swole/src/compare.rs:1375-1384` (`clean_args`) with `cargo.rs`'s target-dir/config resolution (honoring `CARGO_TARGET_DIR`, parent configs, and `include`).

5. **Verify:** run `nix develop --command quest gate just ci` on x86-64 Linux and `aarch64-unknown-linux-gnu`, and verify conventional-commit `!` PR title if `inspect --json` `schema_version` bumps.

## Hosts

- linux
- x86_64
- aarch64
