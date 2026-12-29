swole measures Rust benchmarks from one compiled binary in two modes: `sim` (deterministic counts under SwoleSim, swole's binary translator, for iteration and merge gating) and `bench` (paired wall-clock timing with hardware counters, for real-hardware validation), plus `inspect` (simulated and `--native` attribution). Crates: `swole` (`#[bench]` harness), `swole-macros`, `swolesim` (published internal simulator companion), and `cargo-swole` (`swole` / `cargo swole`, also shipping `swole test` and `swole check`). See [VISION.md](VISION.md), [docs/reference.md](docs/reference.md) (full spec; read before changing behavior), [CONTRIBUTING.md](CONTRIBUTING.md) (PRs, queue, releases), [README.md](README.md), [crates/swole/README.md](crates/swole/README.md), and [quest/README.md](quest/README.md).

# Required

- Everything is configless, with opinionated names and defaults: a benchmark is a plain function, and a consumer needs no config. Every config key a consumer needs is a UX bug to close.
- Never emit an untrusted number: fail loud on multiplexed counters, empty/constant-folded bodies, or unpinned `sim` inputs, and label anything that can move (`~`, `inconclusive`, `unresolved`), never reporting it as exact. Every fail-closed refusal has an automated test unless triggering requires a PMU.
- `sim` alone owns cross-host bit-exact repeatability (pin or fingerprint everything that can move a count); `bench` optimizes for real hardware behavior. Prove `swolesim` translator/emulator changes with differential, property, and repeatability tests, and `bench` verdict/stat changes over synthetic distributions. Every `unsafe` block needs a `// SAFETY:` comment.
- Keep `crates/swole` minimal in consumer `[dev-dependencies]` (runner logic lives in `cargo-swole`). SwoleSim's kernel emulation is frozen to Rust benchmarks and the existing Tokio, `io_uring`, loopback, and GStreamer plugin scanner support; refuse other host-dependent I/O and non-Rust runtimes loudly rather than emulating general Linux.
- Rewrite and delete aggressively in `0.x`: change the harness API, CLI, `SWOLE_PROTOCOL`, and JSON schemas directly toward the best long-term shape—no deprecations, shims, or migration paths. Bump `schema_version` when an emitted field changes meaning or disappears; see [CONTRIBUTING.md](CONTRIBUTING.md) for `!` titles and releases.
- Downstreams: `moq-dev/moq`, `kixel-ai/rind`, `moq-dev/kodecs`, and `moq-dev/moq.pro` (private); validate major changes on `moq` and `rind`, and update affected downstreams on breaking releases.

# Development

Run `just ci` in `nix develop` before pushing. Linux `just ci` cross-clippies Windows but runs no macOS, Windows, or aarch64 tests—verify platform-specific changes on target hosts.

Quests: before any work, run `quest context` and follow it, or read https://github.com/kixel-ai/quest/blob/main/docs/context.md where `quest` is not installed, unless this session already holds its rules.
