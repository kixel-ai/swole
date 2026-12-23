# [XS] Try and announce swole

## Goal

The maintainer has tried `swole` from crates.io on a real workspace and announced it, now that `swole`, `swole-macros`, and `cargo-swole` are published.

## Plan

Decided 2026-12-10 (maintainer, `/quest-plan`): ✅ move from `m1` to `m2` so this maintainer action stops blocking `m1` closure and `m2` audits, and update its stale `0.1.2` release reference (rejected: keeping in `m1`; deleting).

Decided 2026-12-17 (maintainer, /quest-run): ✅ hold announcement until a post-SwoleSim crates.io release ships (rejected: draft announcement now before release, drop). Verification of crates.io v0.2.0 hit `swole: valgrind is not on PATH` against the SwoleSim README and yanked `serde 1.0.229` in its lockfile.

Decided 2026-12-17 (maintainer, /quest-run): ✅ fold `quest/m2/promote-native-inspect.md` into this quest after AMD Ryzen 9 9950X AVX-512/IBS verification passed on `rind` (`aes128_gcm::rind[16KB]` printed function, source-line, and `vaesenc` disassembly shares labeled latency) and skip bare-metal Intel PEBS verification since `azure-x64` exposes no PMU and `windows` is Windows 11 (rejected: wait for bare-metal Intel Linux hardware, drop without folding).

The maintainer writes the announcement; agents leave copy as a stub. Notes on what to cover:

- What swole is: plain `#[bench]` functions measured two ways (`sim` for deterministic instruction/cycle counts and `bench` for paired wall-clock timing with basic hardware counters), plus `inspect` (SwoleSim and `--native` PEBS/IBS line/assembly diffs).
- Install: `cargo install --locked cargo-swole`, and `cargo add --dev swole`; compatibility is governed by `SWOLE_PROTOCOL` (only breaking wire changes require upgrading both together).
- Prebuilt, attested binaries (`cargo binstall cargo-swole` or crabx) for glibc Linux and macOS (x86_64 and aarch64) and x86_64 Windows (archives shipped since `0.1.3`, found by `cargo binstall` in releases after `0.3.0`; `v0.2.0` release PR is [kixel-ai/swole#214](https://github.com/kixel-ai/swole/pull/214)).

## Waiting

- Maintainer (action): after a post-SwoleSim crates.io release ships, install `cargo-swole` from crates.io and verify the install command and README quickstart from a clean machine, then run `swole sim` on a real workspace such as moq or rind and write and post the combined announcement, including `swole inspect --native` promotion notes.
