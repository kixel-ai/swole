# [S] SwoleSim shows every launch the same path

## Goal

A `sim` guest sees the same bytes for its own path on every run: today `argv[0]`, `AT_EXECFN`, `/proc/self/exe`, `/proc/self/maps`, and `/proc/self/cmdline` name the launch's `/tmp/swole-<runner pid><counter>/<name>`, as long on every run but with digits that differ, so code that compares, hashes, or parses its own path can count differently across runs, checkouts, and hosts that share a fingerprint. Found while serving the guest's own command line ([kixel-ai/swole#369](https://github.com/kixel-ai/swole/pull/369)).

## Plan

Show the guest one fixed path, such as `/tmp/swole-0000000000000000/<name>`, wherever SwoleSim reports its own image (the initial stack, auxv, `readlink` of `/proc/self/exe`, its maps, its command line), and resolve that path back to the launch's real one where the guest uses it (`execve`, `open`, `access`), failing loudly on any other use. A `--program` shell's own arguments stay the caller's.

Decided 2026-12-13 (maintainer, /quest-run): ✅ pin one fixed launch path (rejected: keep the per-run path), since `sim` pins whatever can move a count.

## Hosts

- linux - x86_64 Linux syscalls
