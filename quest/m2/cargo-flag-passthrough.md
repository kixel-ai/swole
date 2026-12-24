# [S] Forward common Cargo selector flags directly and hint on others

## Goal

Agents and users can pass common Cargo benchmark-selection flags (`-p`/`--package`, `--bench`, `--features`, `--all-features`, `--no-default-features`, `--manifest-path`) directly to `swole sim`, `swole bench`, `swole inspect`, and `swole list` without needing `--`, while `-- <cargo args...>` continues to work unchanged and any other recognized Cargo flag produces a targeted one-line hint instead of a generic usage dump.

Non-goals: implicitly forwarding arbitrary unknown flags to Cargo (which would turn typos in swole flags into confusing Cargo errors); changing `swole test` or `swole check` flag parsing.

## Plan

Decided 2026-12-23 (maintainer, `/quest-plan`): ✅ forward the common Cargo selector flags (`-p`/`--package`, `--bench`, `--features`, `--all-features`, `--no-default-features`, `--manifest-path`) directly on `sim`, `bench`, `inspect`, and `list`, keep `--` for all remaining Cargo flags, and print a targeted hint for other Cargo flags (rejected: keeping `--` required for all Cargo flags with hints only).

Implementation guidance:

- In `crates/cargo-swole/src/lib.rs` (`Options::parse`, `list`, and `inspect::arguments` in `crates/cargo-swole/src/inspect.rs`):
  - Share one parser helper so `sim`, `bench`, `inspect`, and `list` accept the same forwarded Cargo selector flags in both space-separated (`-p kio`, `--package kio`, `--bench foo`, `--features a,b`, `--manifest-path path`) and `=` forms (`--package=kio`, `--bench=foo`, `--features=a,b`, `--manifest-path=path`, `-pkio` if standard), plus boolean `--all-features` and `--no-default-features`.
  - Append forwarded flags onto `options.cargo` in order (alongside any flags after `--`), preserving existing validation: e.g. `--program` still rejects Cargo args, and `compare.rs`'s `rebase` still handles `--manifest-path` cleanly since it reads `options.cargo`!
  - Double-check positional `<base>` / `<benchmark>` parsing on `sim`, `bench`, and `inspect` when a forwarded flag appears before or after the positional argument (e.g. `swole sim -p kio main`, `swole sim main -p kio`, `swole inspect -p kio foo main`, `swole list -p kio`).
  - For other common Cargo flags not in the forwarded set (e.g. `--target`, `--profile`, `--workspace`, `--locked`, `--offline`, `--frozen`, `--release`, `--jobs`/`-j` mismatch, `--lib`, `--bins`, `--examples`, `--all-targets`, `--exclude`, `-F`), fail with a concise actionable hint naming `--` (e.g. `unknown argument --target: pass Cargo flags after -- (for example: swole sim -- --target ...)`), rather than dumping the full `USAGE` wall.
- Update `USAGE`, `inspect`'s `USAGE`, and `docs/reference.md`.
- Add unit and integration tests covering direct `-p`/`--package`, `--bench`, `--features`, `--all-features`, `--no-default-features`, `--manifest-path` (both before and after `<base>`, and combined with `--`), `--program` rejection when Cargo selector flags are given, and the targeted hint on non-forwarded Cargo flags.

## Related

- [announce-swole](/quest/m2/announce-swole.md)
- [agent-skill](/quest/m2/agent-skill.md)
- [cli-json-stdout](/quest/m2/cli-json-stdout.md)
