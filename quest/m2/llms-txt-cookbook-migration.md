# [M] Ship /llms.txt, cookbook, migration guide, CI guide, and reference TOC

## Goal

Fresh coding agents and migrating Rust engineers can adopt `swole` on the first try without hallucinating APIs, CLI flags, or JSON keys: the repository ships `/llms.txt` with a zero-hallucination cheat sheet, CI-compiled `docs/cookbook.md` recipes, side-by-side `docs/migrating.md` guides (Criterion, Divan, gungraun/CodSpeed), a copy-paste zero-config GitHub Actions workflow (`docs/ci.md`), and a reorganized `docs/reference.md` with a Table of Contents that leads with benchmarking rather than the temporary `swole test`/`check` bridge.

Non-goals: duplicating [agent-skill](/quest/m2/agent-skill.md)'s `skills/swole/SKILL.md` / `swole skill` command or [report-json-schemas](/quest/m2/report-json-schemas.md)'s formal JSON Schema files.

## Plan

Decided 2026-12-25 (maintainer, `/quest-plan`): ✅ ship `/llms.txt`, `docs/cookbook.md`, `docs/migrating.md`, `docs/ci.md`, and `docs/reference.md` TOC/reorganization in one independent documentation quest so agents fetching repo docs directly have a tight zero-hallucination entry point complementing `skills/swole/SKILL.md` (rejected: duplicating the full `docs/reference.md` prose into `/llms.txt`; leaving `swole test` ahead of benchmarking in `docs/reference.md`).

Implementation guidance:

- **`/llms.txt`:**
  - Follow the `llmstxt.org` structure: concise H1/summary, curated links to `skills/swole/SKILL.md`, `docs/cookbook.md`, `docs/migrating.md`, `docs/ci.md`, `docs/schemas/`, and `docs/reference.md`, followed by a tight zero-hallucination cheat sheet covering:
    - Required `Cargo.toml` (`[[bench]] name = "..."; harness = false`) and `fn main() { swole::main(); }`.
    - Exact `#[bench(...)]` option grammar, `swole::Counter` naming rules (`[a-z0-9_]`, `<= 28` bytes, no reserved names, measured body only), and `black_box` usage.
    - Exact CLI syntax (`<base>` is a git commit; `--benchmarks <file>` takes exact `swole list` IDs; `--report` vs `--out`; run `swole` rather than `cargo swole` when `CAP_PERFMON` is granted; standalone `sim` truncates stdout past 50 benchmarks without `--all-details`).
    - Compact **Allowed vs Forbidden in `sim`** table: pinned clock/RNG/loopback TCP & UDP (`127.0.0.1`, `::1`)/`io_uring` are allowed in the measured body; host env vars and host file reads must move to `setup` (where they enter the benchmark's `env` hash); non-loopback network sockets are unsupported anywhere in `sim` (including `setup` — use emulated loopback in `sim`, or measure real networking with `swole bench`); async Tokio benchmarks should use `Builder::new_current_thread()` for exact non-`~` counts.
    - Exact `--report` JSON key cheat sheet (noting spaces/colons such as `head["estimated cycles"]`, `head["LL MPKI"]`, `head["instructions:u"]`, `head["CPUs busy"]`, `head.alloc_count`, `change.verdict`, and `lower`/`upper` on `~` sampled entries).
- **`docs/cookbook.md`:**
  - Six concise, copyable recipes (compile-checked via doc tests or a small integration compile test so snippets never rot):
    1. Parameterized benchmark with `args` and `bytes`/`items` throughput.
    2. Mutable reusable fixture (`setup` + `before = Vec::clear`) vs per-call value, explicitly explaining `Window::Sample` vs `Window::Call` (`Drop` return types and `unresolved` verdicts).
    3. Async Tokio loopback benchmark with `Builder::new_current_thread()` producing exact `sim` counts vs multi-thread `~` caveats.
    4. Custom `swole::Counter` and self-timed `Iterations -> Duration`.
    5. External/FFI program benchmarking with `swole sim --build ... --program ...`.
    6. Reading `--report` in `jq`/Python and writing a `git bisect run` script handling `~` (`lower`/`upper`) and `--allow-missing`.
- **`docs/migrating.md` and `docs/ci.md`:**
  - Side-by-side before/after diffs for **Criterion** (`criterion_group!`, `iter`, `iter_batched`, `BenchmarkId`, `Throughput`), **Divan** (`#[divan::bench(args = ...)]`, `Bencher::with_inputs`, dropping `AllocProfiler`), and **gungraun (iai-callgrind) / CodSpeed** (dropping Valgrind / SaaS config).
  - Copy-paste ~10-line zero-config GitHub Actions workflow in `docs/ci.md` installing via `cargo binstall -y cargo-swole` and writing `swole sim origin/main` Markdown tables into `$GITHUB_STEP_SUMMARY` (plus caching `target/` and `~/.cache/swole`).
- **`docs/reference.md` reorganization:**
  - Add a compact Table of Contents near the top.
  - Move `## Test` and `## Check` below the benchmarking sections (with a one-line bridge note) so benchmarking readers reach `## What it counts` immediately.
  - Verify all intra-doc anchor links and `just ci` pass.

## Related

- [agent-skill](/quest/m2/agent-skill.md) - ships `skills/swole/SKILL.md` and `swole skill`
- [report-json-schemas](/quest/m2/report-json-schemas.md) - ships `docs/schemas/` linked from `/llms.txt`
- [runnable-demo-and-readme](/quest/m2/runnable-demo-and-readme.md) - links `/llms.txt` and `docs/migrating.md` from `README.md`
- [cold-start-llm-eval](/quest/m2/cold-start-llm-eval.md) - empirically tests these docs against fresh agents
- [retire-swole-test](/quest/m2/retire-swole-test.md) - later removes the demoted `## Test`/`## Check` sections
