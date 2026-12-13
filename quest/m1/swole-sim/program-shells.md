# [M] SwoleSim keeps one series across runs and checkouts whose setup stats files, and runs shell pipes

## Goal

Under SwoleSim, a benchmark whose setup stats a file or directory keeps one series across runs and checkouts, as it did under Valgrind. `swole sim --program` also runs a shell program that uses command substitution or a pipeline (`SWOLE_FIXTURE=$(cat *.list) ./bench`, `a | b`). Under SwoleSim today:

- SwoleSim hashes the whole `stat` result of any caller but the loader into the series ([observe.rs](/crates/cargo-swole/src/swolesim/observe.rs) `stat_value`). That includes device, inode, link count and timestamps. Two cases follow:
  - **Setup reads.** `std::fs::read` `statx`es the file it reads, so a benchmark whose setup reads a fixture gets a new series in every checkout, and whenever Git rewrites the file. That breaks comparisons between CI and a local checkout. Swole's integration test `hashes_the_variables_each_benchmark_reads_and_refuses_reads_inside_a_count` fails on its moved-checkout case.
  - **Program shells.** dash validates `$PWD` by `stat`ing it and `.`. A run that writes its output to the working directory moves that directory's timestamps, size and link count, so every run starts a new series. This breaks `counts_each_benchmark_a_program_brackets`, `repeats_a_count_that_reads_randomness_and_the_clock` and `simulates_caches_and_branches_exactly`.
- `pipe2` fails the run with `unsupported syscall 293`, as in `compares_a_base_with_every_change_in_the_working_tree_from_one_directory`.

All of this reproduces on `main` with `SWOLE_SIM_BACKEND=swolesim` ([kixel-ai/swole#343](https://github.com/kixel-ai/swole/pull/343)).

## Plan

- Pass pipes between guest processes to the host kernel: `pipe2`, `dup2`/`dup3`, and `read`/`write`/`close` on pipe descriptors. Their bytes are what the guest processes wrote, which is pinned already.
- The decision below settles which `stat` fields enter a series.

## Waiting

- Maintainer: Which fields of a `stat` that setup makes should enter a SwoleSim series? `std::fs::read` stats every fixture a setup reads, and dash stats the working directory. Inode and timestamps differ per checkout, and a directory's timestamps move whenever a run writes into it.
  - Type, permissions and file size only (Recommended) - device, inode, owner, link count, timestamps and a directory's size leave the series. An opened file's contents and a listed directory's entries (`getdents64`) already enter by digest. A setup that branches on a file's age or inode would count two ways in one series, which no benchmark setup plausibly does.
  - Directory identity only - a directory's device, inode, mode, owner and group enter, but its timestamps, size and link count do not, while a regular file keeps every field. This fixes `--program` shells, but every benchmark whose setup reads a fixture with `std::fs::read` still gets a new series per checkout.
  - Keep every field - document that a series splits per checkout for any setup that reads a file, and whenever a `--program` run writes into its working directory, and have the tests write elsewhere.

## Hosts

- linux - x86_64 Linux syscalls

## Related

- [Switch swole sim default to SwoleSim](/quest/m1/swole-sim/cutover.md) - blocked by this
