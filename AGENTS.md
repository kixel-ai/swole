swole measures Rust benchmarks from one compiled binary in two modes: `sim` (deterministic counts under SwoleSim, swole's binary translator, for iteration and merge gating) and `bench` (paired wall-clock timing with hardware counters, for real-hardware validation), plus `inspect` (simulated and `--native` attribution). Crates: `swole` (`#[bench]` harness), `swole-macros`, `swolesim` (published internal simulator companion), and `cargo-swole` (`swole` / `cargo swole`, also shipping `swole test` and `swole check`). See [VISION.md](VISION.md) (direction), [docs/reference.md](docs/reference.md) (full spec—jump via `## Contents` before changing behavior), and [CONTRIBUTING.md](CONTRIBUTING.md) (PRs, queue, releases).

# Required

- Everything is configless, with opinionated names and defaults: a benchmark is a plain function, and a consumer needs no config. Every config key a consumer needs is a UX bug to close.
- Never emit an untrusted number: fail loud on multiplexed counters, empty/constant-folded bodies, or unpinned `sim` inputs, and label anything that can move (`~`, `inconclusive`, `unresolved`), never reporting it as exact. Every fail-closed refusal has an automated test unless triggering requires a PMU.
- `sim` alone owns cross-host bit-exact repeatability (pin or fingerprint everything that can move a count); `bench` optimizes for real hardware behavior. Prove `swolesim` translator changes against full native architectural state (all GPRs, flags, vectors, and memory—never partial subsets or stubs), preload/syscall/fork paths against `EINTR`/concurrent `fork()`/memory bounds, and `bench` verdict/stat changes over synthetic distributions.
- SwoleSim's kernel emulation is frozen to Rust benchmarks and the existing Tokio, `io_uring`, loopback, and GStreamer plugin scanner support; refuse other host-dependent I/O and non-Rust runtimes loudly rather than emulating general Linux.
- Rewrite and delete aggressively in `0.x`: change the harness API, CLI, `SWOLE_PROTOCOL`, and JSON schemas directly toward the best long-term shape—no deprecations, shims, or migration paths. Bump `schema_version` when an emitted field changes meaning (removed/retyped fields are caught by schema snapshots).
- Use conventional-commit PR titles for `release-plz` (`feat:`, `fix:`, `refactor:`, `test:`, `chore:`, `docs:`; `!` for breaking changes), renaming `quest start` draft titles before landing.
- Validate behavior or performance changes on `moq-dev/moq` and `kixel-ai/rind`.

# Development

Run `nix develop --command quest gate just ci` before pushing. Linux `just ci` cross-clippies Windows but runs no macOS, Windows, or aarch64 tests—verify platform-specific changes on target hosts.

Quests: before any work, run `quest context` and follow it, or read https://github.com/kixel-ai/quest/blob/main/docs/context.md where `quest` is not installed, unless this session already holds its rules.
