# [M] SwoleSim runs program shells with pipes, repeatably

## Goal

`swole sim --program` runs a shell program that uses command substitution or a pipeline (`SWOLE_FIXTURE=$(cat *.list) ./bench`, `a | b`), and two runs of the same program in the same directory share one series, as under Valgrind. Under SwoleSim today:

- `pipe2` fails the run with `unsupported syscall 293` (swole's integration test `compares_a_base_with_every_change_in_the_working_tree_from_one_directory`).
- Every run starts a new series: dash validates `$PWD` by `stat`ing it and `.`, SwoleSim hashes the whole `stat` result of any caller but the loader into the series ([observe.rs](/crates/cargo-swole/src/swolesim/observe.rs) `stat_value`), and the directory's timestamps, size, and link count move as soon as a run writes its output there (`counts_each_benchmark_a_program_brackets`, `repeats_a_count_that_reads_randomness_and_the_clock`, `simulates_caches_and_branches_exactly`). Reproduced on `main` with `SWOLE_SIM_BACKEND=swolesim` ([kixel-ai/swole#343](https://github.com/kixel-ai/swole/pull/343)).

## Plan

- Pipes between guest processes: `pipe2`, `dup2`/`dup3`, and `read`/`write`/`close` on pipe descriptors, passed to the host kernel, since a pipe's bytes are what the guest processes wrote, which are pinned already.
- Which `stat` fields of a directory enter a series is the decision below.

## Waiting

- Maintainer: Which fields of a `stat` that setup makes of a directory should enter a SwoleSim series, given that dash stats the working directory, whose timestamps move whenever a run writes there?
  - Identity only (Recommended) - a directory's device, inode, mode, owner, and group enter the series; its timestamps, size, and link count do not, since listing it (`getdents64`) already hashes what it holds, and a regular file keeps every field
  - No timestamps anywhere - every file's and directory's timestamps leave the series, which also stops a setup that stats its own fixture files from splitting series, but lets a program that branches on a file's age count two ways in one series
  - Keep every field - document that a `--program` run splits its series whenever it writes into its working directory, and have the tests write elsewhere

## Hosts

- linux - x86_64 Linux syscalls

## Related

- [Switch swole sim default to SwoleSim](/quest/m1/swole-sim/cutover.md) - blocked by this
