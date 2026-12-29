swole measures Rust benchmarks from one compiled binary in two modes: `sim` (deterministic counts under SwoleSim, swole's x86-64 simulator, for iteration and merge gating) and `bench` (paired wall-clock timing with basic hardware counters, for real-hardware validation). `swole` is the `#[bench]` harness, `swole-macros` its attribute, `swolesim` the published internal simulator companion, and `cargo-swole` the runner (`swole` and `cargo swole`), which also provides `swole test` and `swole check`. See [README.md](README.md), [docs/reference.md](docs/reference.md) (full spec; read before changing behavior), [docs/agent-workflow.md](docs/agent-workflow.md), [crates/swole/README.md](crates/swole/README.md), and [quest/README.md](quest/README.md).

# Required

- Everything is configless, with opinionated names and defaults: a benchmark is a plain function, and a consumer needs no config. Each config key a consumer needs is a gap to close.
- A measurement that cannot be trusted fails the run: a multiplexed counter, a benchmark that measured nothing, or an unpinned input in `sim`, which promises pinned inputs (native `bench` keeps the host clock and randomness unshimmed). One that can still move, such as a count other threads ran beside or native timing, is labeled so, never reported as exact. Each error that fails a run for an untrusted measurement has a test that triggers it, unless triggering needs a PMU. Exception: whole-workspace `sim` skips benchmarks SwoleSim hides (`skipped_by_sim`; `--benchmarks` still fails without `--allow-missing`).
- `sim` alone owns cross-host bit-exact repeatability: a `sim` count swole reports as exact repeats across runs, checkouts, and environments that share a fingerprint, and whatever can move it either enters the fingerprint or is pinned (SwoleSim's version and guest CPUID policy, mapped libc, and fixed launch layout). `bench` optimizes for real hardware behavior. Prove a change keeps `sim`'s repeatability with the tests, which count under SwoleSim.
- The harness stays small, since it is in every consumer's `[dev-dependencies]`: what only the runner needs lives in `cargo-swole`.
- SwoleSim's kernel emulation is frozen to Rust benchmarks and the existing Tokio, `io_uring`, loopback, and GStreamer plugin scanner support. Do not add non-Rust runtimes or general Linux kernel subsystems.
- Downstreams: `moq-dev/moq`, `kixel-ai/rind`, `moq-dev/kodecs`, and `moq-dev/moq.pro` (private); `moq` and `rind` are the first consumers of every change.
- swole is not announced yet, so breaking changes are encouraged: change the harness API, CLI, and output formats directly toward the best long-term shape, with no deprecations, shims, or migration paths. Use conventional-commit PR titles for release-plz (marking breaking API/CLI/output changes with `!`, which takes the next minor), bump an output's `schema_version` when a field it still writes changes meaning or goes away (new fields need none), and update every affected downstream consumer above.

# Development

Run `just ci` in `nix develop` before pushing.

Quests: before any work, run `quest context` and follow it, or read https://github.com/kixel-ai/quest/blob/main/docs/context.md where `quest` is not installed, unless this session already holds its rules.
