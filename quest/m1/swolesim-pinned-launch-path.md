# [S] SwoleSim shows every launch the same path

## Goal

A `sim` guest sees the same bytes for its own path on every run: today `argv[0]`, `AT_EXECFN`, `/proc/self/exe`, `/proc/self/maps`, and `/proc/self/cmdline` name the launch's `/tmp/swole-<runner pid><counter>/<name>`, as long on every run but with digits that differ, so code that compares, hashes, or parses its own path can count differently across runs, checkouts, and hosts that share a fingerprint. Found while serving the guest's own command line ([kixel-ai/swole#369](https://github.com/kixel-ai/swole/pull/369)).

## Plan

Show the guest one fixed path, such as `/tmp/swole-0000000000000000/<name>`, wherever SwoleSim reports its own image (the initial stack, auxv, `readlink` of `/proc/self/exe`, its maps, its command line), and resolve that path back to the launch's real one where the guest uses it (`execve`, `open`, `access`), failing loudly on any other use. A `--program` shell's own arguments stay the caller's.

## Waiting

- Maintainer: Should `sim` show every guest one fixed launch path in place of the per-run `/tmp/swole-<16 hex digits>/<name>` it sees today (same length, differing digits)?
  - Pin it (Recommended) - AGENTS.md has `sim` pin whatever can move a count; costs translating that path back wherever the guest uses it
  - Keep the per-run path - simpler; a count moves only for code that reads its own path's digits, which the reference documents

## Hosts

- linux - x86_64 Linux syscalls
