# [S] Fingerprint the target features rustc resolves for a sim build

## Goal

A `sim` count built with `-C target-cpu=native` (or another flag whose effect depends on the host) is fingerprinted by the target features `rustc` resolves for the build, not by the flag's text alone, so two hosts whose `rustc` resolves `native` to different features never share a series.

## Plan

Found in review of the rustflags-merge PR (https://github.com/kixel-ai/swole/pull/61): the fingerprint's `cpu` field is the CPUID leaves as Valgrind presents them, which Valgrind derives from the host but limits to what it emulates (it does not present AVX-512, for one). `rustc` resolves `native` outside Valgrind, from the real CPU, so two hosts that present one CPU under Valgrind can build different code from the same `-C target-cpu=native`, and a benchmark with a compile-time `target_feature` branch then counts differently under one label. The PR fingerprints the flag text, which closes the gap for every flag but this kind.

Recommendation for the implementer: add to `Fingerprint` the `target_feature` cfgs from `rustc --print cfg <the build's host-given rustflags> --target <target>`, which `config_rustflags` already runs for its own cfg matching; hash them, and describe them, only when the flags contain a `target-cpu` or `target-feature`, so a build without them keeps its label. Test with a fake `RUSTC` printing two feature sets for the same flags, that the labels differ.
