# [M] Build a 5-task cold-start LLM evaluation harness

## Goal

Maintainers can objectively measure whether `README.md`, `/llms.txt`, `skills/swole/SKILL.md`, `docs.rs`, and CLI errors let a fresh coding agent adopt `swole` without hallucinations via a self-contained 5-task evaluation suite under `evals/cold-start/` (excluded from the Cargo workspace and `just ci`) with deterministic local graders, verified gold reference solutions, and a pluggable CLI agent runner.

Non-goals: calling external LLM APIs in `just ci` or merge-queue runs; using subjective LLM-as-a-judge grading; coupling the harness to a single model or vendor CLI.

## Plan

Decided 2026-12-25 (maintainer, `/quest-plan`): ✅ ship a 5-task cold-start eval harness under `evals/cold-start/` with deterministic Rust/shell graders and verified reference gold solutions, run on demand with any pluggable agent CLI (`AGENT_CMD`) and excluded from `just ci` (rejected: adding live LLM API calls to CI; relying on ad-hoc manual spot checks of docs changes).

Decided 2026-12-25 (maintainer, `/quest-plan`, delegated reconciliation): ✅ require [llms-txt-cookbook-migration](/quest/m2/llms-txt-cookbook-migration.md) and [cli-help-and-hints](/quest/m2/cli-help-and-hints.md) (which transitively wait on `agent-skill`, `runnable-demo-and-readme`, `report-json-schemas`, and all breaking harness/CLI/disasm quests) so the eval grades the real cold-start docs and its gold reference solutions target the final `m2` API (rejected: authoring eval fixtures and gold solutions before `/llms.txt`, `SKILL.md`, CLI hints, and the settled `#[bench]` API exist).

Implementation guidance:

- **Five self-contained fixture tasks (`evals/cold-start/tasks/01..05/`):**
  1. `01-first-bench`: add `swole` to a minimal crate with `parse_csv`, configure `[[bench]] harness = false`, write a parameterized benchmark for `[16, 256, 4096]` rows with `bytes` throughput, and pass `swole list` + `swole sim`.
  2. `02-async-and-stateful`: benchmark an async Tokio loopback echo (`Builder::new_current_thread()` -> exact `threaded: false` in `sim --json`/`--report`) and a reusable-buffer encoder returning `usize` (`window: "sample"` in `bench HEAD --json`/`--report`, zero unpinned-read errors).
  3. `03-diagnose-regression`: given a 2-commit fixture with a seeded per-item `String` allocation and strided cache regression, diagnose via `swole sim HEAD~1` + `swole inspect`, fix both, and prove improvement on `swole sim HEAD~1`.
  4. `04-bisect-script`: write a `git bisect run` script using `swole sim --benchmarks ... --allow-missing --json` (or `--report`) checking `head["estimated cycles"]` that exits `0` (good), `1` (bad), or `125` (failed run, missing benchmark, or `~` `lower`/`upper` interval straddling the cutoff), graded deterministically against canned + live report fixtures.
  5. `05-criterion-migration-counter`: migrate a 4-bench Criterion file (`iter`, `iter_batched`, `Throughput::Bytes`, custom loop count) to `swole` with a validly named `swole::Counter` added only inside the measured body.
- **Deterministic graders & gold solutions (`evals/cold-start/grade.sh`, `gold/`):**
  - Each task has a strict local grader verifying exit status, `swole sim`/`bench` JSON reports, exactness (`threaded == false` where required), window type, throughput presence, and counter accuracy.
  - Ship reference gold patches under `evals/cold-start/gold/` (using the settled `m2` harness/CLI API) and a `evals/cold-start/check-gold.sh` script that applies each gold solution to a temp copy and verifies all 5 graders pass against the workspace's `swole` binary (proving the eval harness itself has no broken fixtures or graders).
- **Pluggable agent runner (`evals/cold-start/run.sh`, `evals/cold-start/README.md`):**
  - Copies each task into a clean temporary directory exposing only the prompt and selected repo docs (`README.md`, `llms.txt`, `skills/swole/SKILL.md`), invokes `$AGENT_CMD`, runs `grade.sh`, and prints a Markdown summary table of `pass@1`, failed CLI calls, compile retries, and unintended `~`/`unresolved` verdicts.
  - Ensure `evals/` is excluded from Cargo workspace discovery and `just ci` stays unchanged.

## Required

- [llms-txt-cookbook-migration](/quest/m2/llms-txt-cookbook-migration.md) - ships `/llms.txt` and `docs/cookbook.md` (and transitively `skills/swole/SKILL.md`, `README.md`, and final harness/CLI/JSON surface) evaluated by this harness
- [cli-help-and-hints](/quest/m2/cli-help-and-hints.md) - ships per-subcommand `--help` and cold-start error hints evaluated by this harness
