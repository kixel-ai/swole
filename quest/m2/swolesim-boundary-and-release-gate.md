# [S] Clean up swolesim crate boundary and release tag gate

## Goal

`crates/swolesim` has a clean, minimal, hidden internal companion boundary before its initial crates.io publish (no duplicated input types in `cargo-swole`, no `mbx` trampoline constant or unused `macho`/`pe` `object` features in `swolesim`, and `#[doc(hidden)]` on raw internal exports), and `.github/workflows/release.yml`'s `tag_gate` stops running 8 cross-target `crabx-dry-run` builds on every ordinary push to `main` while `swolesim` has not yet been tagged.

Non-goals: reversing the crate extraction from [#522](https://github.com/kixel-ai/swole/pull/522), changing SwoleSim's wire/JSON report behavior or `sim` fingerprints, or performing the manual initial crates.io publish itself (owned by [publish-swolesim-initial](/quest/m2/publish-swolesim-initial.md)).

## Plan

Decided 2026-12-29 (maintainer, `/quest-plan` after 24h PR audit): ✅ keep [#522](https://github.com/kixel-ai/swole/pull/522) and land this pre-`v0.5.0` `[S]` cleanup quest before [publish-swolesim-initial](/quest/m2/publish-swolesim-initial.md) and [announce-swole](/quest/m2/announce-swole.md) (rejected: reverting `#522`; publishing `swolesim` before cleaning up its boundary and `tag_gate`).

1. **Deduplicate raw input types between `swolesim` and `cargo-swole` (`crates/cargo-swole/src/inputs.rs`, `crates/cargo-swole/src/swolesim/mod.rs`):**
   - Delete the duplicated `Entry`, `Detail`, and `Stamp` definitions (`crates/cargo-swole/src/inputs.rs:36-65`) and the 37-line `from_swolesim()` mapper (`crates/cargo-swole/src/inputs.rs:987-1023`), reusing `swolesim::adapter::{Detail, Entry, Stamp}` directly (which `cargo-swole` already depends on unconditionally alongside `traced_hash`, `hash_contents`, and `stamp`).
   - Construct `cargo-swole`'s `inputs::Trace` directly from `swolesim::adapter::Trace` without field-by-field re-mapping of `files`.
2. **Fix layering leaks and trim `swolesim`'s dependencies and docs surface (`crates/swolesim/`, `crates/cargo-swole/src/swolesim/mod.rs`):**
   - Move `GRANTED` (`"__swolesim-granted"`) out of `crates/swolesim/src/implementation.rs:50` into `crates/cargo-swole/src/swolesim/mod.rs` (since `swolesim` has no `mbx` code; `GRANTED` is purely `cargo-swole`'s post-reservation trampoline).
   - Remove the unused `"macho"` and `"pe"` features from `object` in `crates/swolesim/Cargo.toml:20` (keeping `["elf", "read_core", "std"]` under `cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))`).
   - Mark raw internal companion exports in `crates/swolesim/src/implementation.rs` `#[doc(hidden)]` (matching `swolesim::adapter`) so `https://docs.rs/swolesim` presents only the crate-level overview pointing users to `cargo-swole` and `swole` rather than an unstable raw worker IPC surface.
3. **Fix `.github/workflows/release.yml` `tag_gate` for newly extracted crates:**
   - In `.github/workflows/release.yml:70-83`, PR `#522` added `swolesim` to the required-tags loop before `swolesim-v0.4.0` exists, causing `tag_gate` to return `all_tags_exist=false` and trigger all 8 cross-target `crabx-dry-run` builds on every push to `main` (verified on run `52560668229`).
   - Update the `tag_gate` shell check so a workspace crate with **no `<crate>-v*` tags in git history yet** does not fail `all_tags_exist` when `cargo-swole-v${version}` already exists (an already-published version). As soon as a release PR bumps `Cargo.toml` (e.g., `0.5.0`, where `cargo-swole-v0.5.0` does not exist) `tag_gate` still returns `all_tags_exist=false` and runs the full `crabx-dry-run`, and once `swolesim-v0.5.0` is tagged the loop enforces all four crate tags unconditionally.
4. **Verify packaging and checks:**
   - Confirm `cargo publish --dry-run -p swolesim` succeeds cleanly (or `cargo package --list -p swolesim` offline) and `cargo doc --no-deps -p swolesim` builds with no broken links or exposed internal API clutter.
   - Run `just ci` in `nix develop` (including Windows cross-clippy, `actionlint`, `cargo shear`, `cargo deny`, and tests).

## Related

- [Publish swolesim's initial crates.io release](/quest/m2/publish-swolesim-initial.md) - waits on this cleanup before manually publishing `swolesim`
- [Try and announce swole](/quest/m2/announce-swole.md) - gated on this pre-`v0.5.0` cleanup
- [Fix bench clock-overhead probe and verdict edge cases](/quest/m2/bench-verdict-and-clock-probe-fixes.md) - parallel pre-`v0.5.0` cleanup
