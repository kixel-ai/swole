# [S] Report unpinned measured inputs in swole inspect

## Goal

`swole inspect` reads and validates the preload input trace (`inputs::Trace::read`) before discarding its scratch directory: if the trace is missing, corrupt, or truncated (`full` or `_exit`), `inspect` fails loudly; if a measured call made unpinned environment or filesystem reads (or left no measured window), `inspect` still prints the diagnostic profile (so users can locate the offending hotspot) with a prominent top warning banner naming each measured read and marking the counts input-dependent.

Non-goals: changing `swole sim`'s fail-closed rules on unpinned measured reads.

## Plan

Decided 2026-12-01 (maintainer, `/quest-import`, [kixel-ai/swole#116](https://github.com/kixel-ai/swole/issues/116)):

- ✅ Read and validate the preload input trace in `swole inspect` before deleting its scratch directory (rejected: leaving `inspect` without input-trace checks).
- ✅ Print the diagnostic profile with a prominent top warning banner naming each unpinned measured read (or missing window) and marking counts input-dependent, matching `inspect`'s existing `threaded` and `!watched` banners (`crates/cargo-swole/src/inspect.rs:472-481`), while still failing loud on corrupt or truncated traces (`Trace::read` errors) (rejected: failing loud on any measured read in `inspect`, which would block using `inspect` to find where an unexpected `getenv` or `stat` occurred).

Culprit: [kixel-ai/swole#55](https://github.com/kixel-ai/swole/pull/55) (`crates/cargo-swole/src/inspect.rs:160-164` ran `profile()` under `preload::sim()`, which already writes `work/0/inputs.<pid>`, and deleted `work` without calling `inputs::Trace::read`).

- In `crates/cargo-swole/src/inspect.rs:160-164`, call `inputs::Trace::read(&work.join("0"), &pids, &job.label)?` before removing `work`, so corrupt/missing/overflowed (`full`) traces fail loudly.
- Store `measured` reads (`BTreeSet<String>`) and `window: bool` on `Side`.
- In `render()` (`inspect.rs:472-481`), apply the two conditions separately, matching `sim`'s own check at `crates/cargo-swole/src/lib.rs:1223`:
  - Print the missing-window warning banner ONLY when `!side.threaded && side.watched && !side.window` (never on unwatched CodSpeed-crate benchmarks, whose `side.watched` is `false` and `side.window` is always `false`).
  - Print the unpinned measured-read warning banner ONLY when `!side.threaded && !side.measured.is_empty()`, naming each measured read and stating that the counts depend on host environment or files and can move between runs.
- Add tests in `crates/cargo-swole/tests/inspect.rs` covering an ordinary clean benchmark (no banner), a benchmark reading `std::env::var` inside the measured call (profile prints with the warning banner naming the variable and marking counts input-dependent), an unwatched (`!side.watched`) case (no false missing-window banner), and a corrupt/truncated trace failing loudly.

## Hosts

- linux - `swole inspect` runs under Linux Valgrind and `preload::sim()`

## Closes

- [#116](https://github.com/kixel-ai/swole/issues/116)
