# [M] SwoleSim traps writes to writable and executable guest code

## Goal

SwoleSim runs guests that write to memory both writable and executable (self-modifying code and RWX JIT pages) by write-protecting each page with live translations, so a guest write traps, drops the translations made from that page, and retranslates cleanly, instead of failing the run with "writable and executable guest memory is unsupported" as it does since [PR #329](https://github.com/kixel-ai/swole/pull/329).

## Plan

Decided 2026-12-12 (maintainer, `/quest-run`): split out of [PR #329](https://github.com/kixel-ai/swole/pull/329)'s instruction fidelity work, after guest signal delivery lands, so one `SIGSEGV` dispatcher serves both (rejected: defining a shared hook beside the running runtime work; holding all of fidelity until runtime lands).

Implementation guidance:

- Keep each RWX page's host protection read-only while any translation made from it is live, and writable otherwise; `Mem` keeps the guest's logical protection.
- Handle the write fault in the one `SIGSEGV` dispatcher that runtime's guest signal delivery installs, distinguishing a write to a protected code page from a guest fault it delivers. The handler runs on an `SA_ONSTACK` translator sigaltstack and swaps FS to `State::dbt_fs` before touching translator state.
- Never abort a block mid-trace: a fault inside translated code must leave the trace buffer whole. For example, translate code on a logically `PROT_WRITE|PROT_EXEC` page as single-instruction blocks, so a faulting store ends its block with its trace complete.
- Unprotect and invalidate write-protected code pages before a syscall the dispatcher runs writes into a guest buffer on them (`read`, `getrandom`, and the rest), as the kernel would otherwise fail it with `EFAULT`.
- Test with `SWOLE_SIM_BACKEND=swolesim` fixtures that patch a running RWX function and that `read` into an RWX page, then call the result.

## Hosts

- linux - x86_64 Linux signal handling

## Required

- [SwoleSim threads, signals, and execve for --program](/quest/m1/swole-sim/runtime.md) - its `SIGSEGV` dispatcher and guest signal delivery
