# swole reference

The complete specification of what swole measures and how: every mode, measure, guarantee, and output format. [README.md](../README.md) is the overview, and [agent-workflow.md](agent-workflow.md) the optimization loop for coding agents.

Measures each benchmark in one of three modes over the same compiled benchmark targets, and
writes the measures as Kixel Quest's `metrics.json`, or compares a base commit with the working
tree:

- `swole sim`, what gates a merge, counts its instructions and [simulates](#simulated-cycles) its caches and
  branches under stock Valgrind, one Valgrind process a job, in
  parallel across the host's cores, the same on any x86_64 Linux host that shares its
  [fingerprint](#fingerprints): hosted CI, a self-hosted runner, or an agent's own, with no
  third-party service in the loop. It replaces CodSpeed's runner over the benchmarks as they are
  written for it.
- `swole quick`, an agent's local spot-check, counts them [natively](#quick), once each (and with
  `<base>`, again for each [noise floor](#noise-floors)), with the host's Linux perf counters, 20 to
  50 times faster, and comparable only on hosts like this one.
- `swole bench`, what gates a release, [times](#bench) them by wall clock on x86_64 or aarch64 Linux
  with glibc, macOS, or x86_64 Windows, alone or paired with a base commit's, beside what each process
  used and every perf counter the host's [capabilities](#capabilities) allow.

Each mode also counts each harness benchmark's [heap allocations](#allocations), with no
privilege, in a pass of its own.

Benchmarks are plain `#[bench]` functions written with [its harness](https://github.com/kixel-ai/swole/blob/main/crates/swole/README.md),
or for `sim`, CodSpeed's compatibility crates.

Three crates:

- [`swole`](https://github.com/kixel-ai/swole/blob/main/crates/swole/README.md), the harness a benchmark target puts in its `[dev-dependencies]`;
- `swole-macros`, its `#[bench]` attribute;
- `cargo-swole`, the runner, installed as both `swole` and `cargo swole`.

```bash
# On x86_64 or aarch64 Linux with glibc, macOS, or x86_64 Windows with MSVC:
cargo install --locked cargo-swole
# Or install an attested prebuilt binary, from releases after 0.1.2:
cargo binstall cargo-swole
# Or run it from Nix, pinning a revision with github:kixel-ai/swole/<rev>:
nix run github:kixel-ai/swole -- sim --out metrics.json
```

Use a runner and harness from the same release: the runner refuses a harness whose crate
version differs from its own, and `cargo install --locked cargo-swole@<version>` pins one. A Git
or Nix build of a revision pairs with the harness at that same revision, since two revisions
sharing a version pass the check. Outside Nix, put Valgrind 3.20 or later on `PATH`
for `sim` and `inspect` (but not `inspect --native`), and `objdump` for `inspect`.

The commands below show usage with swole harness targets. CodSpeed targets execute their
benchmarks during discovery, including `swole list`. Run `swole --help` for the installed
runner's full command and option list.

```text
swole sim [<base>] [--benchmarks <file> [--allow-missing]] [--out metrics.json] [--report <file>] [--jobs <n>] [--no-cache] [-- <cargo bench args>]
swole quick [<base>] [--benchmarks <file> [--allow-missing]] [--out metrics.json] [--report <file>] [--jobs <n>] [--no-cache] [-- <cargo bench args>]
swole bench [<base>] [--save-builds <dir>] [--base-builds <dir>] [--shard <i>/<n>] [--benchmarks <file>] [--out metrics.json] [--report <file>] [-- <cargo bench args>]
swole bench --merge <shard.json>... [--report <file>]
swole inspect [--native] <benchmark> [<base>] [-- <cargo bench args>]
swole bisect <good> <bad> [--mode quick|sim] [--benchmarks <file>] [--report <file>] [--jobs <n>] [-- <cargo bench args>]
swole list [-- <cargo bench args>]   # each benchmark's name a line, as --benchmarks reads them, none run
swole fingerprint sim|quick|bench
swole doctor [--json]   # what this host lets swole measure and test, and how to grant the rest
```

With `<base>`, a commit, each mode measures `<base>` as well as the working tree and prints
each change, as [Compare](#compare) says; `--out` is then `bench`'s alone, and `--allow-missing`
none's.

`cargo swole <command>` is the same as `swole <command>`.

## Test

By default, `swole test` compiles tests, examples and benchmarks in one Cargo build and lints
them with Clippy. It observes Cargo's `required-features` and preserves library and binary
`test = false` settings. When selected packages opt out of tests but still opt into benchmarks,
benchmarks sharing a name are compiled only if every selected package defining that name has
its required features enabled, including features on selected dependencies under their manifest
aliases. The pre-build cache validates the workspace's target plan before replaying package
records from that plan. Explicit target selectors after `--` replace the defaults.
Benchmark targets run only with `--bench <name>` or `--benches`. The default runs an example
only if it declares `test = true`.

The default build denies warnings. It sets
`profile.dev.debug` and `profile.test.debug` to line tables for panic backtraces and sets
`profile.dev.build-override.debug` to false. The test profile inherits that build override
unless it defines its own. Swole's defaults take precedence over `Cargo.toml` and Cargo config
files. Explicit Cargo `--config` and `CARGO_PROFILE_*` overrides take precedence over swole's
defaults, including `profile.dev.debug` inherited by the test profile. Release and custom
profiles keep their configured settings.

`swole check [--no-clippy] [--allow-warnings] [--no-cache] [--cross] [-- <cargo test args>...]`
runs that same build, with `--no-run`, on Linux, macOS, and Windows: the same lints, targets,
profile defaults, and, on native Linux without `--no-cache` or `--cross`, the same remap of the
workspace's path. It runs no test, bench, or example, so a `swole test` after a check that ran Cargo,
with the same options, compiles nothing. `swole test` remaps only when it caches, so check before a `swole test`
with `--no-sandbox`, `--real-time`, `--time-warp`, `--shuffle`, or `--no-cache` with
`swole check --no-cache`. It refuses what `swole test` refuses (`--doc`,
`--message-format`, `--cross` without `--target`) and arguments after a second `--`; `--no-run`
is accepted and ignored. On native Linux it first looks up the pre-build cache read-only: when
a `swole test` of the same request recorded a build whose every package still holds, it says so
and exits without running Cargo, leaving `target/` as it is; `--no-cache` skips the lookup and
builds. It never records a
build itself, since a record names each binary's tests, which only `swole test` lists. The
build's record keys only what moves the build, so a `swole test` with any `--timeout`, preload,
or io_uring support records one `swole check` finds; a `swole test --ignored` records none.

## What it counts

`swole sim` counts, in a Cargo workspace, its benchmark targets, written with [swole](https://github.com/kixel-ai/swole/blob/main/crates/swole/README.md)
or with CodSpeed's compatibility crates (`codspeed-criterion-compat` 6); `quick` and `bench`
measure only swole's. It builds them once
with `--cfg codspeed`, which CodSpeed's crates take, as `cargo codspeed build` does, passing any arguments after `--` to Cargo, such as `-p moq-net --bench
varint`. Every mode builds with the same flags, so switching between them recompiles
nothing: `--remap-path-prefix=<workspace>=${workspace}`, so a binary's bytes and debuginfo do not
move with the checkout's path (a path outside the workspace, such as a registry's under Cargo's
home, and one a build script bakes in with `env!`, still do), then the environment's rustflags,
which a remap of their own overrides, then the cfg and `-Cdebuginfo=limited -Cstrip=none`, which
keep the symbols and line tables `sim` and `bench` attribute costs by whatever the Cargo profile
or the environment strips, and so override the environment's own `-Cdebuginfo` and `-Cstrip`.
The name is the one mbx's `share_workspace_root` gives the workspace, so a host with it and one
without build the same bytes. Cargo takes rustflags from one source and ignores the rest, so
these join the first that sets any: `CARGO_ENCODED_RUSTFLAGS`, `RUSTFLAGS`, or else what Cargo's
configuration gives the build, which swole asks Cargo for rather than merging itself: where a
config file, `CARGO_BUILD_RUSTFLAGS`, or `CARGO_TARGET_<TRIPLE>_RUSTFLAGS` sets rustflags, one
`cargo check` of a throwaway crate in the build directory, with the build's `--config`s and
`--target`s, reports what Cargo hands its build script for each target (its `CARGO_ENCODED_RUSTFLAGS`,
`CARGO_CFG_TARGET_FEATURE`, and `RUSTC`), so the files, their includes, `cfg()` keys, the
environment's keys, `build.target`, and each `--config` resolve as Cargo resolves them, whichever
Cargo the toolchain pins. It costs a fraction of a second (0.1 to 0.4 s measured), only where rustflags are set. A configured
`-C link-arg=-fuse-ld=mold` passes through, whole, and the crate's build script links with the
flags the real build's own would, so a flag Cargo cannot build with fails the probe as it fails
the build. The probe links its build script with those flags from a scratch directory, so a flag that names a file relative to the workspace (`-C link-arg=./extra.o`) fails it where the build would not; give such a path absolutely. An `@file` of rustflags is refused, since the fingerprint cannot see inside it. A build whose targets get different flags is refused, since one set goes to every target, as is the
unstable `host` config's rustflags, which swole would not merge. Where nothing sets rustflags, these are the only flags.
Each target lists its benchmarks first: a harness target by evaluating their args without running
a setup or a call (`SWOLE_LIST=1`), one of CodSpeed's crates by running each once natively.
swole runs a harness target only when the `swole` it was built with, whose version its listing
prints, comes from swole's own release, and the harness refuses a swole of any other, which passes
its version in `SWOLE_VERSION`: either fails before measuring anything, naming both versions and
how to align them, since what the two say to each other changes in any release. Then each benchmark runs alone in
its own Valgrind process, through the harness's `SWOLE_BENCH` or CodSpeed's
`CODSPEED_ISOLATED_BENCHMARK`. A target that runs no benchmark through either, such as one whose
`#[bench]`es are all compiled out on the host or have empty args, a plain `main`, or one of CodSpeed's whose every benchmark
CodSpeed skips, such as one of only `iter_custom`'s, adds none, and swole names it on stderr; a run
left with no benchmark at all fails. One that runs some through both fails the run: leave it out with `--bench`.
It builds them with `cargo bench`, with itself as the targets' runner, which records how Cargo
launches each target, its directory and whole environment (`[env]`, `CARGO_MANIFEST_DIR`,
the library path), instead of running it; every listing and count launches the target the
same way. Those records live in a directory only the user can read, removed once read. A
runner a config or the environment sets, for any target, fails the run before anything
builds, as does, once built, an `[env]` that sets `GLIBC_TUNABLES`, which the fingerprint
reads from the environment, and an argument for the targets after Cargo's own `--`, which
neither harness takes: `--benchmarks` chooses benchmarks. Every count, like the
fingerprint, runs the Valgrind on swole's own `PATH`, whatever `PATH` a target gets.

Elsewhere, `sim` counts the programs `--program` names, each a shell command whose program brackets its
benchmarks itself, with swole's harness or CodSpeed's
[instrument hooks](https://github.com/CodSpeedHQ/instrument-hooks), after `--build`'s command
builds them. Each program is one Valgrind process, which
follows each `exec`, so a command may go through a shell or `just`.
[`just ffi count`](https://github.com/kixel-ai/rust2/blob/main/ffi/justfile) counts rust2's [binding benchmark](https://github.com/kixel-ai/rust2/blob/main/bench/ffi/README.md)
this way.

Each benchmark is the Callgrind dump its hooks name after it, between `ZERO_STATS` and
`START_INSTRUMENTATION` before it and `STOP_INSTRUMENTATION` and `DUMP_STATS_AT` after it,
with Valgrind's `--instr-atstart=no`, so nothing outside a benchmark counts. Its count is the
dump's `totals` in `Ir`, instructions executed, on every thread, beside its
[simulated cycles](#simulated-cycles). The run fails on a dump with
an unknown trigger, a benchmark without `totals` or with zero instructions, two benchmarks of
one name, a job that fails, and a name `--benchmarks` lists that no benchmark has, so a
bisect step never reads a suspect it could not count as clean. With `--allow-missing`, `sim` or `quick`
instead names each such name on stderr, and in the job summary under GitHub Actions, counts
the rest, and fails only when none is there: a bisect step at a commit before a suspect was
added, or after a rename, keeps its other suspects' counts, and Kixel Quest reads one
`metrics.json` lacks as unmeasured. rust2's [Valgrind workflow](https://github.com/kixel-ai/rust2/blob/main/.github/workflows/valgrind.yml)
passes it with the benchmarks a bisect dispatches it with. A compare fails on such a
name only when neither side has it, since a change may add or remove a benchmark. A program's benchmarks all
run even when `--benchmarks` names only some; a Cargo benchmark runs only when named.
A dump named `Metadata: ...` is the hooks' own description of their integration, never a
benchmark, so no benchmark may take a name with that prefix: it would go uncounted.

A harness benchmark beside which the process had another thread, one there when its call
started or ended, or one its call started, which the [preload](#randomness-and-the-clock) sees
even when it is gone by the call's end, counts what that thread ran meanwhile, which the
scheduler decides. So `sim` counts each such benchmark's job five times in all, and records the
median of the five, with their least and most beside it, marked sampled (`~`): for every measure, its instructions,
cache misses, branch mispredicts, and estimated cycles alike, in the tables and as `lower` and
`upper` in `--report`, and for the instructions and estimated cycles, as `lower_value` and
`upper_value` in `metrics.json`. So does every benchmark whose threads swole cannot see: those of
CodSpeed's crates and of a `--program`, whose harness runs every benchmark in one process.
A harness benchmark that ran alone counts once: under the preload's
randomness and clock it repeats exactly, but for an input the host decides, such as the order a
directory lists its entries in, which no repeat on one host would show.

The instrument hooks' `ADD_DESC` after each benchmark, a request only CodSpeed's Valgrind
fork knows, leaves an `unknown callgrind client request` warning in the job's Valgrind log,
under `target/swole/jobs-*`, beside its profiles and output. Each run takes a directory of
its own there, so runs in one tree never read each other's profiles, and removes it when it
succeeds; a failed run keeps it and names it.

## Simulated cycles

An instruction count misses what costs a real core most: data laid out so it misses the cache,
and branches it cannot predict. So every count also runs Callgrind's cache and branch simulation
(`--cache-sim=yes --branch-sim=yes`), with its caches sized outright, as CodSpeed's runner sizes
them, rather than from the host's CPUID: a 32 KiB, 8-way first level for instructions
(`--I1=32768,8,64`) and one for data (`--D1=32768,8,64`), and an 8 MiB, 16-way last level
(`--LL=8388608,16,64`), each of 64-byte lines. Valgrind runs with `--command-line-only=yes`, so a
`.valgrindrc` or `VALGRIND_OPTS`, which could turn on its hardware prefetch model, never changes a
count behind the fingerprint's back. Each benchmark reports Callgrind's every event:

| event | measure |
|---|---|
| `Ir` | instructions |
| `Dr`, `Dw` | data reads, data writes |
| `I1mr`, `D1mr`, `D1mw` | I1 misses, D1 read misses, D1 write misses |
| `ILmr`, `DLmr`, `DLmw` | LL instruction misses, LL read misses, LL write misses |
| `Bc`, `Bcm` | conditional branches, conditional mispredicts |
| `Bi`, `Bim` | indirect branches, indirect mispredicts |

and from them, its estimated cycles: a cycle an instruction, 10 more for each first-level miss,
which the last level serves, 100 more for each last-level miss, which memory serves, and 20 more
for each mispredicted branch, whose work the core throws away:

```text
estimated cycles = Ir + 10 (I1mr + D1mr + D1mw) + 100 (ILmr + DLmr + DLmw) + 20 (Bcm + Bim)
```

The weights are KCachegrind's classic cycle estimate's, which CodSpeed's documentation describes
too, plus a mispredict's typical penalty. They model no real core, so a change of a few percent
says where to look rather than what a host will time: `bench` times. But the simulation is
deterministic, so a benchmark that runs alone repeats its every event exactly, as it does its
instructions, and two layouts or branch patterns that run the same instructions part clearly.
Simulating takes Callgrind two to three times as long as counting alone: 2.2 times, 5.5 s to 12.3 s,
on a debug build's loop of 20 million loads and stores.

Callgrind is the simulator today. A QEMU TCG plugin and a DynamoRIO client do not beat it by
enough, and both would count at addresses the host kernel picks, so their misses would stop
repeating across hosts. A prototype built-in x86_64 translator counted moq's, rind's, and swole's
benchmarks 5 to 14 times faster, basic heap totals included in the same pass, and the 8 it
compared repeated exactly across runs and across two hosts presented the same CPUID and libc. It
does not yet run threads, deliver signals, or attribute costs to callers and lines. [docs/sim-backends.md](https://github.com/kixel-ai/swole/blob/main/docs/sim-backends.md)
records the numbers.

### Hot functions

A `sim` run without `<base>` also prints each benchmark's three hottest functions by self
estimated cycles, from the Callgrind profiles it already reads (the first run's, marked when the
benchmark counts more than once), each with its share of the benchmark's estimated cycles and the
direct caller whose calls cost most, so a suite triages without a `swole inspect` of each
benchmark. A suite of more than 10 benchmarks prints each one's hottest alone, a line each, and
`--all-details` all three. `--report` writes each benchmark's ten hottest as `functions`, hottest
first: each one's `function` and `object`, its `share`, its `self` count of every measure, and up
to three `callers`, the costliest first, each with how many `calls` it made and their `inclusive`
instructions and estimated cycles, what the callee and all it called in turn ran, leaving out a
recursive call of a function already running further up the stack, which the outer call counts. A caller is the
direct one Callgrind records, such as Rust's allocation shim for `malloc`: the [sites](#sites)
name where allocations come from in the workspace's own code. Reading them moves no count and no
fingerprint.

## Randomness and the clock

A count follows everything before it in the process, down to the allocator's state, so a seed
or a clock read that differs from run to run moves it. So every process a job runs preloads a
library, [preload.rs](https://github.com/kixel-ai/swole/blob/main/crates/cargo-swole/preload.rs), built with swole and kept under
`~/.cache/swole` (or `$XDG_CACHE_HOME`), which replaces glibc's:

- randomness (`getrandom`, `getentropy`, and `syscall(SYS_getrandom)`) with one fixed-seed
  stream, the same in every process, so std's `HashMap` seeds and the `getrandom` crate's
  bytes repeat;
- every clock (`clock_gettime`, `gettimeofday`, `time`) with one that starts at the same
  instant in every process, a day of uptime and 2026-01-01 on the wall, and advances 1 µs a
  read;
- `pthread_create` with one that also counts the threads the process started, which the
  harness reads around each call;
- and timed waits (`epoll_wait`, `poll`, `nanosleep`, `clock_nanosleep`, a timed condition
  variable, futex, semaphore, mutex or rwlock lock, thread join, or message queue call) with
  ones that still wait as long as they ask, on the host's clock, and move this clock by what
  they waited when they expire. A timer armed at an absolute time (`timerfd_settime` or
  `timer_settime` with its `ABSTIME` flag) aborts the process, naming the call in its Valgrind
  log, since the kernel would read the deadline on the host's clock.

Each process logs that it loaded the library to its Valgrind log, and a process that measured
a benchmark without it fails the run: a static executable never loads it, nor does one whose
environment drops `LD_PRELOAD`. A process that reaches the kernel without glibc, as Go's
runtime does, reads the host's randomness and clock for what it does so. Load still decides
whether a real timeout or I/O comes first, so a benchmark that races them can still move.

Code can also read the CPU's own clock and randomness, with `rdtsc`, `rdtscp`, `rdrand`, and
`rdseed`, which Valgrind runs on the host, as aws-lc's entropy sources do in a setup that builds
a TLS config. So before `sim` runs a harness benchmark under Valgrind, it finds each of those
instructions in the executable, decoding each function from its symbol or unwind entry, and
runs a copy, never the one Cargo built, with `ud2` over each. The preload answers the `SIGILL`
each raises as setup reads it, from a counter that steps 1 to 4096 ticks a read and a fixed-seed
stream, and hands every other `SIGILL` to the process's own handler. One that a measured call
reaches fails the run, naming the instruction and its address, since the handler's own
instructions would enter the count. OpenSSL, BoringSSL, and aws-lc mix `rdrand` into each draw
of randomness, inside a measured call too, so every process Valgrind runs gets
`OPENSSL_ia32cap=~0x4000000000000000`, which hides RDRAND from them alone, and they draw from
the preload's `getrandom` instead; a target that sets `OPENSSL_ia32cap` itself fails the run.

A library the executable loads runs as installed, so one that holds any of those instructions
fails the run, but for two kinds of `rdtsc` that move no count: anywhere in the dynamic loader
the executable names, whose startup timer only `LD_DEBUG=statistics` prints, and in glibc's
`libc.so.6` inside `pthread_mutex_lock` or `pthread_mutex_cond_lock`, which read it only to back
off a lock another thread holds, or, in a stripped libc that names only what it exports, outside
every exported function. Their `rdtscp`, `rdrand`, and `rdseed` fail it as any other library's
do. A `--program`, and a
target of CodSpeed's crates, which say nothing of which call they measure, run as built:
their counts are sampled (`~`) already, never exact.

## Paths and the environment

The same binary counts differently when its process starts with a longer path or a larger
environment, since both sit on the initial stack and in the heap, and move the addresses, and
so the copy loop glibc picks, after them. So every job's arguments and environment are padded
to 1 MiB with `SWOLE_PAD_00` to `_15`, which puts its initial stack at the same place
however long its checkout's path or however large the host's environment, such as CI's
`GITHUB_REF` on another branch. A job whose own arguments and environment take more fails the
run, as does a stack limit under 4.25 MiB (`ulimit -s 4352`), since Linux takes a quarter of it
for them. A `sim` job's executable, and its allocation pass's, also launches through a hardlink
at `/tmp/swole-<16 hex digits>/<its file name>`, or a copy where `/tmp` is on another
filesystem or the file is another user's, so its `argv[0]`, `/proc/self/exe`, and
`/proc/self/maps`, which glibc reads into the heap as a Rust program starts, are as long
whatever its checkout's or target directory's path. So `sim` fails where `/tmp` is mounted
`noexec`, and `$ORIGIN` names `/tmp`'s directory, so a `sim` benchmark finds no library beside
its executable through it; Cargo passes its own library directories on `LD_LIBRARY_PATH`
instead. The loader copies each of those entries to its heap, so each entry under the build's
own directories, such as Cargo's `deps` and a build script's `OUT_DIR`, reaches it through a
symlink at `/tmp/swole-<16 hex digits>/.lib/<index>`, in its place, and finds the same
libraries, by `DT_NEEDED` or `dlopen`, as long whatever the target directory's path. Each `sim` job, and its allocation pass, also runs pinned to one CPU swole may run on,
the one its worker thread is on as it starts, so counts spread as the scheduler spreads them, and `std::thread::available_parallelism` counts one CPU on every host,
whatever its cores, affinity, or cgroup quota; Valgrind runs the guest's threads one at a time
anyway, and scaling across cores is `bench`'s to measure. The preload fails a process unless the
`sched_getaffinity` query Rust makes succeeds and names one CPU (a kernel with more than 1,024
possible CPUs fails it, where Rust would count every online CPU), fails one that asks
`sched_setaffinity` or `pthread_setaffinity_np` for more than one CPU, and serves its opens of
`/proc/self/cgroup` and `/proc/thread-self/cgroup` an empty file, so Rust's quota probe allocates
the same and reads no host scope, whatever its path's length. A `--program`
job pads its shell's launch: the program the shell runs keeps that environment but gets its
own arguments, so a command that expands a checkout's path, such as `"$PWD/target/probe"`,
still moves with that path's length. And CodSpeed's crates get their workspace relative to its
Git repository, from which they name each benchmark's file, so they never resolve the
checkout's path; a benchmark package at the repository's root still does, as does every
benchmark outside a repository, which CodSpeed names by its absolute path, so their counts
still move with that path's length. A path a build compiles in, such as a panic's location in a
dependency outside the workspace, is the build's to keep fixed across checkouts; a compare
counts both its sides from one directory, so it never moves between them.

## What a benchmark reads

A count also follows the variables a benchmark reads, and the files: rind's aws-lc picks its
code by `OPENSSL_ia32cap`, and a build script that reruns on a variable can build another
library. Hashing the host's whole environment would give every host its own series, since `PATH`,
`HOME`, and the user differ; clearing it would break a benchmark that reads a variable on
purpose. So swole hashes what each benchmark reads:

- at run time, each variable its processes look up through glibc's `getenv` or
  `secure_getenv`, set or not, by the hash of each value it had, which the [preload](#randomness-and-the-clock)
  records as the lookup returns and writes out as the process exits;
- and at build time, each variable `env!` or `option_env!` read in any unit the build compiled,
  as rustc's dep-info records it, and each a build script reruns on
  (`cargo::rerun-if-env-changed`, or `cargo:`), set or not, found from the units Cargo's JSON
  messages report. Those messages say nothing of which unit another depends on, so every
  variable the build read is every benchmark's. A Cargo config's `[env]` setting one a build
  script reruns on fails the build, since Cargo's precedence decides what the script saw:
  export it instead.
- and at run time, each path the host owns that its processes open, stat, list, or resolve, by the
  call, the error it found, and a link's target, so a library that checks for a path before it
  picks a code path, such as aws-lc enabling its snapshot-safety check when `/dev/sysgenid`
  exists, counts in a series of its own on a host where the path differs.

The variables swole's harness or launch sets, and those Cargo sets for a build or a launch
(`SWOLE_`, `CODSPEED_`, `CARGO_`, `OUT_DIR`, `LD_PRELOAD`, and the `TARGET`, `PROFILE`, and the
like it gives each build script), which name where the checkout is or how Cargo built it, are
left out. A
benchmark that read any has its series name the hash beside the fingerprint, such as
`instructions (x86_64-3059cd1d9e65 env 1a2b3c4d)`, so one whose variable takes another value, or
that starts reading one, counts in a series of its own while every other keeps its own. A
compare counts both sides under one environment, so it still ranks such a change, marked
`environment changed`. `--report` names each
benchmark's hash (`env`, and `base_env` when the base's differs), the variables it read
(`variables`, and `build_variables` by name alone, since a value may be a secret), and each
path it read (`files`), relative to the directory swole runs in when under it. The paths that
enter the hash are among them: those not under the directory or the build, nor left out below.

The path hash has four limits, each a read that can change a count while the hash stays put:

- the temporary directories (`/tmp`, `/var/tmp`, `/dev/shm`, `$TMPDIR`, and Cargo's
  `CARGO_TARGET_TMPDIR`) are left out whole, since a setup names its scratch files afresh each run
  and the preload cannot tell those from a host marker there, so a setup that picks its workload
  by a host-made file such as `/dev/shm/feed-ready` is not told apart;
- a path with a `..` is named where it lands, so a host-managed link that redirects a probe into the
  checkout, as `/opt/bench/current/../feature.toml` through a `current` link that switches
  between two checkout directories, leaves the hash when the landing is the checkout's;
- a `..` after a directory that is gone is taken as spelled, so with only `/srv/app/cpu`
  installed, a probe of `/srv/app/cpu/../bench.conf` and one of `/srv/app/gpu/../bench.conf` both
  hash as `/srv/app/bench.conf`, and swapping which backend is installed swaps their results
  unseen;
- and a relative open, through `openat` on a directory or after a `chdir`, is named where its
  directory resolves, so a setup that reads `input.bin` through `current` and `baseline`
  directory links keeps its series when the two links swap targets
  ([#169](https://github.com/kixel-ai/swole/issues/169)).

The preload records each path a process opens, stats, lists, or resolves (`open`, `openat`,
`fopen`, `opendir`, `fdopendir`, `stat`, `lstat`, `fstat`, `fstatat`, `statx`, `readlink`,
`readlinkat`, `access`, `faccessat`, and `realpath`, with their `64` and fortified forms), with
the error it found, if any, and a link's target, relative to the directory swole runs in when
under it; a process's look at itself, under
`/proc/self`, is left out. A read inside a measured call costs instructions that move with the
host: glibc's `getenv` scans the environment in order, so another variable before it moves the
count, and a file's contents are the host's. So an exact count whose call reads a variable or a
path fails the run, naming each read: read it in the benchmark's setup, which no count
includes. A count's call follows one the harness does not count, so a
read a library makes once a process, as aws-lc's first draw of randomness stats
`/dev/sysgenid`, lands outside it. A harness that never says which call it measures fails an
exact count, since its reads would all pass as setup's, and so does another library in
`LD_PRELOAD`, which could replace a function a count runs. A path
the host owns, read outside a count, enters the hash by its call, the error it found, and a link's
target. Opening a regular file for reading also includes a digest of its contents, even through a
checkout symlink. An exact run fails if it cannot verify the file against its identity at open time.
Files under `/proc`, `/sys`, and `/dev` stay path-only, as do procfs and sysfs files mounted elsewhere
and setup's own unnamed files, such as `O_TMPFILE`'s. The report's `files` lists each path as setup
requested it, so a checkout symlink appears there while its target's digest moves the series.
A host that has `/dev/sysgenid` where another has none counts in a
series of its own, while `/proc/cpuinfo`'s clock speeds, which move run to run, move nothing. Left
out are the checkout and what the build wrote, which name where the build is, and what the launch
picked, which another host with the same shell would not share: the Nix store, another process's
`/proc/<pid>`, and the cgroup hierarchy `std::thread::available_parallelism` reads `cpu.max`
under. A link's target in the Nix store or the build is left off its entry, as `/etc`'s links into
the store change with each system generation. A count other threads ran beside is already sampled, its spread
standing for what moves it, so its reads only enter its hash, as `std::thread::spawn`'s first lookup of
`RUST_MIN_STACK` does. CodSpeed's crates tell the preload nothing of their calls, so only the
hash covers theirs. Code that walks `environ` itself, or reaches a file through glibc's own
internal calls (`getaddrinfo`'s read of `/etc/hosts`, `realpath`'s lookups) or a raw `syscall`,
escapes the trace, as it escapes the preload's clock.

## CPU features Valgrind hides

Valgrind's CPU lacks features the host's may have: on a recent x86_64 host, ADX, SHA, VAES,
VPCLMULQDQ, GFNI, and AVX-512. A `sim` run names the ones it hides on stderr as it starts, and
code that picks a path by one, such as an RSA library's ADX multiply, counts its fallback. A
harness benchmark whose args check one lists natively and not under Valgrind, so `sim` lists
each harness target under the Valgrind it counts under too, and counts what that lists. A
benchmark only the host lists is skipped, named on stderr with the features Valgrind hides; one
`--benchmarks` names fails the run, unless `--allow-missing`, which skips it with the same
warning. A `sim` report holds both as `hidden_cpu_features` and `skipped_by_valgrind`. A
benchmark only Valgrind lists, such as such a feature's fallback, is counted, its
[allocations](#allocations) too, since `sim`'s allocation pass runs under the same Valgrind.
`swole inspect` lists the same way.

## Fingerprints

Counts compare only within one environment. Valgrind presents a CPU derived from the host's,
and a binary that picks a path by CPU feature, such as glibc's string functions or Rust's
runtime detection, counts differently on another; so can another Valgrind, and glibc's
tunables, which mask features under the same CPU; so can another preload, whose code runs
inside a count and whose seed and clock steer it; so can another simulated cache, and another
cycle model moves the estimated cycles; so can the rustflags the host gives the build, such as
`-C target-cpu=native` in `~/.cargo/config.toml`. So each run fingerprints its environment:
the architecture, every CPUID leaf a probe reads under the same Valgrind, `GLIBC_TUNABLES` as
the benchmarks inherit it, the benchmark processes' mapped libc (by ELF build ID),
`valgrind --version`, the library directory Valgrind adds to the guest's
`LD_PRELOAD`, the preload's bytes, the
[simulation](#simulated-cycles)'s options and cycle model, how swole launches a counted
process and the CPUs it may run on, and the rustflags the environment or
Cargo's configuration gave the build, as above and not swole's own (nor mbx's remap of
a checkout's path to `${workspace}`, which builds the bytes swole's does), and where they set a
`target-cpu` or `target-feature`, what `rustc` resolves them to (the CPU `native` names and the
target features enabled), since `rustc` reads the real CPU where Valgrind's CPUID hides some of
it, AVX-512 for one (a build given no rustflags
has the label of the host alone; a program built outside swole with `--build` is given none,
since swole never sees its flags), hashed into a label such as
`x86_64-3059cd1d9e65`. The measure every count records names it, `instructions
(x86_64-3059cd1d9e65)` and `estimated cycles (x86_64-3059cd1d9e65)`, so counts from two environments never share a Kixel Quest series, and
a hardware change starts a new series instead of reading as a regression. `swole
fingerprint sim` prints the host's label for the probe's libc on stdout and its inputs on stderr.
A measurement checks that its processes used the probed Valgrind library directory and
loaded a single libc build, and prints the fingerprint for that build, which adds the build's
rustflags, after counting.
Each benchmark's series also carries the hash of [what it reads](#what-a-benchmark-reads).

A native measure, `quick`'s count or `bench`'s time, follows the host's own CPU, and the
counters it reads follow what the host lets swole count. So `quick` and `bench` fingerprint the
architecture, the CPU's model as `/proc/cpuinfo` or macOS's `machdep.cpu.brand_string` names
it, how many CPUs the run may use, the build's rustflags as above, and everything the [capability probe](#capabilities) finds:
`kernel.perf_event_paranoid`, whether swole holds `CAP_PERFMON`, the PMUs the kernel lists, the
core PMU and its counters, and the passes the probe packed them into; on Linux, the mapped libc
image (by ELF build ID) loaded by the benchmark processes (refusing runs that mix libc builds or
leave a process's libc unverified) and `GLIBC_TUNABLES`, which pick glibc's string and memory
routines; for `quick`, the preload; and for `bench`, the cpufreq governor of the
[core](#cores) it times on. `swole fingerprint quick` and `swole fingerprint bench`
run a standalone host probe using the runner's own libc and leasing no core, printing that probe's
label on stdout and its inputs on stderr; when a workspace's benchmark targets load a different libc (such as a
Nix-packaged runner running benchmarks built in a project dev shell), `quick` and `bench`
fingerprint the benchmark's mapped libc instead, and `bench` the governor it found, so look up a measurement series by the fingerprint printed by
the run or recorded in `--out` / `--report`.

Valgrind 3.27.1 on x86_64 presents one fixed Intel CPU, not the host's: an AMD Ryzen 9 9950X
reads `GenuineIntel` family 6 model 0x3c, Haswell, through it. Hosts that support the
same features share a fingerprint when the other inputs match.

The flake pins Valgrind: a nixpkgs bump that moves it fails evaluation until `flake.nix`'s
version moves too, since a new Valgrind can count differently and starts new series.

## Reuse

`sim` and `quick` keep each benchmark's result under `~/.cache/swole/results`, one record per
benchmark and checkout, and reuse it on the next run, measuring nothing, when everything the
result depended on is as it was; the run says `reused N of M` and, for the rest, how many
each reason holds back: `no kept result`, or the first input that differs, such as `executable
changed` or `the variable X changed`. A result depends on:

- swole itself and the mode's [fingerprint](#fingerprints), Valgrind's launcher, `callgrind`
  tool and preload for `sim`, and how many CPUs it may use (one for `sim`);
- the benchmark's executable, and the contents of every library the dynamic loader lists for it;
- its launch: arguments, working directory, and the variables swole's harness, Cargo, and
  CodSpeed set, which [what a benchmark reads](#what-a-benchmark-reads) leaves out of its trace;
- everything its processes read in setup during the counting and allocation passes, traced as
  that section says and observed again: each variable's value, a file's contents, a directory's
  members, a path's metadata, a link's target, a path that was missing, and the success or error
  of each replayed `access` or `faccessat` permission check. Setup calls to `getcwd`, permission
  checks on open descriptors, and empty-path stats on the process's current directory trigger a
  fresh measurement.

Regular file and symlink stats compare their metadata except access time, including the inode,
link count, and change time. Legacy directory and device stats compare identity and permissions,
including the device number. Directory and device `statx` calls also compare the requested
non-atime fields and their availability, including mount IDs. A permission-only query can still
reuse a count after unrelated directory writes or terminal I/O.

Successful opens and descriptor stats must still match the path, device, inode, and mount of the
benchmark's descriptor. Unique mount IDs require Linux 6.8 or newer and scope reuse to the
current boot. Rust's CPU quota probe can reuse counts across scopes with matching quota bytes and
file size, which Rust uses to reserve its read buffer.
Before keeping a count, swole also checks that pathname stats replay the metadata returned to
setup. If the cache-only trace fills or the evidence cannot be verified, swole measures fresh and
keeps the full measurement trace.

What swole cannot observe again is never kept: a path opened for writing, the contents of a device
or another special file, a path the trace could not resolve, a read by a call it does not know,
an input written as the run began, a setup that started a process or opened a socket (the
preload records `fork`, `posix_spawn`, `system`, `popen`, and `socket`, so a child that loads no
preload counts too). A benchmark beside which other threads ran is sampled fresh on every run.
A measured host read, including `getcwd`, fails an exact pass and prevents reuse of a sampled result. An executable
or startup library linked against `environ` measures fresh, including benchmarks that use
`std::env::vars_os()`. Libraries loaded later with `dlopen`, `vfork`, `clone`, and raw
system calls are outside the input trace.

With an mbx-cache remote configured, `sim` can reuse exact results across checkouts before
building. The shared cache verifies the build and listing inputs, guest libraries, setup fixture contents,
and missing paths. Cargo's and rustc's own inputs (manifests, the lockfile, sources, and the
directories Cargo lists) are verified by contents and a file's executable bit alone, as Git
tracks them, so checkouts written under different umasks share a hit; what a build script
reruns on keeps every permission bit, since a script can read them.
Unverified linker arguments or native library search paths require a build.
A run that needs to build can still replay individual exact results against the executables Cargo produced.
Directory listings and metadata lookups stay local unless swole can prove the caller consumes only
portable data, as with the sizing stat in Rust's `std::fs::read`.
Runners using the same 32-byte key file at `SWOLE_SIM_ENV_KEY_FILE` can also share results
that depend on named environment variables. The remote receives keyed digests for those inputs.
This host's copy, under `~/.cache/swole/sim-cache` (and `swole test`'s under `~/.cache/swole/test`),
keeps its files to about 1 GiB each, evicting the least recently used results once over it (files from the last 10 minutes stay); the remote is never pruned.
`swole test` keys each native Linux batch on the test binary's loaded ELF image. The digest
covers the ELF class, endianness, architecture, entry point, loader program headers, and
`PT_LOAD` bytes, with the ELF header's section-table fields zeroed and `.note.gnu.build-id`
excluded. Changes confined to non-loaded debug, symbol, or comment sections preserve this key.
Content opens through `/proc/self/exe` and `/proc/thread-self/exe` track the executable of the
process that made the call. A content open of the batch executable, including through its own
path, records a `self:exe` dependency on that file's full contents. A batch with this dependency
always misses pre-build replay. A link probe such as `std::env::current_exe()` adds no such
dependency.

A result in `quick` is the one measured earlier, native counters and all; reuse it when that
suffices and pass `--no-cache` when a fresh count is the point. `--no-cache` reads and writes no
result and never relaxes a check: `sim` still fails a measured read. `bench` never reuses a
result, and rejects the flag. A record is replaced by the benchmark's next result, so the
cache holds at most one per benchmark and checkout, and a [compare](#compare) one per side;
delete `~/.cache/swole/results` to clear it. When one side of a `sim` compare has no record that
holds, it checks the other side's, so a benchmark whose inputs are the same on both sides counts
under Valgrind once. Each side stays warm while its observations still match. A checkout that
replaces an input can change its inode or metadata even when the bytes match that side's
record, so swole measures the benchmark fresh. The reason a side with no record of its own
measures fresh is then the other side's, `since the other side counted`. A
change the trace misses (a `dlopen`ed library, a walk of `environ`) then shows as no change even
on a first compare, so pass `--no-cache` for one. `quick` never checks the other side, since a
native count reused across sides would show no change at all.

## Compare

`swole sim <base>` and `swole quick <base>` count `<base>` and the working tree in one worktree kept under
`~/.cache/swole` (or `$XDG_CACHE_HOME`), each from the directory there that matches where
it runs, and print a Markdown table of each benchmark's base, head, and change, the largest
changes first, then the benchmarks one side has, then those that held, with the [likely
cause](#diagnostics) beside each regression; then one of every other measure that moved: for
`sim`, each [simulated event](#simulated-cycles) and the estimated cycles, whose change moves a
benchmark as its instructions' does, the headline's change naming it (`+0.00%, cycles +4.26%`)
whenever it moved. A
sampled (`~`) value compares by its spread, never as one exact count: between two sampled values,
the change says whether their spreads overlap (`within spread`) or not (`beyond spread`), and with
one side's spread alone, it is marked `~` and gives no verdict. `sim` then names, for each measure of each
benchmark the details print, in their order, the three to five functions whose own cost moved it most, from the Callgrind profiles it already reads
(the first run's, marked when the benchmark counts more than once), with a function one side's profile lacks
marked, and then the [sites](#sites) behind each allocation change. `swole bench <base>` times
both checkouts [paired](#bench). Both sides' harness targets must resolve `swole` to the runner's own
release, as [What it counts](#what-it-counts) requires, so a base from before a `swole` upgrade
fails the run. One directory
counts both sides, so a path the build compiles in, such as a panic's location, is the same in
each and moves neither count. The worktree sits outside the repository, so no
`.cargo/config.toml` but each side's own configures its build, and is kept so its build stays
warm for the next side and the next compare: the head rebuilds only what differs from the base.
It first snapshots the working tree as a commit on `HEAD`, through an index of its own, so the
caller's index and stash stay as they were: every tracked file as it is on disk, staged or not,
and every untracked one Git does not ignore. An ignored file the caller has, such as a local
`.env`, is on neither side. An ignored one a build leaves in the worktree stays for the next
side, but for a `Cargo.lock` the side's commit does not track, which is removed before each side
builds, so each resolves its own dependencies. A submodule with uncommitted changes fails the run, since the snapshot holds
only its commit. A clean working tree counts `HEAD` itself. It refuses two sides whose environment fingerprints differ (the host's); the rustflags a build was given label the series and may differ between sides, since a change to a repository's rustflags is what the comparison measures. A side
with no benchmark at all, as a base before the first, counts as none. An
absolute `--manifest-path` in the repository counts the same manifest in the base's worktree,
and one outside it is refused, since both sides would count it.
A change may add or remove a package or benchmark target, so each side builds only the `-p`
(`--package`) and `--bench` selectors its own revision has, from its `cargo metadata` after its
checkout, leaving out each `--features` none of the packages it builds declares, or, as
`package/feature`, that neither such a package nor the dependency of one it names declares
(as Cargo's own metadata lists features, a renamed or `dep:`-suppressed one included), and
prints each it left out; a `--bench` is looked for among the packages
Cargo builds, every member `--workspace` does not `--exclude`, which overrides `-p`, else those
`-p` selects, else the default ones, and is left out, saying why, when the features the side keeps,
its defaults, and `--all-features` leave some of its `required-features` off and no row
`cargo tree` roots its package at, which holds what other members' dependencies unify into it,
has all of those, so a target a head adds with the feature it requires counts as added. It is kept
when every row has them all, and also, saying swole cannot tell, when only some rows do (`cargo
tree` roots a package a build script or proc macro also uses again for that host build, without
saying which row is which) or one is a `dependency/feature`, which the rows do not list, leaving
Cargo to decide. A name whose targets in two packages are one on and one
off fails, asking for one `-p`, unless beside `--benches` or `--all-targets`, where Cargo builds
those it can. A side left with none of the packages, or under
`--workspace` none `--exclude` leaves, or none of the targets, unless beside `--benches` or
`--all-targets`, or without the directory compare runs from or the manifest `--manifest-path`
names, counts none, and its benchmarks read as added or removed. A selector neither side has
fails, as does one compare cannot resolve by name alone, such as `name@1.0` or a glob, and a
`--features package/feature` under Cargo's resolver 1, which also applies it to the current
package.
Another compare of the same repository waits, on a lock beside the worktree, until this one
has counted both sides.

### Noise floors

A `sim` count that is not sampled repeats exactly, and a sampled one carries the spread of its
runs, so `sim` judges a change by those. `quick`'s counts are one native run each, whose
instructions an interrupt moves by one or two and whose time, misses, and memory move with the
host's load, so `swole quick <base>` learns how far two counts of the same code differ, for each
benchmark and measure of this repository on this host's fingerprint (and, for a benchmark that
reads variables of its environment, under the same variables), and judges each change against it
instead of a fixed percentage. After it counts the working tree it counts it again: once more
for each benchmark whose count is not sampled, and seven more times for those with no floor yet,
only those; the recounts always measure fresh. A kept result of the working tree (see [Reuse](#reuse)) is judged by its floor as a measured count is, and counts again only when some perf counter event it counted exactly (`cycles:u`, say) has no floor at its value, and then all eight counts are fresh, since the kept count is of an earlier run's. For each measure it records the most two of those counts differed by and their mean.
A floor judges a change only when the mean of its two counts is within twice or half of every
count that learned it, which are the working tree's, since the spread of a count of a few
instructions says nothing of one in the thousands: a floor learned at 500 judges changes whose
mean is 250 to 1,000, and a larger change, or one of a benchmark that counted in another series
on each side, has none; a benchmark whose count changed scale relearns a floor on the next run. Each change beside a floor says how it compares, at the mean of the two counts,
so it reads the same either way round: `+6.66% (1.3× noise)` beyond it, `(within noise)` inside
it, or `(no noise observed)` from a floor of zero, where the counts repeated exactly and any
change moves the benchmark. A change within its floor held, whichever of the headline or the
details table it is in, a benchmark whose instructions held but whose other perf counter event moved beyond
its floor prints its details, and a likely cause is read only from what moved. A measure a run
sampled has its own spread and learns no floor.

The floors are one file for each repository (every worktree of a clone shares it, under a lock)
and fingerprint under `~/.cache/swole/noise` (or `$XDG_CACHE_HOME`), holding for each measure
a few groups of counts, of one scale each, the newest to 28 pairs, and at most the most recently
counted benchmarks that fit in 8 MiB, so later runs add to the first rather than replace it, and
old code's noise ages out. A floor is the largest spread seen among the groups that judge it, so
it shrinks only as old groups age out. Delete the file to learn again. `--report` records each
benchmark's groups as `noise`, by measure: the `absolute` spread, the `mean_least` and
`mean_most` of the counts that had it, and their `pairs`.
`bench` judges its timing by [floors of its own](#timing-floors), and a `sim` compare learns no
floors.

## Test dispatch

By default, `swole test` starts batches from newly compiled or relinked binaries before
batches from untouched binaries. Within each group the most recently written binaries go
first. `--shuffle <seed>` randomizes dispatch order.

After a failed batch, swole stops starting new batches and reports how many it skipped.
Dispatched batches finish, including resuming after a crash or timeout, and their passing
results can still populate the test cache. Use `--no-fail-fast` to run every batch.

## Quick

`swole quick`, an agent's local spot-check, counts each benchmark of
[swole's harness](https://github.com/kixel-ai/swole/blob/main/crates/swole/README.md) natively,
without Valgrind's 20 to 50 times slowdown, with Linux perf counters: its user-space
instructions (`instructions:u`), the headline, and its cycles, branches, branch mispredicts, and
L1 data and last-level cache misses, each where the PMU counts it, beside what the process used
over the call, as [bench](#bench) reports it. A target of CodSpeed's crates, or a `--program`,
fails the run, as does a host that lets no process count its own instructions, such as a VM
without its PMU passed through, a `kernel.perf_event_paranoid` above 2 without `CAP_PERFMON`, or
GitHub's hosted runners: swole probes the counters before it builds anything, and names why,
pointing at `sim` and `bench`. `--out` writes the instructions as
`instructions:u (x86_64-...)` under the native [fingerprint](#fingerprints), so they share a
series only with hosts of the same CPU and counters, never Valgrind's.

Each job runs as a count does, with the preload, which the harness fails a process for not
having loaded, and a padded launch, but natively, without address randomization, which the copy
loop glibc picks by alignment would follow, and pinned to the CPUs of one core PMU. On a host
whose cores are of two kinds, such as Intel's P- and E-cores, each kind has its own PMU, which
counts only on its own cores and whose cores report their own cache sizes, from which glibc
sizes its copies; so every job runs on the kind with the most cores, and `--jobs` defaults to
how many there are. A job takes one process for each pass of counters the probe packed. Every
process of a run, the [allocation pass](#allocations)'s too, launches the run's one copy of its
target's executable, made in the run's own directory, so a build that relinks the target mid-run,
as another `cargo` sharing its target directory can, neither fails a launch nor changes what a
later process counts. On Windows, each runs its original executable, so a DLL beside it still
loads.

swole opens each job's counters itself, in the job's process just before it `exec`s the target,
each counting the thread that runs the benchmark. The harness starts them after the case's setup
and then reads each with `rdpmc`, in user space, through the page the kernel maps for it, and
reads them again right after the call, before stopping them, so the system calls that start and
stop counting stay out of a count, which holds the call and the reads' own few dozen instructions,
the same for every call. A counter that did not run the whole time it was enabled fails the run
rather than be scaled up: another user of the host's counters multiplexed it, or the thread left
the PMU's cores. Run under Valgrind, the same benchmark counts within those few dozen instructions.

Those counters see the calling thread alone, and the kernel maps no page for a counter a process's
threads inherit, so once a pass sees another thread beside a call, as the
[harness](https://github.com/kixel-ai/swole/blob/main/crates/swole/README.md) tells, the benchmark counts again with counters every thread
inherits: swole opens them with perf's `inherit`, the harness starts and stops them around
each call with the same `prctl`s, and reads each once after the last call with `read()`, which sums
every thread's count, a thread gone by then among them. What the other threads run while a call
does is the scheduler's, so like `sim`, `quick` counts such a job five times, and records the
median of the five, with their least and most, marked sampled (`~`). Each count also holds the
`prctl`s' own few dozen user-space instructions, a fixed cost, the same in every pass. A threaded
benchmark counts within a few percent of Valgrind's every-thread count: the fixture's `handed`, a
worker its setup started spinning 100,000 times, counts 406,045 natively against Valgrind's
402,995 on an AMD Ryzen 9 9950X. A benchmark that runs no other thread keeps the calling-thread
path. A call much shorter than the timer's tick usually counts the same on each run. Only
`sim` guarantees repeatability for exact counts with matching fingerprints. Each hardware
interrupt that lands during a call adds an instruction and a branch to its count, as x86's counters
count the return to user space, so a call's count moves with how many interrupts it took, which
a longer call takes more often. On one host, an Intel Core Ultra 7 270K Plus at `CONFIG_HZ=1000`, a 10 ms
loop counted 2 to 7 over its 40,000,092 across 15 runs.

## Capabilities

`quick` and `bench` probe once, before anything builds, what the host lets swole count, and
print it: `kernel.perf_event_paranoid`, whether swole holds `CAP_PERFMON` (or `CAP_SYS_ADMIN`),
the PMUs under `/sys/bus/event_source/devices`, the core PMU, how many general-purpose counters
it schedules at once, and the counters it found, in passes. The probe opens each counter as a
job will, on a thread pinned to the PMU's CPUs, with swole's own privileges, so what it finds is
what each job gets; the native [fingerprint](#fingerprints) holds all of it.

- Tier L2, `perf_event_paranoid` at most 2: user-space instructions, cycles and instructions a
  cycle, reference cycles (`ref-cycles`, cycles at the core's base frequency: Intel's fixed
  counter, or AMD's from Zen 4 on; `bench` alone), each ring's three in one group where the PMU
  fits them, a ratio derived only from counters it counted together, branches and mispredicts, L1
  data and instruction, last-level, and data and instruction TLB misses, the
  [top-down breakdown](#diagnostics), frontend and backend stall cycles where the PMU counts them,
  and the kernel's `page-faults` taken in user space. The thread's time on a CPU, `task-clock`, is
  left out: the reads would count in it.
- Tier L1, `perf_event_paranoid` at most 1 or `CAP_PERFMON`: each hardware counter in the kernel
  as well (`:k` beside `:u`), so a syscall's or `io_uring`'s cost shows apart from user space's,
  `page-faults` in both, and `context-switches` and `cpu-migrations`, which the scheduler counts
  in the kernel.
  A count holds none of the kernel's work to start and stop counting, only what the call made
  it do, and the interrupts that landed meanwhile.
  Counting starts around each call, or each sample of a benchmark that times itself, whose
  count holds the reads' few dozen user-space instructions once a sample rather than once a
  call.
  `quick` counts user space alone at any tier.
- Tier L-1, `perf_event_paranoid` at most -1 or `CAP_PERFMON`, on x86_64, and the kernel's
  syscall and scheduler tracepoints readable under tracefs, outside a nested PID namespace such as
  a container's, whose thread IDs a wakeup's record does not use: `bench` traces where each benchmark's threads
  [wait off the CPU](#off-cpu-waits), printing that it does or why it cannot.
- No tier on aarch64 Linux or macOS, or on x86_64 Linux above 2 without `CAP_PERFMON`, without a PMU,
  or with `cap_user_rdpmc` off: `bench` times by wall clock with rusage alone, saying why, and
  `quick` fails. An x86_64 Linux host without a usable PMU still traces off-CPU waits where it grants
  the L-1 row's privilege and tracefs.

- Tier W on x86_64 Windows, from an elevated terminal: an ETW system-logger session attaches the
  CPU's counters to every context switch, and `bench` counts instructions, cycles and instructions
  a cycle, reference cycles, branches and mispredicts, and last-level cache references and misses,
  each in user space and the kernel at once, as perf's `:uk` names them (`instructions:uk`), and
  derives each ratio and diagnosis a native count does in that ring. The probe prints
  whether swole runs elevated, the PMC sources Windows lists, the CPUs a pass runs on (a hybrid
  host's performance cores), and the passes. Each counted call runs between two edges the harness
  marks, each a wait on a half-millisecond timer that switches its thread out and back in, and its
  count sums each of its threads' stretches on a CPU from the switch in after the opening edge to
  the switch out at the closing one: a worker the call starts, or one that was there before it,
  counts too, and marks the benchmark threaded. A thread that stays on its CPU across a call's
  edge, as one that spins beside every call does, counts the share of that stretch the call's span
  covers by time, since the counters say nothing finer. The count holds the edges' own kernel work, some
  six thousand instructions a call on an Intel Core Ultra 7 260K, which the run prints
  as the probe measured it rather than subtracting it, and which moves with the kernel's work
  there, so each counter is the median of five counts, with their least and most. Each
  benchmark's counts carry that cost beside them (`edge instructions:uk` and `edge cycles:uk`),
  and no diagnosis, cause, or scaling fit reads a benchmark's counts where it holds more than 5%
  of its least instructions or cycles, as on a call of under some 120 thousand instructions
  there: its ratios would say more of the edges' kernel work than of the call. The run names each
  such benchmark and the share. A count fails
  the run where the session lost events, missed the switch at either edge of a call or one of a
  thread it sums inside it, or lost a counter to another tool. A thread
  outside the counted calls goes unseen, so a benchmark no count saw a worker in leaves its
  report's `threaded` out. Only the session runs elevated: an elevated swole runs everything else
  unelevated, as [Privileges](#privileges) says. Without elevation, or where Windows lists none of
  the PMC sources swole counts instructions with, as in a VM without its PMU passed through or on a
  CPU whose sources swole does not know yet (AMD's are not validated), `bench` times by wall clock
  with process usage, saying why. `quick` fails on Windows, which has no shim to pin its clock and
  randomness.

A PMU holds only so many counters at once, and the kernel shares more among them by turns,
scaling each up by a guess. swole never lets it: the probe packs the counters into groups that
each fit the PMU, by opening them together and checking every one counted the whole time, and
a job runs one pass for each group, so no counter shares the PMU with another of the run's. A
counter some other user of the PMU still crowded out fails the run.

### Doctor

`swole doctor` reports every optional capability this host gives swole, with the probes the runs
themselves use, and changes nothing: it leases no core, writes no cpufreq policy or cache, and
builds or runs no benchmark. It names the executable it probed and whether that holds `CAP_PERFMON`
(on Windows, whether it runs elevated, which counters need there: an unelevated terminal's are
`denied`, fixed by running swole from an elevated one), and notes when `cargo swole` runs a `cargo-swole` without the capability a `swole` beside it holds.
Each check is `available`, `denied` (a permission or setting grants it), `unsupported` (the
hardware, the kernel, or a missing tool lacks it), or `indeterminate` (a probe it needs could not
run), and each that is not available says what it would unlock and the commands that grant it:
`sysctl`, `setcap` or a NixOS wrapper, a tracefs mount, a cpufreq `tmpfiles.d` rule, `ulimit -s`,
or an AppArmor profile that lets swole's test batches alone create user namespaces. It probes the
test sandbox through the executable batches run through, whose confinement decides it.

| check | for | probes |
| --- | --- | --- |
| `quick_counters` | `quick` | the counters `quick` opens, on its own PMU |
| `bench_counters` | `bench` | the counters `bench` opens, on its own PMU |
| `perf_kernel` | `bench` | tier L1, the kernel's counts |
| `sampling` | `bench` | `cycles:pp`, for [hot functions](#functions) |
| `offcpu_tracing` | `bench` | tier L-1, [off-CPU waits](#off-cpu-waits) |
| `cpufreq_governor` | `bench` | the `performance` governor, as [Cores](#cores) sets it |
| `valgrind` | `sim`, `inspect`, `bisect` | Valgrind's version |
| `valgrind_cpu_features` | `sim` | the [CPU features Valgrind hides](#cpu-features-valgrind-hides) |
| `stack_limit` | `quick`, `sim`, `bench` | room for a padded launch |
| `tmp_exec` | `sim` | an executable `/tmp` |
| `objdump` | `inspect` | the disassembler |
| `test_sandbox` | `test` | `swole test`'s namespaces, read-only mounts, and Landlock |
| `test_io_uring` | `test` | an io_uring inside the sandbox |

`--json` prints the same as one object: `schema_version`, `executable` (`path`, `cap_perfmon`,
and on Windows `elevated`, and any `note`), the names of the checks not available under `degraded`, and `checks`, each with
its `name`, `state`, `affects`, `detail`, `unlocks`, and `fix` commands. It exits 0 whatever is
missing, and fails only when a probe itself errs.

A `quick`, `sim`, or `bench` run that a capability the host could grant limits (one `denied` or
`indeterminate`) prints one line on stderr naming each, `hint: this host limits the run (sampling
denied, ...): ...`, and its `--report` holds the checks that run depends on as `capabilities`,
the same object without `executable`, whose `degraded` lists every check not available.

### Privileges

On a host whose `perf_event_paranoid` stays at its default, grant `CAP_PERFMON` to swole alone,
so its counters reach tier L1 while every benchmark target runs as an ordinary program: swole
opens each job's counters before the target `exec`s, which drops the capability, and clears
the ambient capabilities a wrapper may have raised, so no target inherits it. Anyone who can
run the granted binary can count what swole launches.

```bash
sudo setcap cap_perfmon=ep "$(command -v swole)"   # a cargo-installed binary
```

On NixOS, a wrapper holds the capability, since the store is read-only:

```nix
security.wrappers.swole = {
  source = "${swole}/bin/swole";   # swole = github:kixel-ai/swole's packages.<system>.default
  capabilities = "cap_perfmon+ep";
  owner = "root";
  group = "root";
};
```

`cargo swole` runs `cargo-swole` from `PATH`, which holds no capability: run `swole` instead.
A `swole` given the capability itself runs its helpers through the `cargo-swole` installed beside
it, since Valgrind refuses an executable that holds capabilities.

A [trace of off-CPU waits](#off-cpu-waits) also reads the IDs of the syscall and scheduler tracepoints it opens
from tracefs, which most distributions mount for root alone, and which no capability opens.
Grant a group read access when mounting it, by its numeric ID, as the kernel's
[perf security](https://docs.kernel.org/admin-guide/perf-security.html) guide does:

```bash
sudo mount -o remount,gid=10,mode=0750 /sys/kernel/tracing   # now, for group 10 (wheel)
# /etc/fstab, at boot:
# tracefs  /sys/kernel/tracing  tracefs  gid=10,mode=0750  0 0
```

On Windows, swole never asks for elevation: run it from an elevated terminal for counters. A token
that Windows still refuses the session, as `runas /trustlevel` makes one elevated but stripped of
Administrators, counts as unelevated, and its counters as denied. The
elevated swole runs nothing itself. It relaunches itself under a restricted token, which runs
everything: Cargo, build scripts, and benchmarks. What the split promises:

- The run's token is unelevated: Administrators for denying alone, every privilege but change
  notify dropped, medium integrity, and the account as the owner and, beside SYSTEM, the grantee
  of what it creates. Windows starts no ETW session for it.
- It holds no handle or path into the elevated process, which only starts and stops the sessions
  it asks for over a pair of anonymous pipes, which nothing the run starts inherits, and accepts
  nothing but probe, start, stop, and abort. It counts only a process the run started, which runs
  as the same user, unelevated, at most medium integrity.
- The elevated process's files are out of the run's reach. Each trace stays in its own scratch
  directory under the Windows `Temp`, which only administrators may open and whose owner may not
  re-ACL, and only the counts cross back.

It promises no more. The run shares the terminal's console: it sees its output and can read input
typed while it runs, though Windows refuses it writing input there. It shares the account's
profile. And any process of the account can hold up a host's swoles through the session's name or
its `Global\swole-etw-session` mutex. The session is named `swole`, and a host's swoles take turns at it. Interrupted from
its console, swole stops the session, as it does once its unelevated run exits however it ended.
One killed otherwise mid-count leaves it running, writing at most 4 GiB, which the next run fails
on, naming it: `logman stop swole -ets` stops it.

glibc starts a program that holds a capability in its secure mode, which drops `LD_LIBRARY_PATH`,
`GLIBC_TUNABLES`, and the loader's other variables from its environment, so a granted swole and
everything it runs never see them. A count's fingerprint reads the environment swole sees, so it
records the tunables as unset.

## Bench

`swole bench` builds the workspace's benchmark targets as a count does, then times each
benchmark of swole's harness by wall clock, one at a time, each in its own process, which
sets it up once and then runs a sample for each request: as many calls as fill a millisecond of
its timed part, found by doubling from one, or of 50 ms of the whole sample, when steps or
inputs built between calls take far longer. A benchmark takes samples after a first call that waits out its setup, and its time is their
median per call, which the samples a preemption spoiled cannot move. It stops them
once the interval around that median is tight, within about 2% either way, checked after 10
samples and each doubling of them, but not before they have taken 100 ms, nor after they have taken
3 s, nor with fewer than ten, and a benchmark whose first ten take a second stops there. It reports no interval: load that slows many samples in a row makes them no
independent evidence of it, so one would look far tighter than a repeat run bears out. A target
written with CodSpeed's crates fails the run: only a count measures those. The run's timed
processes are not shimmed for randomness or time, so their randomness, clock, and addresses are
the host's own, but each one's arguments and environment are padded to 960 KiB with
`SWOLE_PAD_00` to `_15`, as [a count's are](#paths-and-the-environment) (to less, which macOS's
limit leaves room for), so a process starts its stack at the same alignment whatever path it
runs from, and each runs a fresh copy of its executable in the run's own directory, so where the
host lays the file's pages in memory is drawn anew for each process rather than fixed for each
side's file as long as the host caches it. Each copy is removed once its process exits. On
Windows, each runs its original executable, so a DLL beside it still loads.

`swole bench <base>` builds `<base>` in the worktree a compare keeps, then the working tree,
and times each benchmark both have in four processes of each side, the base's and the head's, alive together,
so a benchmark whose setup holds much memory holds it eight times over while it is timed.
Both sides' harnesses must match the runner's release or Git revision.
It pairs samples when both sides use the same kind of timer, taking one sample of each side in
an order drawn anew for each pair, from a process of each side that takes turns so every base
process pairs with every head process as often as any other, so load
that drifts or recurs on a shared host biases neither side, and load common to both samples of a
pair cancels in its ratio. Load that slows one side more than the other, such as a neighbor
contending for memory against a memory-bound side, still widens the change's interval, which
pairing cannot remove, only balance; the interval takes the ratios as independent, so a run
that such load spans for long holds less than it says. Two processes of one build still differ,
by where each lands in memory and on the CPU, which no interval holds: unpadded, the path each
ran from alone moved benchmarks of byte-identical executables by up to 9%, and padded, each
side's own file still moved some by a percent or more, the same way in every run. Padded and
copied, two processes still differ, by a few tenths of a percent for most benchmarks, and now and
then a short one's process lands 5–15% off. With four processes a side, such a process moves a
quarter of the pairs, which the median leaves out, rather than the whole change, and what
remains is what the [noise floor](#timing-floors) measures. Each side's time is its own samples' median, and the change
is the median of each pair's ratio, head over base, with a 95% confidence interval from the
order statistics around it, whatever the ratios' distribution, printed as a Markdown
table. The pairs stop once that interval leaves out no change or is within about 2% either way,
under the same checks, floor, and cap, but never before there are enough pairs for an interval at
the share of the significance a [verdict](#timing-floors) leaves each benchmark (14 for a
suite of 39), and the interval is computed at the significance the
5% leaves each of nine looks, so that the interval at whichever look stops them still holds the
change with 95% confidence, as one checked after every pair would not. If one side uses wall-clock
time and the other times itself, each side calibrates and times independently. The table shows both
times and `timer changed`. A benchmark only one side has times alone, as added or removed, and a base's benchmarks
of CodSpeed's crates time as none, as does a target that lists none, as [What it counts](#what-it-counts)
says, so a base from before a rewrite to the harness still has its head's times reported. A base builds into its worktree's own
`target/`, in place of any target directory the run names. Each side builds only the Cargo
selectors its own revision has, as [compare](#compare) selects them, the working tree's from its
files whether committed or not, so a `-p` or `--bench` naming a new or removed package or target
times its benchmarks as added or removed, and a side left with none of them times none. A
selector neither side has fails before either side builds.
The base's worktree stays locked until the last benchmark is timed.

On Linux and macOS, use `swole bench --save-builds <dir>` on a clean commit to save its linked
benchmark targets in a new directory. It builds in a separate checkout of `HEAD` with the tracked
`Cargo.lock`. You can also save the head of a paired run. Keep the directory together when
uploading it as a CI artifact.
Exported builds need their path dependencies inside the repository and their runtime fixtures
available from the package directory on the runner. Use package-relative paths or read
`CARGO_MANIFEST_DIR` at runtime. Export rejects temporary checkout paths embedded in executable
data or Mach-O loader search paths.

On a later runner, pass that directory to `swole bench <base> --base-builds <dir>` with the same
Cargo selectors. The runner checks the commit, build configuration, toolchain, resolved CPU and
target features, harness version, host compatibility, the macOS C compiler and SDK, external native
archives reported by Cargo's build scripts, pkg-config metadata and resolved search directories
when used by those scripts, and executable digests. Pkg-config
reuse needs the build script to declare its search directories to Cargo. Relative search paths
resolve from the script's package and must stay within the checkout. Swole still checks out `<base>`
and launches each base benchmark from its package directory, then measures both sides live. If
library discovery cannot be verified, or validation or launch fails, it logs the reason and builds
the base normally.
**Only point `--base-builds` at trusted build artifacts. Swole executes binaries from the directory.**

### Shards

A suite too slow for one runner splits across `n` with `swole bench <base> --shard <i>/<n>
--report ../shard-<i>.json` on each, `i` from 1, `n` no more than the suite's benchmarks: shard `i` times both sides of every `n`th benchmark
of the sorted selection from the `i`th, so each parameterized family spreads across the runners.
Every shard builds and lists the whole suite and judges its slice as one run of it would: its
fewest pairs, its [floors'](#timing-floors) keys, and its significance all take the whole suite's
compared count, never the slice's. Each shard's `--report` adds `shard` (`index`, `total`,
`suite_compared`, `suite_names_hash`, a digest of the suite's names and the sides each is on, and
`cargo_args_hash`, a digest of the cargo bench args),
`head_tree`, the Git tree of the working tree it built (the clean commit's with `--save-builds`),
every file Git would add included, so write each report outside the checkout or to an ignored
path, and each benchmark's exact times and pair
ratios under `shard`.

`swole bench --merge ../shard-*.json --report ../merged.json` then prints the suite's table and writes
its report, as one run's `--report` reads, keeping `head_tree`. It fails unless the reports are
shards `1` to `n` of one suite, each once, of one base, one working tree, and one fingerprint on
each side, built with the same cargo bench args, and together hold every benchmark of the suite
once. It judges every pair again at the significance all the shards' pairs split, as one run's
last pass does, failing on a change it flags whose profile a shard could not take. Run every shard on one
class of host: their floors are each runner's own, never pooled.

### Timing floors

A paired change's interval holds the noise of its own processes, not how far two
processes of the same code differ, so `swole bench <base>` learns that too, for each benchmark
of this repository on this host's fingerprint. After it times a benchmark's base and head, it
times the working tree's executable against itself in fresh processes, four as the base and four
as the head (an A/A pair), launched, padded, pinned, and sampled exactly as the base and the head were: eight pairs for a
benchmark with fewer kept, and one more for the rest, a self-timed benchmark's apart from its wall
clock's. Each pair's median ratio is a deviation from
no change, and a benchmark's floor is their root mean square about none, so a fixed offset
between two processes counts as the noise it is. The newest 32 deviations of each benchmark, kept apart for each
number of benchmarks a run compares, which sets how its draws sample, are one file for each repository and fingerprint, with the libc the benchmarks loaded, under `~/.cache/swole/noise`, as
[quick's floors](#noise-floors) are; a run with an empty cache, as on a fresh CI runner, learns
its floors from its own eight pairs.

Each change has a verdict, `unchanged`, `slower`, or `faster`, beside its raw interval, which
keeps its meaning. The verdict holds the chance that a run of byte-identical sides flags any of
its benchmarks to 5%, which the benchmarks it compares split evenly (Bonferroni): with 39, each
has 0.13%. A change is `slower` or `faster` only when both its interval at that significance
leaves out no change and it strays past its floor's threshold, the deviation that a pair of
identical sides passes with that chance, taking deviations as normal about none, so the change
over the floor is Student's t with as many degrees of freedom as the floor has pairs. Each
change's cutoff is the least slowdown its verdict flags with 80% power: the larger of the
threshold and how far that interval reaches below its median, plus as far again as 80% of such
pairs fall short of the change. Below, rather than half the interval's width, since ratios that
cluster by process can leave the median off the interval's middle. A slowdown just past the threshold is flagged only about half the time. The table
marks each change against its floor, `+3.21% (1.4× noise)` past it, a multiple of its threshold,
or `(within noise)` inside it, and only a change past its floor ranks as moved. Each change whose
raw interval leaves out none is profiled, which takes in every one a verdict flags. A profile
that fails, such as one whose samples the kernel dropped, fails the run only for a change its
final verdict flags; for any other, swole says why it has none.

The `bench --out` series use the native [fingerprint](#fingerprints), with `time (<host>)` for
wall-clock time and `own time (<host>)` for self-timed benchmarks, both in `ns` a call. Each
timer kind and fingerprint gets its own Kixel Quest series. Pairing can cancel load common to both samples.
Timing includes time spent on syscalls, I/O, and contention.

Beside each time, `bench` reports what the process used over its samples, from `getrusage` on
Linux and macOS: user and system CPU time, minor and major page faults, and voluntary and
involuntary context switches, each a call's share, and the process's peak resident memory. A
count that fell between two reads in any sample, as macOS lets minor faults, which it reads as all
faults less page-ins, and the counts of threads that exit, is left out, as are user and system time
and the kernel's share where either fell, as macOS lets them when it moves CPU time between them;
`bench` says which it left out.
On x86_64 Windows it reports user and kernel CPU time (normally accounted in 15.625 ms ticks),
cycles charged to the process by Windows, total page faults, and the peak working set in bytes.
A benchmark is `threaded` when another thread ran inside a sample: one whose cycles grew, or that
started or ended there, so an idle worker the loader adds under load does not count. Only threads
the loader tells the harness of, by the attach notification it sends a thread as it starts, are
checked, so when none was seen, thread coverage is unknown: a thread created to skip those
notifications goes unseen however long it lives.
Each covers a sample's whole, steps and inputs built between calls included, which the clock
leaves out. Where the host has perf counters, `bench` times and counts on the same
[core](#cores), and counts each side's benchmark with every counter the [probe](#capabilities) found, one process for
each pass, each calling the benchmark as many times as a sample did and counting a deterministic
stratified subset of up to 64 of those calls (the same calls in every pass and, for paired
samples, on both sides), a counter's share of a call. Both the timing and counter processes run under the preload built to
count the threads a process starts and nothing else (the counter processes unpadded), so their clock
and randomness stay the host's while detecting even short-lived workers spawned and joined inside a
timed sample or counter pass. Such a benchmark counts every thread, [as `quick`](#quick) counts a
threaded one: its counter passes open counters every thread inherits, when its timed samples saw
another thread, or once a pass of the calling thread's counters sees one, and run five times.
Counters and same-group ratios use the median of the five with their least and most, marked
sampled (`~`) in the table and as `lower` and `upper` in `--report`. Paired results compare
their spreads, and a note under the table names the threaded benchmarks. The
[top-down percentages](#diagnostics) use the mean. Each `:k` count of such a benchmark also holds
the kernel's own work to start and stop counting,
which no read in user space keeps out: some 10,000 instructions a call on an AMD Ryzen 9 9950X, 18,000
on an Intel E-core, and more with each other thread alive. swole leaves it in rather than subtract a
floor, which would take the other threads' kernel work with it. A table after the times
prints every measure of each benchmark that moved, beside the base's and its change when paired,
with the [ratios they derive](#diagnostics), as [Output](#output) says, and `--report` writes
them all.

Windows `bench` keeps the Cargo environments it captures in an owner-only directory in the user
profile; an account run without a profile, as under `runas /noprofile`, uses `TEMP` instead.
Either fails unless only that account, Administrators, SYSTEM, and TrustedInstaller can replace
it or any directory holding it, or make it a mount point. A base whose harness predates Windows
support names its benchmarks' files with `\`, which `bench` pairs and `--benchmarks` selects as
`/`; two benchmarks on one side whose names differ only by that separator fail the run.

### Functions

When a paired benchmark's time changes, its interval leaving out no change, `swole bench <base>`
compares each side's function profile. On the CPUs it timed, it runs each side once more in a
timed process of its own over a quarter second of calls, sampling `cycles:pp` at an initial period
of 250,007. Intel PEBS reports sampled CPU cycles, using each sample's period as its weight.
AMD IBS reports dispatch samples, with one count for each tagged op. The AMD shares follow
the op mix across calls. In the audit a cheap caller received about 87% of the samples while
a DRAM load in its callee dominated the runtime.
[AMD attribution audit](native-inspect.md#cross-function-attribution-in-bench)

swole samples each of those CPUs whole and keeps the process's samples alone, since an event each
thread inherited would start its period afresh and miss a worker that lives shorter than one. The harness starts
the sampling as its clock starts and stops it as the clock stops, so setup, steps, and inputs
built between calls stay out of a profile as they stay out of a time, and neither the times nor
the counters share a process with it. swole resolves each sample's instruction pointer against
the executable or library mapped there, by the symbols and line tables every mode builds
benchmarks with (rustc's `-Cdebuginfo=limited -Cstrip=none`, after its Cargo profile's own flags,
which leave both the code it times and what Cargo tells build scripts as they are), and names the
innermost function inlined there that is not Rust's standard library's, whose generic helpers
count as the code that called them; a sample in the kernel counts as `[kernel]`. A table under
the measures prints the three to five functions whose sampled self cost per call (`~`), on every
thread, moved most in the same direction as the profile's total, past three only until they
explain the majority of that change. `--report` writes every function of each side under the
benchmark's `functions`. Each function's `value` is per call in the profile's `unit`, `cycles`
for PEBS and `samples` for IBS. If the kernel throttles sampling because interrupts arrive faster
than `kernel.perf_event_max_sample_rate` allows, the profile retries at about twice the initial
period, then four times it. Later profiles start at the coarser period. In a pair, whichever side
used a finer period reruns at the coarser one so both sides compare at one resolution. A coarser
period can lower AMD dispatch samples per call even when the benchmark does the same work.
Use the paired comparison for per-call deltas, since separate runs can settle on different
periods. A sample the kernel dropped, throttling at the coarsest period, or a full ring buffer
fails the run where the final verdict flags the change. Elsewhere the benchmark names no
functions and says why. A benchmark that times itself names no functions, since its calls may
hold work its time leaves out, nor does one whose two sides' clocks bracket unlike windows,
such as a sample's calls in one and each call alone in the other.

`swole bench` without a base profiles every benchmark the same way, after timing and counting
it, and prints each one's hottest functions by sampled self cost per call, with their share of
the profile total, in the table shape standalone `sim` triages with: up to three
each in a suite of at most 10 benchmarks or with `--all-details`, else each one's hottest alone.
A benchmark timed a call at a time shows no `[kernel]` row, since the syscalls that start and stop
its sampling around each call put samples of their own there. `--report` writes every function
under the benchmark's `functions.head`, in the paired shape. A profile that misses samples fails
the run, as does one the PMU sampled for less than all the time its sampling was on, as when
another perf event holds IBS or PEBS; one whose calls ran too few cycles to take any, as calls
that mostly wait off the CPU, names no functions and says so.

Sampling needs a PMU that takes precise samples, which a VM's often lacks, and, since it samples
whole CPUs, `perf_event_paranoid` at most 0 or `CAP_PERFMON`, as [Privileges](#privileges)
grants; a run without them says why and names no functions.

### Off-CPU waits

Where the host allows it, `bench` measures where each side's threads wait off the CPU, a call's
share summed over every thread of the process, beside its time and `CPUs busy`. On the CPUs its
times took, it runs each side once more, in a timed process of its own, over a tenth of a second
of calls, recording each of the process's context switches and, by the kernel's
`syscalls:sys_enter_futex` and `sys_exit_futex` tracepoints, its futex calls, and by
`sched:sched_wakeup`, when each of its threads was woken, whatever woke it. As a
[profile](#functions) does, it records each of those CPUs whole and keeps the process's records
alone, since events every thread inherited would cost each thread the benchmark starts hundreds of
microseconds, and the harness starts and stops them with its clock, so setup, steps, and inputs
built between calls wait in none of them, and neither the times nor the counters share a process
with it. The harness starts the events just after its clock starts and stops them just before the
clock stops, and the window opens as its start of the events returns and closes as its stop begins,
so it lies within the time, and what other CPUs record before the stop reaches them stays out. Each wait a thread began
inside it counts until it ends or the window does, so a worker parked since before the window,
waiting for work that never came, counts nothing, nor does a thread's last switch as it exits,
which names no thread once Linux reaps it, though a block as it tears down counts:

- `blocked time`: off the CPU, waiting on something, as a sleep, I/O, or a futex, until woken;
- `runnable time`: off the CPU while runnable, waiting for one, as when the scheduler preempted
  the thread or has yet to run it once woken, so a loaded CPU's delay counts in no futex or lock
  wait. A wakeup another CPU than the traced ones records goes unseen, and its wait stays blocked;
- `futex wait time`: the blocked time inside a futex call that waits, as a parked worker's or a
  lock's;
- `lock wait time`: the futex wait time at a call that takes a lock. swole resolves each call's
  site and its caller, through libc's `syscall` wrapper, against the mapped executable and
  libraries, as a profile's samples are resolved, and takes a site for a lock where a function
  inlined there or holding it is std's `Mutex::lock_contended` or `RwLock`'s `read_contended` or
  `write_contended`, glibc's `lll_lock_wait` or a `pthread_mutex_*lock` or
  `pthread_rwlock_*(rd|wr)lock`, or the futex operation takes a priority-inheriting lock. A lock
  of its own futex, as parking_lot's, counts as a futex wait alone, as does a wait on a futex
  shared between processes that no traced wakeup ended, since another process may have woken it
  on a CPU swole does not trace.

Each is sampled, between the least and most one sample's calls waited. Samples grow from one call,
doubling while one takes under 10 ms, to as many calls as a timed sample, and swole reads the rings
while a sample runs, each time one holds 64 KiB. A sample whose events lost a record, as each
counts, which a burst of other processes' records on its CPUs can cause as well as its own, counts
nothing, and no later sample takes as many calls; a side left with no sample fails the run. A
trace counts its losses from Linux 6.0 on. A
benchmark that times itself has none, since its calls may hold waits its time leaves out. A sample whose records
miss one of its clock's windows, as when the benchmark moves its thread off the CPUs swole traces,
fails the run. A trace needs the host's tier L-1, as
[Capabilities](#capabilities) says, and its tracepoints' IDs from tracefs, as
[Privileges](#privileges) grants; a run without them says why and has no waits.

### Cores

On Linux, `bench` leases one physical core once its builds are done and times every benchmark
process that runs no other thread on that core's first hardware thread swole may run on, so a sample never migrates and a pair's two sides
run on one core. The lease is an advisory lock on a file in `/dev/shm/swole`, shared by every
user, which the run releases and the kernel drops however the run ends: no other `swole bench` uses any hardware
thread of the core meanwhile, so concurrent runs take disjoint cores and never contend through an
SMT sibling. A run takes the last free core, leaving the first, where the kernel does most of its
own work, for last, and when other runs hold them all, waits until any one frees. On a hybrid Intel host it
takes a performance core, counted by the `cpu_core` PMU, while `quick` counts on the PMU of the
most CPUs. Each benchmark starts on the run's core and every other core no other run leases, so
one that checks at setup that it may use the host's CPUs can, and narrows to the one CPU, in a new
process, once its first call runs no other thread. Where other runs lease every other core and
the run's own has no SMT sibling, that spread would be one CPU, which a benchmark sized to the
host fails at setup, so the run waits for another core to free instead; a host swole may use one
CPU of gets it. Runs that all hold a core while they wait for a second would wait forever, so the
one on the last core fails, naming why, and frees its core for the rest. One whose first call runs
another thread would have its
threads serialized on one CPU, so it keeps those cores until it is counted, and the run says so;
its counter passes run there too, and count every thread, as above. One whose threads start only
later is timed and counted again on them.

Windows leases no core: on a hybrid host, every pass, timed, counted, or counting allocations,
runs on the performance cores, as its counts do, elevated or not, on whichever of them Windows
schedules; on a host with one kind of core, anywhere.

The lease keeps other `swole bench` runs off the core, not the host's other processes, which
the run says unless the kernel excludes the CPU from scheduler load balancing (`isolcpus`, listed in
`/sys/devices/system/cpu/isolated`); even then a task pinned there may still run on it.

Where swole may write the core's cpufreq policy, and the policy sets no CPU outside the core, a
run switches the core to the `performance` governor, recording what it changed first in a journal
beside the lease that only its user may write, and restores the governor and energy preference
when it exits or a SIGINT, SIGTERM, or SIGHUP ends it; the next run of that user to lease the core
restores what a run killed outright left. Elsewhere
it times under the host's governor and says why. Either way the governor it times under enters
the [fingerprint](#fingerprints), so times under two governors never share a series. sysfs
attributes take a group and mode, so a host grants its benchmarking group the governors and
energy preferences at boot:

```bash
# /etc/tmpfiles.d/swole-cpufreq.conf
z /sys/devices/system/cpu/cpufreq/policy*/scaling_governor               0664 root wheel -
z /sys/devices/system/cpu/cpufreq/policy*/energy_performance_preference  0664 root wheel -
```

## Allocations

Every mode counts each benchmark of swole's harness's heap allocations: `alloc_count`, the
allocations a call makes; `alloc_bytes`, the bytes they ask for; `peak_live_bytes`, the most
bytes the call's own allocations hold at once, which a free of a block allocated before the call
never lowers; `retained_bytes`, the heap the call still holds when it returns, its returned
value included: the bytes it allocated less every byte it freed, blocks from its setup included,
so a setup structure the call regrows counts only its growth, and a call that frees more than it
keeps, such as one that drops its input, reads negative; and `setup_bytes`, the heap the call
starts with that the process did not hold before the case's setup: the same net change, from just
before the setup to just before the call, so it holds the input the call reads, whatever steps
and the uncounted call before it left, and whatever else the process keeps from then, such as a
thread's, but not an arg's own heap, which swole builds as it lists the cases. A benchmark that defers its frees, as an epoch-based collector does, flushes them
inside the call for them to count. They count in a
pass of their own, one process that sets the benchmark up and calls it twice, as a count does,
under an interposer of glibc's allocator (`malloc`, `calloc`, `realloc`, `reallocarray`, `free`,
`posix_memalign`, `aligned_alloc`, `memalign`, `valloc`, `pvalloc`), which the harness has count
only between the same requests that bracket a count, so neither setup, the first call, nor the
call's output's drop counts toward the call's own measures: a structure kept across calls that
the first call grows to fit reads no growth in the second, but in `setup_bytes`, which counts from
just before setup to the first request. The interposer tracks every block it hands out from the start of
the process, so a free during the counted call knows the size of a block from before it, though
not of one the loader allocated before the interposer found the allocator. A `realloc` counts as
an allocation of its new size and a free of the old block. No other pass loads the interposer, so
its hooks' instructions are in no count, cycle, or time. Beside `quick` and `sim`, the pass runs
under the [preload](#randomness-and-the-clock)'s randomness and clock and a padded launch, as
their counts do; beside `bench`, under the host's, as its times do. On macOS, `bench` inserts an
interposer of libSystem's allocator with `DYLD_INSERT_LIBRARIES`. On x86_64 Windows, `bench` starts
the pass's process suspended and injects a library, with a thread of its own that calls
`LoadLibraryW`, that rewrites the `HeapAlloc`, `HeapReAlloc`, and `HeapFree` entries of every
module's import and delay-load tables, kernel32's or an API set's, and of every module the process
loads later as the loader reports it, which Rust's allocator and the C runtime's `malloc` reach; a
library that does not load fails the pass. A heap call that passes through none of those entries,
as `LocalAlloc` or a direct call of ntdll's `RtlAllocateHeap` does, goes uncounted, and a private
heap's `HeapDestroy` frees none of its blocks from the counts. The library also counts each thread
that starts once it loaded, so a thread a call starts and joins still marks it, while the injecting
thread, there before it loaded, does not. On aarch64 Linux, `bench` reports
that allocation counts are unavailable.

A call no other thread ran beside, as the harness [watches](https://github.com/kixel-ai/swole/blob/main/crates/swole/README.md#how-it-runs),
counts exactly, the same on every run, but for one whose allocations follow an input the host
decides. One beside which another thread ran, even one that never allocates, or whose setup
did, even one it started and joined, is sampled: the
interposer counts every thread's allocations and cannot tell whose each was, so the pass runs
five times and each measure is the median of the five, with their least and most, marked `~` in
the tables. A compare's change of a sampled measure says whether it is within the spread of the
two sides' samples or beyond it, and with one side's spread alone, nothing more than its `~`.
A change of `retained_bytes` or `setup_bytes` is its signed difference in bytes, never a
percentage, which from a base at or below zero would read backwards. No throughput divides
`setup_bytes`, since the call processes none of what setup holds.

A benchmark whose global allocator never reaches glibc's `malloc`, as a `#[global_allocator]`
that maps memory of its own or a static allocator that defines `malloc` in the executable does,
has no allocation counts rather than counts of none: the harness first allocates through the
global allocator under the interposer and, when it sees nothing, says so, and swole names the
benchmark on stderr. A static executable, which loads no interposer, fails the pass. On Windows,
Rust's allocator asks the heap for room to align a block past 16 bytes itself, so such a block's
`alloc_bytes` exceeds its layout's size.

`--out` holds the five as `alloc_count (<fingerprint>+<interposer>)` and the rest, the mode's
fingerprint followed by a hash of the interposer that counted them, since a change to how it
counts can move them, and the hash of [what the benchmark reads](#what-a-benchmark-reads) when it
reads any, beside the headline for each benchmark that has them, a sampled one's with its `lower_value` and `upper_value`.
`--report` marks each as the allocation pass's (`"pass":"allocation"`) and says whether it is
`sampled`, and adds `alloc_churn`, the bytes a call allocated for each byte of its peak.
When the harness supports it, each benchmark's `alloc_profile` reports `size_histogram`,
`realloc_growth_count`, `realloc_moved_count`, and `sampled` for each side. Each successful allocation or resize
contributes its requested size to one bucket, with inclusive upper bounds of 16, 64, 256, 1024,
4096, and 65536 bytes, and a final bucket with `max_bytes: null`. Growth counts successful
resizes of tracked blocks to a larger requested size. Moves count successful resizes that
return a different address for a non-null input. Sampled profiles come from one window whose
allocation count is the median. In `sim` the heap pass runs under Valgrind so it uses
the same guest CPU features as the instruction count.

### Sites

`sim` also names where each benchmark's allocations come from, from the Callgrind profiles it
already reads: Callgrind names each call into glibc's allocating functions by up to 40 callers on
its stack (`--separate-callers`, which moves no count, so no fingerprint), and an allocation's
site is the first of them in the workspace's own crates, else the first outside the allocator,
glibc, and Rust's standard library, whose generic helpers count as the code that called them, with
the function it called toward the allocator: `` `a::fill` → `<alloc::raw_vec::RawVec<u64>>::grow_one` ``.
A `#[global_allocator]`'s own code, under Rust's allocation shim, counts as the allocator's. A call
one allocating function makes to another, as `realloc` of no block makes to `malloc`, is the outer
call's allocation, so the sites partition the allocations as the allocation pass counts them. A
direct call from glibc's `realloc` to its `free` identifies a resize to zero, which only releases
the old block. For a call no other thread ran beside, a benchmark whose sites do not add up to its
`alloc_count`, as one whose allocation failed, which Callgrind sees as a call and the pass does not
count, names no sites, and swole says so on stderr with both counts; its counts stand. A sampled
benchmark's sites are its first run's. `--report` writes every site of each side under the
benchmark's `alloc_sites`, the most allocations first (`function`, `calling`, `allocations`), and a
`<base>` compare prints, below the functions behind each change, the three to five sites whose
allocations moved a benchmark's most its way, as it picks [functions](#compare). Sites count calls,
not bytes, since Callgrind sees no call's arguments.

## Recorded counts

A benchmark's own [counts](../crates/swole/README.md#recorded-counts), such as worker turns, come
beside swole's measures in every mode, unit `count`, and divide by a declared
[throughput](../crates/swole/README.md#throughput) as other counts do, such as `turns/item`. They
enter no fingerprint: they are the benchmark's output, as its instructions are.

- `sim` reads them from the Callgrind run. A call alone repeats exactly under the preload, so its
  counts are exact; one beside which another thread ran counts five times, each the median of the
  five with their least and most (`~`), as its instructions are.
- `quick` reads them from its counting call, in each pass's process: exact when the passes agree,
  else their median with their least and most (`~`).
- `bench` reads each timed sample's total over its calls, a call's share each, and reports each
  side's median with its interval, never as exact, since native counts can move. A paired run
  pairs them, and their shares of a byte or an item, as it pairs times: the change is the median of
  each pair's head over base with its interval, or, where a base sample counted none, the change of
  the medians, marked within or beyond their intervals.

The harness prints only the counters a call or sample added to, so a counter added to only on some
path counts as zero in each run or sample of that side that lacks it. `--out` holds each
as `<counter> (<fingerprint>)` beside the headline, with the
[environment's hash](#what-a-benchmark-reads) where the headline's has it, unit `count`, a sampled
one's or `bench`'s with its `lower_value` and `upper_value`. `sim` and `quick` fail if any recorded
count reaches `9,000,000,000,000,000`, the limit for reporting exact counts.

## Diagnostics

Beside each measure a run takes, swole derives the ratios that say why a benchmark runs as it
does, each where the run took what it divides, into the details table and `--report`:

- misses per thousand instructions (`MPKI`): natively the L1 data and instruction, last-level,
  and data and instruction TLB misses and the branch mispredicts, in each ring (`L1d MPKI:u`),
  and under `sim` the simulated L1 instruction and data, last-level, and branch misses
  (`LL MPKI`);
- the branch miss rate, mispredicts over branches;
- the kernel's share of the instructions, where tier L1 counts both rings, and under `bench`
  except on Windows, which charges CPU time a whole tick at a time, of the CPU time, from rusage;
- under `bench`, where one clock times each whole sample, except on Windows, which charges CPU time
  a whole tick at a time, `CPUs busy`: the process's average CPU
  occupancy, the CPU time it used, user and system, over its samples' wall clock, as the harness
  measures both, sampled between the least
  and most one sample was, since the scheduler moves it. Under one, the process was off the CPU,
  as on a lock or I/O, or when the host ran something else; over one, it ran threads in parallel,
  any of the process's beside the benchmark's own included;
- `cycles/ref-cycles` in each ring, counted in one group over one window, which falls as the core
  throttles and rises with turbo; or, where the PMU counts no reference cycles, under `bench`, an
  `estimated clock:u` in GHz, the counted cycles over the timed process's user time, which also
  holds what a sample ran between calls. The estimate requires the user-time range to stay
  above zero.
- the top-down breakdown under `bench`, each a percentage of the dispatch slots: the first level's
  retiring, bad speculation, frontend bound, and backend bound, and the second level's split of
  each, heavy and light operations, branch mispredicts and machine clears, fetch latency and
  bandwidth, and memory and core bound. Intel's performance cores count it as `slots` and its
  top-down metrics, which `rdpmc` would read as fractions, so the harness reads that pass with
  `read()` alone, marked `(read)` in the probe's passes. Intel's shares divide the first-level
  events by their sum, as perf does, so rounding the performance cores' hardware fractions
  cannot make the shares exceed the slots. On AMD Zen 4 and 5, swole counts the events perf's own
  metrics divide (`de_no_dispatch_per_slot.*`, `ex_ret_ops`, and the rest, by perf's names).
  It uses six or eight slots a cycle and includes the SMT sibling's share where the PMU has a
  counter to spare. If the counted categories disagree with the budget at the window edges,
  swole divides by the greater of the slots and the accounted total. The breakdown counts user
  space alone and splits each AMD first-level share using a pair counted together. On AMD the
  fetch latency estimate scales with the same slot budget as frontend bound.
  Top-down percentages average five rounds, marked sampled (`~`) with the least and most
  observed. Each round divides its own slots, and single-threaded benchmarks repeat only the
  passes that feed the breakdown. Counters and same-group ratios from those passes also show
  their observed range.

A ratio of a sampled measure is sampled, its spread the widest its inputs' allow. A percentage's
change shows in points (`pp`).

A paired `bench`'s regression, a slowdown whose whole interval lies above no change, and a
compare's, a headline count, or `sim`'s estimated cycles, grown past its spread, names its likely cause in a column beside it, from the
first two of these its measures show, each citing the measure on both sides: `throttled`
(`cycles/ref-cycles:u` fell 2%; never the estimated clock alone), `off-CPU` (`CPUs busy` lost 0.1 and
ended under 0.9), named, where a [trace](#off-cpu-waits) split it, for the narrowest wait that
gained half or more of the off-CPU time a call gained, `lock contention`, `futex wait`, `blocked`,
or `runnable`, citing it beside `CPUs busy`, `more instructions` (1% more), `memory-bound` (the last-level, L1 data, or data
TLB MPKI grew by a quarter and 0.1, or the breakdown's memory bound gained 3 points), else
`backend-bound` (its backend bound did), `branch mispredicts` (its miss rate, MPKI, or share),
else `bad speculation`, `frontend-bound`, `kernel` (its share gained 5 points), and for a time that
moved 1 to 3% with its instructions, branches, and some MPKI counted on both sides the same,
and the breakdown's frontend bound, where it counts one, grown past its spread,
`likely code alignment`: the same code at other addresses, as an unrelated change can shift it.
A sampled measure counts only past its spread, a side counted once past its one value.

### Findings

A standalone `sim`, `quick`, or `bench` run flags where each benchmark is worth investigating,
after its other tables: a `Findings to investigate` table, every finding of a suite of at most ten
benchmarks or with `--all-details`, else each one's likeliest, and in `--report` each benchmark's
`findings`, the likeliest first. Each holds its `kind`, its `impact` (how far past its threshold its
evidence is, the bound nearest the threshold over it, or the reverse for a measure that must stay
over one), its `severity` (`high` from 4, `medium` from 2, else `low`), a `summary` saying where to
look, and the `evidence` it cites, each measure as the report holds it, with the `threshold` it is
past and its `direction`, `above` or `below`. A sampled measure flags only when its whole spread
is past: its least above a threshold, its most below one.

| kind | flags |
|---|---|
| `alloc-churn` | `alloc_churn`, `alloc_bytes` over `peak_live_bytes`, above 10 |
| `alloc-count` | above 1 allocation per 1000 instructions |
| `tiny-allocs` | above 50% of 100 or more allocations at 64 bytes or fewer, from an exact `alloc_profile` |
| `realloc-moves` | above 16 resizes that moved their block, from an exact `alloc_profile` |
| `major-faults` | above 0.01 major faults a call, always `high` |
| `minor-faults` | above 1 minor fault a call, as glibc's `mmap` of each allocation over 128 KiB takes |
| `dtlb-misses`, `itlb-misses` | `dTLB MPKI:u` or `iTLB MPKI:u` above 1 |
| `ll-misses`, `l1d-misses`, `l1i-misses` | last-level MPKI above 1, L1 data above 20, L1 instruction above 5 |
| `hot-code-bloat` | under `sim`, `l1i-misses` with one function holding half or more of the I1 misses, which it names |
| `branch-misses` | a branch miss rate above 5%, or branch MPKI above 5 |
| `kernel` | the kernel's share of a sample's CPU time, or of the instructions unless inherited counters counted them, above 20% |
| `off-cpu` | `CPUs busy` below 0.9, as `lock-contention`, `futex-wait`, `blocked`, or `runnable` where a trace names the wait |
| `low-ipc` | `IPC:u` below 1, as the dominant top-down share where the PMU counts one: `memory-bound`, `core-bound`, `backend-bound`, `branch-mispredicts`, `machine-clears`, `bad-speculation`, `fetch-latency`, `fetch-bandwidth`, or `frontend-bound` |
| `quadratic-scaling` | a sweep fit as `O(n²)`, on its largest size, always `high` |

`sim` and `quick` count one call after one warm-up, whose cold caches and predictors put a short
call past every MPKI threshold, so there an MPKI or branch miss rate flags only once the call took
10,000 misses or more in every sample, and a low IPC only once it ran 10,000,000 instructions. A fault's count
covers a sample's setup beside its calls, so its finding names either, and `bench` reports each
fault count with the least and most a sample took a call. A call's `retained_bytes` flags nothing: the harness drops a returned value
after the call, and a dropped input frees memory, so only growth across calls would show a leak.
A comparison names causes instead, and writes no `findings`.

## Scaling

A benchmark whose `#[bench(args = [..])]` are positive numbers, such as `[100, 1_000, 10_000]`, or
byte sizes such as `32B` and `16KB`, is a sweep when it has at least three distinct sizes and the
largest is ten times the least. Every numeric argument reads as a size, so a sweep of thread
counts or seeds gets a class too, and means little. After the details, swole fits each sweep's
instructions, estimated cycles (`sim`), allocations (`alloc_count`), and under `bench` wall-clock
time to its size `n` as a constant beside `O(1)`, `O(log n)`, `O(n)`, `O(n log n)`, or `O(n²)`
growth. Predictions must be within a factor of 1.5 of every observation in either direction.
If no class meets that bound, the sweep is `unfitted`. Among accepted classes, BIC scores
the best squared log error within the bound and the simplest class within 2 of the best wins. A count that varies
between runs, and every wall-clock time, is sampled (`~`) and fits against 5% noise instead
of 1%. A measure that is zero at any size has no class, since no ratio of it is defined,
and neither has a time a benchmark returns itself.

With `<base>`, rows show class changes such as `O(n) → O(n²)` marked `regressed` or `improved`.
Rows with an `unfitted` side show both results and leave the verdict empty. A note counts the
measures that held their fitted class and the sweeps whose sizes overlap too little to compare.
Both sides fit the sizes both ran, against the noise of the noisier side. A class change is
suppressed when one growth curve, with its own fixed cost on each side, explains both sides
within the noise. Narrow sweeps or sizes under a hundred can fit a neighboring class.

`--report` records every fitted sweep under a top-level `scaling` object, keyed by benchmark
(its argument left off) and then measure, and omits it when no sweep fits. Each holds each
side's `class` (as the table names it, or `unfitted`) and the `sizes` it was fitted over,
`sampled` when it fit against the 5% noise, and with `<base>`, where both sides fit, a `change`
of `held`, `regressed`, `improved`, or `apart` (sizes overlap too little to compare, so each side
fits alone). Unlike the table, it keeps the sweeps that held, and those only one side ran:

```json
"scaling":{"benches/vec.rs::push":{"instructions":{
  "base":{"class":"O(n)","sizes":3},"head":{"class":"O(n²)","sizes":3},"sampled":false,"change":"regressed"}}}
```

## Inspect

`swole inspect [--native] <benchmark> [<base>] [-- <cargo bench args>]` says where one benchmark's simulated
cost falls inside its hot functions, so a missed vectorization, an inlining change, a bounds
check, or bloated code reads off one command. It builds the benchmarks with symbols and line
tables, like `bench`, and runs the one named, a whole name or any part that names only one,
under the `sim` Valgrind with Callgrind dumping every source line and instruction
(`--dump-line=yes --dump-instr=yes`); `sim` itself leaves both off, so bulk counts stay fast.
It is Linux's, like `sim`, and disassembles with `objdump`, which the flake's wrapper and dev
shell carry. It fails if the input trace is missing, corrupt, or incomplete. For a single-threaded
run, the report warns above the profile if a measured call reads the environment or files, or if
a watched harness leaves no measured window. It prints:

- the benchmark's estimated cycles and instructions, and the hottest functions by self cost, each
  with the byte size of its symbol in the benchmark's executable, and that executable's whole
  `.text`;
- the source lines whose cost is greatest, each with its text;
- the disassembly of the three hottest functions of the benchmark's own executable, each executed
  instruction with the instructions and cycles it cost and its source line, the hottest 120 when
  more ran.

Valgrind cannot run code paths that need CPU features it lacks, such as AVX-512, and it models
a fixed cache and branch predictor, so it cannot show what real hardware does. `swole inspect
--native <benchmark>` does instead: it builds and times the benchmark as `bench` does, on a leased
core, then samples its timed calls with precise cycles (`cycles:pp`) until it holds 20,000 samples
(about a second at 5 GHz, longer at the coarser periods it takes while the kernel throttles it), or
for 10 s at most, saying so when that leaves it short, and
prints each function's, source line's, and instruction's share, the three hottest symbols
disassembled, `global_asm!` code with no line table and shared libraries' among them. Intel's PEBS
lands each sample on the instruction that stalled, and each stands for its period's cycles. AMD's
IBS op tags whichever op dispatches next, so unweighted its samples track the mix of ops, not where
time goes; each instead weighs its op's tag-to-complete latency, the cycles from dispatch until its
result was ready, decoded from the sample's raw `IbsOpData`. Those are shares of sampled latency,
not of cycles: ops in flight together each count the wait they share, so an op waiting on a stalled
load's result (such as the bounds check after it) takes a share of the load's stall. They find where
ops wait, and the report labels them so. Shares move with the host's load and the core's other
hardware thread, latency-weighted ones most where the host's other work evicts the benchmark's
cache, so the report says they are one run's. It needs what `bench`'s [function
sampling](#functions) needs, `perf_event_paranoid` at most 0 or `CAP_PERFMON`
([Privileges](#privileges)), and fails rather than sample imprecise cycles, whose samples land past
the stalled instruction: on a host with neither IBS op nor an Intel CPU, and on one with no precise
PMU. It also fails on an IBS sample whose raw data it cannot read as its op's, or when every sample
weighs nothing; IBS samples with no recorded address or no consistent latency weigh nothing, and
the report counts them. It takes no `<base>`.
[docs/native-inspect.md](https://github.com/kixel-ai/swole/blob/main/docs/native-inspect.md) records
the spike that measured both vendors' samples.

With `<base>`, a commit, it profiles `<base>` in compare's worktree too, and instead prints each
count, symbol size, and `.text` as base → head, the source lines whose cost moved most, and for
each hot function both sides have, a diff of its disassembly: each instruction only one side
has, with its cycles and source line. Instructions compare by their text, less absolute
addresses and displacements from the instruction pointer, which a function's moving shifts, so
only a changed instruction reads as changed; source lines compare by file and number, so a line
the change moved reads as changed. A run counts once, so a benchmark that ran another thread
beside it says its costs can move.

Every `--report` of `sim`, `quick`, and `bench` also records `text_bytes`, the size of the
`.text` of the executable each benchmark ran in, by side, read after the run, so a regression
in code size shows without inspecting.

## Bisect

`swole bisect <good> <bad>` finds the first commit that regressed a benchmark, in one command. It
counts `<good>` and `<bad>` with every benchmark (or those `--benchmarks` lists), picks the headline
that rose most past the spreads of both sides, a benchmark's instructions or, under `sim`, its
estimated cycles, and halves the commits between them on `<bad>`'s first-parent history, counting
only that benchmark at each midpoint. A midpoint within a quarter of the gap between the two sides' samples of either takes
that side; one in the middle half, or whose samples reach into the other side's, fails the run,
since a regression spread over several commits, or lost in noise, has no first one. The search
assumes one good-to-bad transition: a regression, its revert, and its reintroduction can name the
reintroduction. It prints the first bad commit and a table of every commit it counted, showing
sampled readings with their ranges. Below the table, it compares the culprit to its first parent,
showing a likely cause and the functions and allocation sites that moved when available. Function
and allocation-site profiles come from `sim`.

Each step checks its commit out in [compare](#compare)'s cached worktree under `~/.cache/swole`,
so the caller's working tree, index, and stash are untouched and the build products of one step
serve the next: a step recompiles what its commit changed, not the workspace. It counts as `sim`,
exact across hosts that share a fingerprint, unless `--mode quick` asks for the faster native
count, which takes each reading once. `quick` counts the culprit and its predecessor a second time,
shows the range of both counts, and requires each confirmation to match its original verdict and
benchmark fingerprint. `bench` is refused, since a wall clock is too
noisy to halve a span by.

It fails, naming the commit, when a midpoint does not build, lacks the benchmark, or counts under
another host's fingerprint (the rustflags a commit gives its build do not count, as in [compare](#compare)), and when `<good>` and `<bad>` count under two, `<good>` is not on `<bad>`'s
first-parent history, or `<bad>` counts no more than `<good>`. It reads `--benchmarks` as every
command does, a file of names, and takes neither `--out` nor `--allow-missing`.

`--report <file>` writes a JSON report on success with `schema_version: 1`, `mode: "bisect"`,
and `count_mode: "sim"` or `"quick"`. It records the full SHAs of `culprit` and `predecessor`,
the selected `benchmark` and `measure`, and `steps` in measurement order. Each step records its
commit, subject, reading, and good or bad verdict. `base` and `head` hold the predecessor's and
culprit's measures, with series labels in `base_fingerprint` and `fingerprint`, respectively.
`quick` includes the confirmations in the ranges of the two steps and of the measures observed in
both counts. `attribution` holds the same function and allocation-site changes as the tables when
both sides have profiles. A change's `base` or `head` is `null` if that side's profile lacks the
function or site. For a sampled profile the changes describe the first run.

## Output

stdout keeps a large suite's results short: each headline table prints every benchmark, sorted
by its change. The details table shows benchmarks that moved, were added or removed, or changed
timer kind. Of each, it prints only the rows that moved, with a note of what it
left out; a suite of at most ten benchmarks prints every one, and `--all-details` every row of
every one. A run without a base moves nothing, so a suite of more than ten prints no details,
and says so. `--report` holds them all. A change from an exact zero shows the absolute change, as
`+3`, rather than a percentage of none.

`--out` writes each benchmark's headline measures, available heap allocation measures, and
recorded counts. It fails if the file would exceed the 1 MiB Kixel Quest reads. `sim --out` and
`quick --out` write one sample of the run's commit: `sim`'s instructions and estimated cycles,
`quick`'s `instructions:u (...)`, and for a benchmark counted several times, each measure's median
with the least and most of its samples:

```json
{"samples":[{"metrics":{"benches/varint.rs::varint::encode[1]":{"estimated cycles (x86_64-3059cd1d9e65)":{"value":15467},"instructions (x86_64-3059cd1d9e65)":{"value":12345}},
                        "benches/pool.rs::spawn":{"estimated cycles (x86_64-3059cd1d9e65)":{"value":512330,"lower_value":509914,"upper_value":515102},
                                                  "instructions (x86_64-3059cd1d9e65)":{"value":402614,"lower_value":402137,"upper_value":403005}}}}],
 "units":{"estimated cycles (x86_64-3059cd1d9e65)":"cycles","instructions (x86_64-3059cd1d9e65)":"instructions"}}
```

`bench --out` writes the working tree's times as the run's own sample, and with a base, the
base's as a sample naming its commit. Each side's time, allocations, and recorded counters
name that side's build fingerprint. The comparison table marks paired rows
`environment changed` when the fingerprints differ.

```json
{"samples":[{"commit":"<the base's full commit ID>","metrics":{"benches/varint.rs::encode[300]":{"time (x86_64-1a2b3c4d5e6f)":{"value":20.3}}}},
            {"metrics":{"benches/varint.rs::encode[300]":{"time (x86_64-1a2b3c4d5e6f)":{"value":19.2}}}}],
 "units":{"time (x86_64-1a2b3c4d5e6f)":"ns"}}
```

`--report <file>` writes every measure of every benchmark, by side, as JSON: its
`schema_version`, the mode, the
fingerprint and its inputs, the base's commit when there is one, and for each benchmark, each
side's measures by name, each a `value` and a `unit` (a call's share, for `bench`), and for one
counted several times, the `lower` and `upper` of its samples, for `sim` every
[simulated event](#simulated-cycles) and the estimated cycles, whether
another thread ran beside it, the `text_bytes` of the executable it ran in by side, for a `sim`
run without `<base>` each benchmark's [hot functions](#hot-functions) as `functions`, for `quick`
compares each measure's learned [noise floors](#noise-floors) as `noise`. In a `bench` report,
each side's `time` is the duration it measured. The benchmark's `timers` object has `"wall"` or
`"own"` for each measured side. Use `change` for the timing comparison and its raw 95% interval,
which are available when both sides use the same kind of timer, and its `verdict` and `cutoff`
for whether it moved against its [floor](#timing-floors) (the cutoff is `null` for a benchmark
whose pairs are too few for an interval at the run's significance), whose `deviation`, in logs,
and `pairs` are its `noise`. A benchmark
that declares its [throughput](https://github.com/kixel-ai/swole/blob/main/crates/swole/README.md#throughput) has each count and its
allocations' per byte or item beside it, such as `estimated cycles/byte` or `instructions:u/byte`,
and under `bench` a `throughput` in `bytes/s` or `items/s`, except for a benchmark that times itself, whose returned time is not wall clock:

```json
{"schema_version":2,"mode":"bench","fingerprint":"x86_64-1a2b3c4d5e6f","host":["arch: x86_64","..."],"base":"<the base's full commit ID>",
 "benchmarks":{"benches/varint.rs::encode[300]":{
   "base":{"time":{"value":20.3,"unit":"ns"},"instructions:u":{"value":81.0,"unit":"events"},"user time":{"value":20.1,"unit":"ns"}},
   "head":{"time":{"value":19.2,"unit":"ns"},"instructions:u":{"value":77.0,"unit":"events"},"user time":{"value":19.0,"unit":"ns"}},
   "timers":{"base":"wall","head":"wall"},
   "change":{"value":0.9458,"lower":0.9412,"upper":0.9501,"unit":"head/base","verdict":"faster","cutoff":1.0118},
   "noise":{"deviation":0.0021,"pairs":9}}}}
```

In a paired `bench` report, `fingerprint` and `host` describe the working tree's build.
When the base's build fingerprint differs, the report adds `base_fingerprint` and `base_host`.
If the working tree builds no selected benchmarks, `fingerprint` and `host` describe the base.
Each sweep's complexity class is under `scaling`, as [Scaling](#scaling) says.
A `quick`, `sim`, or `bench` report holds the host checks the run depends on under
`capabilities`, as [Doctor](#doctor) says.
A `sim` report also holds `hidden_cpu_features`, the host's CPU features its simulator hides, and
`skipped_by_valgrind`, the benchmarks either side lists natively alone, as
[CPU features Valgrind hides](#cpu-features-valgrind-hides) says.

`schema_version` is 2 for `bench` and 1 for `quick` and `sim`. In `bench` v2, AMD IBS
function profile values are dispatch samples per call. In `bench` v1, they were scaled
by the sampling period and labeled cycles. Read the version and the profile's `unit` when
comparing reports. A version moves when an existing field changes meaning or goes away.
New fields can be ignored by readers of the same version.

A benchmark's name is the one its hooks dump, which for CodSpeed's crates is the file
relative to the repository, then its group, function, and parameter: the same name CodSpeed
gave it, so only the measure differs. The harness names its own the same way, by
[file, module, function, and argument](https://github.com/kixel-ai/swole/blob/main/crates/swole/README.md#names).
