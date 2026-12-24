# [S] Ship an installable agent skill and trim README to public commands

## Goal

Coding agents can load a single authoritative `swole` skill either from the repository (`skills/swole/SKILL.md`, compatible with `skills` installers) or directly from the CLI (`swole skill`), and `README.md` focuses strictly on swole's public benchmarking surface without advertising the temporary `swole test` / `swole check` bridge.

Non-goals: removing `swole test` or `swole check` from the CLI or `docs/reference.md` (tracked in [retire-swole-test](/quest/m2/retire-swole-test.md)); adding interactive skill installers or config files.

## Plan

Decided 2026-12-23 (maintainer, `/quest-plan`):

- ✅ Ship `skills/swole/SKILL.md` in the repository AND embed that exact file via `include_str!` as `swole skill` so there is one source of truth across skill installers and standalone CLI users (rejected: repo `SKILL.md` only; CLI `swole skill` only).
- ✅ Remove internal `swole test` and `swole check` rows from `README.md`'s public Commands table ahead of announcement while keeping them documented in `docs/reference.md` and `swole --help` until [retire-swole-test](/quest/m2/retire-swole-test.md) retires them.

Implementation guidance:

- Create `skills/swole/SKILL.md` (with standard YAML frontmatter `name: swole` and concise `description`) covering the full agent loop concisely:
  - Installing (`cargo binstall cargo-swole` / `cargo install --locked cargo-swole`, `cargo add --dev swole`) and checking host capability (`swole doctor --json`).
  - Writing `#[bench]` functions (`args`, `setup`, `before`/`after`, `bytes`/`items`, `Iterations`, `swole::Counter`, `harness = false`, `--program` for non-Rust binaries) and migrating from Criterion/Divan.
  - Measuring, iterating, and diagnosing (`swole sim [<base>]`, `swole inspect [--native] <bench> [<base>]`, `swole bench [<base>]`, reading `~` sampled intervals and `unresolved` verdicts, `-- -p <pkg>` / selector flags, and `git bisect` with `--report`).
- Embed `skills/swole/SKILL.md` in `crates/cargo-swole` via `include_str!` (ensure `Cargo.toml` packaging includes it—verify `cargo package --list -p cargo-swole`—or place the canonical copy where Cargo packages it cleanly and test `cargo package --no-verify`!) and expose `swole skill` printing it to stdout (no extra flags, exits 0; refuses unexpected arguments). Update `USAGE` and `docs/reference.md`.
- Update `README.md`:
  - Point agents to `swole skill` and `skills/swole/SKILL.md` (including `npx skills add kixel-ai/swole` if appropriate, or `swole skill` directly).
  - Drop `swole test` and `swole check` from the public `## Commands` table so external adopters don't build on commands slated for removal.
- Streamline `docs/agent-workflow.md` so it links to `skills/swole/SKILL.md` / `swole skill` rather than maintaining a drifting duplicate playbook.
- Add integration tests verifying `swole skill` prints the embedded `SKILL.md` verbatim, exits 0, and `cargo package --list -p cargo-swole` includes the skill file cleanly.

## Related

- [announce-swole](/quest/m2/announce-swole.md)
- [retire-swole-test](/quest/m2/retire-swole-test.md)
- [cli-json-stdout](/quest/m2/cli-json-stdout.md)
- [cargo-flag-passthrough](/quest/m2/cargo-flag-passthrough.md)
