# [M] Fix the tests failing main's push Check

## Goal

Make `check.yml`'s `check` and `windows` jobs pass on `main` again: 26 of its last 40 push runs failed, through at least [bbf94d6](https://github.com/kixel-ai/swole/commit/bbf94d6) and [211a777](https://github.com/kixel-ai/swole/actions/runs/49095622826). On the GitHub-hosted x86-64 runner, and on `azure-x64` at [8fd75e2](https://github.com/kixel-ai/swole/commit/8fd75e2), both hosts with AVX-512:

- `run::swolesim_repeats_and_measures_heap_in_one_pass`: the `overflow` benchmark's guest dies of SIGSEGV (`signal 11 at 0x10002024fe18 accessing 0x20000001bff8`) where the test expects Rust's stack-overflow abort (`has overflowed its stack`, signal 6).
- `run::swolesim_names_the_cpu_features_it_hides`: the list of hidden features (`rdrand`, `avx512*`, `amx-*`, `avx10.1`) fails the assertion at `run.rs:4185`.
- `inspect::swolesim_costs_each_line_and_instruction_the_same_each_run` fails at `inspect.rs:202`.

On Windows, `inputs::test::hashes_metadata_setup_saw_only_of_paths_the_run_and_its_checkout_do_not_own` escapes `\etc\hosts` where it expects `/etc/hosts`.

## Plan

Reproduce each on `azure-x64` (and `ssh windows` for the last), find the culprit commit by bisecting the push runs, and fix the root cause, without loosening an assertion or skipping a host.

## Related

- [kixel-ai/swole#361](https://github.com/kixel-ai/swole/pull/361) - found these while verifying a filtered `just test`
