# [M] Fix bench metric honesty, lifecycle/core/Windows/harness bugs, and expand Monte Carlo proofs

## Goal

Close every verified metric-honesty, signal-safety, core-selection, Windows, harness, and `mbx` remote-cache bug in `swole bench` / `swole` / `swole-macros`, and expand `bench/stats.rs`'s Monte Carlo proofs beyond a single symmetric Uniform null distribution.

Non-goals: changing `SWOLE_PROTOCOL`, breaking the public `#[bench]` API, or adding new `bench` modes/config knobs.

## Plan

1. **Label context switches with `spread` (`~`) instead of exact (`crates/cargo-swole/src/bench/mod.rs:630-650`):**
   - Track `(min, max)` and attach `measure.spread` for `"voluntary switches"` and `"involuntary switches"` in `usage()`, so fluctuating scheduler switches are never rendered without `~` or compared by exact equality in `metrics::held()`.
2. **Fix `Verdict::unresolved_reason()`, HPET detection, clock-overhead pinning, and counter-pass staging (`crates/cargo-swole/src/bench/stats.rs`, `bench/mod.rs`):**
   - Return `Some(UnresolvedReason::TimerChanged)` for `(TimingWindow::Own, Sample | Call(_))` in `Verdict::unresolved_reason()` (`bench/stats.rs:766-783`).
   - Add Linux `"hpet"` coarse clocksource tick detection alongside `"acpi_pm"` (`bench/stats.rs:378-386`).
   - Probe `clock_overhead_ns()` after `cores::reserve()` pins the benchmark CPU (`bench/mod.rs:48-55, 129`), and stage `bench::counted()` binaries through `Launch::native` (`bench/mod.rs:960`) so concurrent relinks cannot cause `ETXTBSY` or mixed binaries across `SAMPLES`.
3. **Fix core selection, lifecycle signal safety, and `mbx` remote cache (`crates/cargo-swole/src/cores.rs`, `lifecycle.rs`, `mbx.rs`, `perf.rs`):**
   - `cores.rs:64-100`: prefer any allowed CPU in `/sys/devices/system/cpu/isolated` in `reserve()` (not only when the highest-numbered allowed CPU happens to be isolated), and fall back to Arm `cpu_capacity` in `performance()` when PMU access is unavailable.
   - `lifecycle.rs:19-44, 112-127`: save/restore `errno` inside `signals::interrupt`, and keep Ctrl-C working for both `swole bench --benchmarks -` (`lifecycle::block` over stdin, where `std::io::Read::read_to_string` retries `EINTR`) and `lifecycle::lock` (`flock`), without leaving registered child process groups orphaned: either keep `SIG_DFL` toggling strictly guarded to when no child process groups are registered, or replace both waits with explicit `poll` on the wake pipe + non-blocking `try_lock`/stdin read.
   - `mbx.rs:395-400`: accept HTTP `412 Precondition Failed` in `Remote::put_action_result` (matching `put_blob`, since both send `if-none-match: *`) so concurrent writers do not trip the circuit breaker.
   - `perf.rs:498-532`: reject conflicting `Record::Libc` lines and attach `libc` independently of record ordering in `perf::readings()`.
4. **Fix Windows, harness ELF libc resolution, and macro bugs (`crates/cargo-swole/src/windows.rs`, `crates/swole/src/{windows.rs, perf.rs}`, `crates/swole-macros/src/lib.rs`):**
   - `crates/cargo-swole/src/windows.rs:344-368`: validate `offset + size_of::<SYSTEM_CPU_SET_INFORMATION>() <= len as usize` and `info.Type == CpuSetInformation` before reading `info.Anonymous.CpuSet`.
   - `crates/swole/src/windows.rs:202-204`: guard `Usage::add_since()` subtractions with checked/saturating arithmetic (matching Unix `rusage.rs`) so non-monotonic readings across core migration never wrap to `~u64::MAX` or panic in debug.
   - `crates/swole/src/perf.rs:219, 259-264`: align `swole::perf::libc()` with `crates/cargo-swole/src/mapped_libc.rs` (`gnu_get_libc_version` on `target_env = "gnu"` instead of interposable `getpid`, and `first_chunk::<12>()` instead of unchecked `offset + 12`).
   - `crates/swole-macros/src/lib.rs:172-177`: validate benchmark parameters with `names_impl(param.ty.to_token_stream())` so nested `impl Trait` (e.g. `&[impl Copy]`, `Option<impl Copy>`) produces the macro's clean diagnostic.
5. **Expand mechanical proofs & tests:**
   - Expand `crates/cargo-swole/src/bench/stats/test.rs` Monte Carlo suite to verify simultaneous 95% CI coverage and false-positive rate across adaptive stopping under skewed (log-normal), heavy-tailed (Pareto/Cauchy), bimodal, discrete/quantized, and preemption-spiked distributions, `SETUP_CAP` extension, and `ThroughputChanged` normalized-rate stopping, plus power/classification checks for >2% and <2% true shifts and `Verdict::unresolved_reason` `TimerChanged`.
   - Add unit tests for: `usage()` attaching `spread` to every per-sample counter (including voluntary/involuntary switches); `mbx::Remote` HTTP `412` on `put_action_result`; `cores::reserve` `isolcpus` selection and Arm `cpu_capacity` fallback; `lifecycle` `errno` preservation and Ctrl-C interruption during `block()`/`lock()` without orphaning registered child process groups; Windows `Usage::add_since` non-monotonic guard; `swole::recorded` concurrent multi-threaded stress; and nested `impl Trait` parameter `compile_fail` doctest/test.

## Related

- [ci-preload-lints-schema-contracts-and-test-gates](/quest/m2/ci-preload-lints-schema-contracts-and-test-gates.md) - expands Windows CI and `bench` schema contracts

## Hosts

- linux
- macos
- windows
