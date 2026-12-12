# [XS] Digest setup files with a specified hash

## Goal

The digest of each regular host file a `sim` benchmark's setup opens, which enters its series through `Env::hash` (`inputs::hash_contents`, the `digest=` of each host line, under both Valgrind and SwoleSim), comes from a specified hash rather than `std::hash::DefaultHasher`, whose algorithm `std` documents as unspecified across Rust releases, so two swole builds by different `rustc` releases can never split one series, as `AGENTS.md` requires of everything that can move a `sim` count's identity.

## Plan

Found while moving `hash_contents` out of the deleted `reuse.rs` in [kixel-ai/swole#336](https://github.com/kixel-ai/swole/pull/336), which kept its output unchanged.

- Stream the file through `blake3` (already a dependency of `cargo-swole`), keeping the hex digest's 32-character width.
- Pin a fixed input's digest as a literal in a unit test, so a change of algorithm fails it.
- It re-keys every series whose setup opens a host file, so land it beside another change that already moves the `sim` fingerprint when one is in flight, and say so under the PR's Impact.
