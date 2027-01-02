# [S] Fix static benchmark guest SIGSEGV during listing on azure-arm

## Goal

Find and fix the root cause of `run::bench_refuses_a_static_executable_in_the_heap_pass` deterministically dying with `SIGSEGV` while listing benchmarks on `azure-arm` (`aarch64` Linux 6.18 under `nix develop .#ci`), so full `cargo test` passes cleanly on `azure-arm` without explaining away a red test on every ARM validation run.

Non-goals: skipping or loosening the static-executable refusal test on AArch64; adding retries or signal workarounds.

## Plan

Decided 2027-01-01 (orchestrator, `/quest-plan` after physics and root-cause audit):

- ✅ Track `#644` as its own `[S]` `aarch64` quest so x86-64 CI fixes land immediately while `azure-arm` diagnoses and fixes the root cause natively (rejected: ignoring the `azure-arm` failure; bundling an `aarch64`-only investigation into an x86-64 quest).

Implementation steps:

1. **Reproduce and isolate root cause on `azure-arm`:**
   - Reproduce with `nix develop .#ci --command cargo test --locked -p cargo-swole --test integration -- bench_refuses_a_static`.
   - Capture the faulting binary, linker flags, backtrace / faulting instruction (e.g., `gdb`/`strace`/coredump), and compare against `ubuntu-24.04-arm` (where the test passes) to determine whether the fault comes from static glibc/musl linkage, Nix `crt*`/toolchain flags, `LD_PRELOAD`/launch padding, or target triple/CPU feature mismatch.

2. **Fix the root cause cleanly:**
   - Fix the underlying bug in the fixture build, `cargo-swole` launch/listing path, or Nix dev-shell toolchain configuration (never skipping the test or weakening the refusal assertion).

3. **Verify:**
   - Confirm `bench_refuses_a_static_executable_in_the_heap_pass` reaches and asserts the expected static-executable refusal reliably on `azure-arm` and passes `nix develop --command quest gate just ci` on both `azure-arm` and x86-64 Linux.

## Hosts

- linux
- aarch64

## Closes

- [#644](https://github.com/kixel-ai/swole/issues/644) - fix deterministic static guest `SIGSEGV` during benchmark listing on `azure-arm`
