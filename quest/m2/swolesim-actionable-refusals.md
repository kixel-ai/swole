# [S] Format SwoleSim refusals cleanly with syscall names, call site, and fix hints

## Goal

Intentional SwoleSim boundary refusals (measured-call host reads/writes, unsupported syscalls/ioctls/prctls/socket options/madvise/io_uring ops, non-loopback networking, AVX-512/untraceable instructions, multi-CPU affinity requests, unpinned `/proc` reads, and guest deadlocks) print as clean user-facing diagnostics with symbolic syscall names, the triggering guest function (plus callers from SwoleSim's shadow stack when inside a measured call), and a one-line recovery hint, instead of raw Rust translator panics (`panicked at crates/cargo-swole/src/swolesim/...`) with `/tmp/swole-<hex>` paths.

Non-goals: weakening SwoleSim's fail-loud contract or silently returning `-ENOSYS`/`-EINVAL` for unsupported operations; maintaining exhaustive Linux constant tables beyond syscall numbers; changing simulated instruction or cache counts; hiding file/line locations on genuine internal translator bugs (`assert!`/`panic!` invariants).

## Plan

Decided 2026-12-26 (maintainer, delegated): ✅ separate intentional SwoleSim guest/boundary refusals from internal translator panics via a dedicated refusal exit path carrying x86_64 Linux syscall names, guest callsite context from `d.sim.shadow`/`d.syms`, and targeted one-line recovery hints, without maintaining exhaustive lookup tables for `prctl`/`ioctl`/`sockopt`/`madvise`/`clockid`/`futex`/`io_uring` constants (rejected: leaving intentional refusals on Rust's default panic hook; hand-maintaining eight separate Linux constant tables when the refusal message already names the category and points to `swole bench`).

Implementation guidance:

- **Dedicated refusal path distinct from internal panics (`crates/cargo-swole/src/swolesim/mod.rs`):**
  - Keep `std::panic::set_hook` for real translator invariant violations so internal bugs retain their source file/line.
  - Add a `pub(crate) fn refuse(message: &str, site: Option<&str>, hint: &str) -> !` helper (writing directly to `FAILED` and stderr, then calling `libc::_exit(125)`) that omits `panicked at crates/...:line:col` and replaces `/tmp/swole-<16 hex>/` in `IMAGE` with the benchmark binary basename (or benchmark name when passed into `Request`).
  - Route intentional guest/policy refusals across `swolesim/{observe.rs, dispatch.rs, jit.rs, process.rs, reactor.rs, reactor/inet.rs, reactor/poll.rs, reactor/uring.rs}` through `refuse(...)`, preserving core error phrases tested by `swolesim/dispatch/test.rs` (such as `"its measured call"`, `"unsupported syscall"`, `"unsupported prctl"`, `"unsupported ioctl"`, `"unsupported getrusage"`, `"unsupported socketpair"`).
- **Symbolic x86_64 Linux syscall names (`crates/cargo-swole/src/swolesim/`):**
  - Add a compact lookup helper for x86_64 Linux syscall numbers so `unsupported syscall N` formats known numbers as `<num> (<name>)` (e.g., `332 (statx)`) and unknown numbers as the bare number without failing.
- **Guest callsite context (`crates/cargo-swole/src/swolesim/{dispatch.rs, observe.rs, symbols.rs}`):**
  - When a refusal fires during a measured call (`d.mode != 0`, while `d.sim.shadow` is populated), resolve the current guest PC and up to 3 non-libc/non-ld-linux user frames from `d.sim.shadow` via `d.syms` (demangled via existing symbolization) and append `in <fn> (called from <caller>)` when symbols resolve.
  - When a refusal fires outside measurement (`d.mode == 0`, such as during `setup` when `d.sim.shadow` is empty), resolve only the function at the current guest PC via `d.syms` and append `in <fn>` when symbols resolve.
- **Targeted one-line recovery hints by refusal class:**
  - Measured-call host inputs (`observe.rs`, `dispatch.rs`, `process.rs`): `"move host environment/file reads (and lazy static initialization) into #[bench(setup = ...)], or time natively with \`swole bench\`"`.
  - Untraceable/AVX-512 instructions (`jit.rs`): `"check RUSTFLAGS and .cargo/config.toml for -C target-cpu=native or AVX-512/AMX/APX target features, or use \`swole bench\` / \`swole inspect --native\`"`.
  - Non-loopback socket addresses (`reactor/inet.rs`): `"SwoleSim emulates loopback (127.0.0.1 / ::1) in memory only; bind/connect on loopback or use \`swole bench\` for real networking"`.
  - Multi-CPU `sched_setaffinity` mask (`dispatch.rs`): `"SwoleSim pins simulated runs to 1 CPU; pin to a single CPU or skip CPU-affinity pinning under \`sim\`, or time multi-core runs with \`swole bench\`"`.
  - Unsupported syscalls, ioctls, prctls, socket options, madvise, io_uring ops, and unpinned `/proc` reads: `"run this benchmark natively with \`swole bench\`"`.
  - Guest deadlocks (`reactor.rs`): `"all guest threads are blocked with no pending timers or I/O; check channel/lock/socket waits, or use \`swole bench\` if waiting on an external peer"`.
- **Tests (`crates/cargo-swole/src/swolesim/dispatch/test.rs`, `tests/integration/run.rs`):**
  - Verify intentional refusals (measured-call `getenv`, measured-call file read, unsupported syscall, non-loopback address, and AVX-512 instruction) do not contain `panicked at crates/`, include the symbolic syscall name where applicable, include a guest symbol when unstripped, and include the targeted recovery hint.
  - Verify existing `dispatch/test.rs` refusal coverage stays green and internal panic formatting remains intact for unexpected translator assertions.

## Related

- [swolesim-stdio-nonblock](/quest/m2/swolesim-stdio-nonblock.md) - also edits `swolesim/dispatch.rs`
