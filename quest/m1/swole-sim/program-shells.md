# [M] SwoleSim keeps one series across runs and checkouts whose setup stats files, and runs shell pipes

## Goal

Under SwoleSim, a benchmark whose setup stats a file or directory keeps one series across runs and checkouts, as it did under Valgrind. `swole sim --program` also runs a shell program that uses command substitution or a pipeline (`SWOLE_FIXTURE=$(cat *.list) ./bench`, `a | b`). Under SwoleSim today:

- SwoleSim hashes the whole `stat` result of any caller but the loader into the series ([observe.rs](/crates/cargo-swole/src/swolesim/observe.rs) `stat_value`). That includes device, inode, link count and timestamps. Two cases follow:
  - **Setup reads.** `std::fs::read` `statx`es the file it reads, so a benchmark whose setup reads a fixture gets a new series in every checkout, and whenever Git rewrites the file. That breaks comparisons between CI and a local checkout. Swole's integration test `hashes_the_variables_each_benchmark_reads_and_refuses_reads_inside_a_count` fails on its moved-checkout case.
  - **Program shells.** dash validates `$PWD` by `stat`ing it and `.`. A run that writes its output to the working directory moves that directory's timestamps, size and link count, so every run starts a new series. This breaks `counts_each_benchmark_a_program_brackets`, `repeats_a_count_that_reads_randomness_and_the_clock` and `simulates_caches_and_branches_exactly`.
- `pipe2` fails the run with `unsupported syscall 293`, as in `compares_a_base_with_every_change_in_the_working_tree_from_one_directory`.

All of this reproduces on `main` with `SWOLE_SIM_BACKEND=swolesim` ([kixel-ai/swole#343](https://github.com/kixel-ai/swole/pull/343)).

## Plan

Decided 2026-12-12 (maintainer, `/quest-run`, approving the coordinator's recommendation): ✅ only a `stat`'s file type, permissions and file size enter a SwoleSim series; device, inode, owner, link count, timestamps and a directory's size leave it, while an opened file's contents and a listed directory's entries (`getdents64`) keep entering by digest (rejected: directory identity only, which still splits every `std::fs::read` fixture series per checkout; keeping every field and documenting the split).

- Pass pipes between guest processes to the host kernel: `pipe2`, `dup2`/`dup3`, and `read`/`write`/`close` on pipe descriptors. Their bytes are what the guest processes wrote, which is pinned already.
- Hash only type, permissions and size from each `stat`-family result setup makes, so a series holds across runs and checkouts, including `--program` shells that stat their working directory.
- Drop the digest of a path the checkout, the invocation directory or scratch owns, as [inputs.rs](/crates/cargo-swole/src/inputs.rs) drops those paths' other calls under Valgrind, which needs the digest to carry its path. A fixture's permissions follow each host's umask, so hashing them would split a CI series from a local one.

## Hosts

- linux - x86_64 Linux syscalls

## Related

- [Switch swole sim default to SwoleSim](/quest/m1/swole-sim/cutover.md) - blocked by this
