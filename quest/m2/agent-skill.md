# [S] Ship an installable agent skill and trim README to public commands

## Goal

Coding agents can load a single authoritative `swole` skill either from the repository (`skills/swole/SKILL.md`, compatible with `skills` installers) or directly from the CLI (`swole skill`), and `README.md` focuses strictly on swole's public benchmarking surface without advertising the temporary `swole test` / `swole check` bridge.

Non-goals: removing `swole test` or `swole check` from the CLI or `docs/reference.md` (tracked in [retire-swole-test](/quest/m2/retire-swole-test.md)); adding interactive skill installers or config files.

## Plan

Decided 2026-12-23 (maintainer, `/quest-plan`):

- ✅ Ship `skills/swole/SKILL.md` in the repository AND embed that exact file via `include_str!` as `swole skill` so there is one source of truth across skill installers and standalone CLI users (rejected: repo `SKILL.md` only; CLI `swole skill` only).
- ✅ Remove internal `swole test` and `swole check` rows from `README.md`'s public Commands table ahead of announcement while keeping them documented in `docs/reference.md` and `swole --help` until [retire-swole-test](/quest/m2/retire-swole-test.md) retires them.

Decided 2026-12-25 (maintainer, `/quest-plan`, delegated reconciliation): ✅ author `skills/swole/SKILL.md` after the pre-announcement harness API and CLI quests settle so the embedded `swole skill` teaches the final `#[bench]` surface (`each`, `self_timed`, `with_bytes`/`with_items`, `Counter::max`/units, `swole::black_box`) and final CLI (`-p`/`--bench`/`--features`, `--filter`, `--json`) while keeping [inspect-iced-x86-disasm](/quest/m2/inspect-iced-x86-disasm.md) independent of the announcement gate per [#449](https://github.com/kixel-ai/swole/pull/449) (rejected: embedding pre-breaking syntax and immediately rewriting `SKILL.md`).

Implementation guidance:

- Create `skills/swole/SKILL.md` (with standard YAML frontmatter `name: swole` and concise `description`) covering the full agent loop concisely:
  - Installing (`cargo binstall cargo-swole` / `cargo install --locked cargo-swole`, `cargo add --dev swole`) and checking host capability (`swole doctor --json`).
  - Writing `#[bench]` functions (`args`, `setup`, `before`/`after`, `each`, `bytes`/`items` including constants and `swole::with_bytes`/`with_items`, `#[bench(self_timed)]` with `Iterations`, `swole::Counter` including `Counter::max` and units, `swole::black_box`, `tokio::runtime::Builder::new_current_thread()` for exact async `sim` counts, `harness = false`, `--program` for non-Rust binaries) and migrating from Criterion/Divan.
  - Measuring, iterating, and diagnosing (`swole sim [<base>]`, `swole inspect [--native] <bench> [<base>]`, `swole bench [<base>]`, direct `-p`/`--bench`/`--features` selectors, `--filter` / `--benchmarks`, `--json` / `--report`, reading `~` sampled intervals and `unresolved` verdicts, and `git bisect` with `--allow-missing`).
- Embed `skills/swole/SKILL.md` in `crates/cargo-swole` via `include_str!` (ensure `Cargo.toml` packaging includes it—verify `cargo package --list -p cargo-swole`—or place the canonical copy where Cargo packages it cleanly and test `cargo package --no-verify`!) and expose `swole skill` printing it to stdout (no extra flags, exits 0; refuses unexpected arguments). Update `USAGE` and `docs/reference.md`.
- Update `README.md`:
  - Point agents to `swole skill` and `skills/swole/SKILL.md` (including `npx skills add kixel-ai/swole` if appropriate, or `swole skill` directly).
  - Drop `swole test` and `swole check` from the public `## Commands` table so external adopters don't build on commands slated for removal.
- Streamline `docs/agent-workflow.md` so it links to `skills/swole/SKILL.md` / `swole skill` rather than maintaining a drifting duplicate playbook.
- Add integration tests verifying `swole skill` prints the embedded `SKILL.md` verbatim, exits 0, and `cargo package --list -p cargo-swole` includes the skill file cleanly.

## Required

- [lazy-throughput-setup](/quest/m2/lazy-throughput-setup.md) - settles constant `bytes`/`items` with `args` and `swole::with_bytes`/`with_items` documented in `SKILL.md`
- [each-handoff-self-timed](/quest/m2/each-handoff-self-timed.md) - settles `each = prepare` and `#[bench(self_timed)]` documented in `SKILL.md`
- [counter-max-units-const](/quest/m2/counter-max-units-const.md) - settles `Counter::max` and typed units documented in `SKILL.md`
- [rustdoc-and-black-box](/quest/m2/rustdoc-and-black-box.md) - adds `swole::black_box` documented in `SKILL.md`
- [cargo-flag-passthrough](/quest/m2/cargo-flag-passthrough.md) - settles direct `-p`/`--bench`/`--features` flags documented in `SKILL.md`
- [inline-filter-target-prune](/quest/m2/inline-filter-target-prune.md) - adds `--filter` and `--benchmarks -` documented in `SKILL.md`
- [cli-json-stdout](/quest/m2/cli-json-stdout.md) - adds `--json` stdout documented in `SKILL.md`

## Related

- [announce-swole](/quest/m2/announce-swole.md)
- [retire-swole-test](/quest/m2/retire-swole-test.md)
