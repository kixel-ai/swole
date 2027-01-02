# Vision

**Kill Criterion, Divan, Gungraun, and CodSpeed with one local, zero-config Rust benchmark tool built for coding agents.**

Criterion and Divan drown agents in wall-clock noise. Gungraun inherits Valgrind's slowness and two-pass heap overhead. CodSpeed locks deterministic CI behind a hosted service. `swole` replaces all of them—plus flamegraph glue—from one plain `#[bench]` function, locally or in any CI, with zero config or accounts.

## North Star

A coding agent opens any Rust repo on any major dev/CI architecture, runs `swole`, gets fast deterministic counts and realistic cycle/allocation attribution (`sim`), reads the assembly diff (`inspect`) or hardware samples (`inspect --native`), edits the code, and proves the win on real hardware (`bench`)—from one `#[bench]` function, without reading a manual.

- **Impossible for agents to fool themselves.** Fair comparisons, pinned inputs, loud fail-closed refusals, and explicit uncertainty (`~`, `inconclusive`, `unresolved`) beat charts that hide drift.

## Bold Bets

- **Own the simulator (`SwoleSim`)—all the way.** A same-ISA Rust binary translator beats wrapping Valgrind by 10–29× ([sim-backends](docs/sim-backends.md)) with single-pass instruction/cycle/heap attribution and total control over determinism. Push it to full modern ISA coverage on x86-64 and aarch64 Linux (Apple Silicon is a [measured no-go](docs/sim-apple-silicon.md) for now), near-native deterministic edit turnaround, and accurate deterministic cycle attribution without a fragile microarchitectural core model ([sim-cycle-model](docs/sim-cycle-model.md)).
- **Prove soundness mechanically.** A simulator or statistical verdict that lies deterministically is worse than wall-clock noise. Treat differential execution oracles (SwoleSim vs. native architectural state and PMU counts), fuzzing on translator/loader/syscall paths, Monte Carlo proofs of `bench` verdicts, and multi-platform CI gates as core product—never optional hardening.
- **Agents first, humans second.** CLI flags, `--json`, refusal hints, `doctor`, and `skill` target autonomous loops. Only README and marketing target humans—visual, minimal prose.
- **Zero config, forever.** No `swole.toml`, baseline databases, or per-bench knobs. Infer behavior from the crate, git, and host; treat any needed knob as a UX bug.
- **Delete and rewrite ruthlessly.** Ship the cleanest long-term architecture as fast as possible. Delete legacy shims, split monoliths, and rewrite weak foundations rather than bolting onto them.

## Anti-Goals

Reject plans that pull `swole` toward:

- **Hosted services, accounts, or dashboards.** Run locally or in any CI; emit plain text and JSON.
- **Build systems, polyglot lint runners, or `hyperfine` clones.** `swole test` and `swole check` stay as shipped; do not replace Cargo/build caches, orchestrate polyglot linters, or time unbracketed shell commands and foreign runtimes (beyond bracketed `sim --program`).
- **General-purpose Linux or foreign-runtime emulation.** `SwoleSim` runs Rust benchmarks fast and deterministically, not scripting runtimes or arbitrary OS subsystems; leave multi-core scaling and real hardware I/O to `bench` and `inspect --native`.
- **Privileged OS heroics.** No `tracefs`/off-CPU tracing, uncore/RAPL leases, `isolcpus`/cpufreq mutation, Windows ETW brokers/DLL injection, macOS `kpc` privileged helper, layout shufflers, or inline untimed blocks (unprivileged Linux namespaces and standard Linux `perf_event_open` counters are fair game when sound).
- **Extra modes or fragile heuristics.** Keep two measurement modes (`sim` and `bench`) plus `inspect`; no stateful result/noise-floor caches or benchmark-selection guessing.
- **Vanity evals and hype docs.** Prove value on real Rust codebases and mechanized soundness tests, not synthetic marketing benchmarks or extra doc formats.
