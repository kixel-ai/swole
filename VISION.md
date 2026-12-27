# Vision

**Kill Criterion, Divan, Gungraun, and CodSpeed with one local, zero-config Rust benchmark tool built for coding agents.**

Criterion and Divan drown agents in wall-clock noise. Gungraun inherits Valgrind's slowness and two-pass heap overhead. CodSpeed locks deterministic CI behind a hosted service. `swole` replaces all of them—plus flamegraph glue—from one plain `#[bench]` function, with zero config or accounts.

## North Star

A coding agent opens any Rust repo, runs `swole`, sees **whether** an edit moved performance and where cycles or allocations went (`sim`), reads the assembly diff (`inspect`) or hardware samples (`inspect --native`), edits the code, and proves the win on real hardware (`bench`)—from one `#[bench]` function, without reading a manual.

- **Hard for agents to fool themselves.** Fair comparisons, pinned inputs, loud failures, and explicit uncertainty (`~`, inconclusive) beat charts that hide drift.

## Bold Bets

- **Own the simulator (`SwoleSim`).** A same-ISA Rust binary translator beats wrapping Valgrind: 10–29× faster than Callgrind + heap passes on measured benchmark processes ([sim-backends](docs/sim-backends.md)), no Valgrind or GPL dependency, single-pass instruction/cycle/heap attribution, and total control over determinism. Fast simulation deletes layers of fragile result caching.
- **Agents first, humans second.** CLI flags, `--json`, refusal hints, `doctor`, and `skill` target autonomous loops. Only README and marketing target humans—visual, minimal prose.
- **Zero config, forever.** No `swole.toml`, baseline databases, or per-bench knobs. Infer behavior from the crate, git, and host; treat any needed knob as a UX bug.
- **Delete aggressively.** Cut features not pulling weight on real Rust codebases—even large ones—before complexity ossifies.

## Anti-Goals

Reject plans that pull `swole` toward:

- **Hosted services, accounts, or dashboards.** Run locally or in any CI; emit plain text and JSON.
- **Build systems, polyglot lint runners, or `hyperfine` clones.** `swole test` and `swole check` stay as shipped; do not replace Cargo/build caches, orchestrate polyglot linters, or time unbracketed shell commands and foreign runtimes (beyond bracketed `sim --program`).
- **General-purpose OS/kernel emulation.** `SwoleSim` runs Rust benchmarks fast and deterministically, not all of Linux or scripting runtimes. Leave AVX-512, multi-core scaling, and real hardware latency to `bench` and `inspect --native`.
- **Privileged OS heroics.** No `tracefs`/off-CPU tracing, uncore/RAPL leases, `isolcpus`/cpufreq mutation, Windows ETW brokers/DLL injection, macOS `kpc`, layout shufflers, or inline untimed blocks.
- **Extra modes, stateful caches, or clever guesses.** No third "quick" mode, persistent `sim` or noise-floor caches, Big-O fitting, `bisect` wrapper (use `git bisect run`), or git-diff benchmark guessing.
- **Speculative hardening and vanity work.** Prove value on real Rust codebases, not synthetic evals, extra doc formats, or hype checklists.
