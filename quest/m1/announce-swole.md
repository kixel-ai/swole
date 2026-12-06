# [XS] Try and announce swole

## Goal

The maintainer has tried `swole` from crates.io on a real workspace and announced it, now that `swole`, `swole-macros`, and `cargo-swole` are published.

## Plan

The maintainer writes the announcement; agents leave copy as a stub. Notes on what to cover:

- What swole is: plain `#[bench]` functions measured three ways (`quick`, `sim`, `bench`).
- Install: `cargo install --locked cargo-swole`, and `cargo add --dev swole`; the runner refuses a harness from another release, so install both from the latest one.
- For `sim` and `inspect`, swole's patched Valgrind: `nix run github:kixel-ai/swole`, or Valgrind 3.27.1 built with `nix/valgrind-guest-rdtsc-rdrand.patch` on `PATH` (the README's install note).
- Prebuilt, attested binaries from the first release after 0.1.2: `cargo binstall cargo-swole` or crabx, for glibc Linux and macOS (x86_64 and aarch64) and x86_64 Windows.

## Waiting

- Maintainer (action): install `cargo-swole` from crates.io, run `swole sim` on a real workspace such as moq or rind, then write and post the announcement wherever you announce your projects (verify the install command and the README example still work from a clean machine first).
