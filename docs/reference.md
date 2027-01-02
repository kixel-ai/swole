# swole reference

The complete specification of what swole measures and how: every mode, measure, guarantee, and output format. [README.md](../README.md) is the overview, [the agent skill](../skills/swole/SKILL.md) (`swole skill`) teaches coding agents to use swole, and [agent-workflow.md](agent-workflow.md) says how to install it.

Measures each benchmark in one of two modes over the same compiled benchmark targets, and
writes the measures as Kixel Quest's `metrics.json`, or compares a base commit with the working
tree:

- `swole sim`, what gates a merge, counts its instructions and [simulates](#simulated-cycles) its caches and
  branches under SwoleSim, swole's own binary translator for x86_64 and aarch64 Linux with glibc, one SwoleSim process a job, in
  parallel across the host's cores, the same on any host that shares its
  [fingerprint](#fingerprints): hosted CI, a self-hosted runner, or an agent's own, with no
  third-party service in the loop.
- `swole bench`, what gates a release, [times](#bench) them by wall clock on x86_64 or aarch64 Linux
  with glibc, macOS, or x86_64 Windows, alone or paired with a base commit's, beside what each process
  used and the basic perf counters the host's [capabilities](#capabilities) allow (on x86_64 or aarch64 Linux with glibc).

Each mode also counts each harness benchmark's [heap allocations](#allocations), with no
privilege. `sim` counts them in the same SwoleSim pass as its instructions. `bench` uses a separate
pass on x86_64 and aarch64 Linux with glibc and on macOS.

Benchmarks are plain `#[bench]` functions written with [its harness](../crates/swole/README.md).

Four crates:

- [`swole`](../crates/swole/README.md), the harness a benchmark target puts in its `[dev-dependencies]`;
- `swole-macros`, its `#[bench]` attribute;
- `swolesim`, the published internal simulator companion used by the runner;
- `cargo-swole`, the runner, installed as both `swole` and `cargo swole`.

```bash
# On x86_64 or aarch64 Linux with glibc, macOS, or x86_64 Windows with MSVC:
cargo install --locked cargo-swole
# Or install an attested prebuilt binary:
cargo binstall cargo-swole
# Or run it from Nix, pinning a revision with github:kixel-ai/swole/<rev>:
nix run github:kixel-ai/swole -- sim --out metrics.json
```

The runner and harness share a [wire protocol](#wire-protocol) version rather than a release: the runner refuses a
harness speaking another protocol, which only changes when their contract breaks, and the error
names the side to upgrade. Between releases the protocol may change without a raise, so a Git or
Nix build of a revision pairs with the harness at that same revision. An exact `swole = "=<version>"`
requirement is no longer needed: a caret requirement lets `cargo update -p swole` and Dependabot
move the harness. `sim` and `inspect` run on x86_64 and aarch64 Linux with glibc, and
`inspect --native` on x86_64 Linux alone.
The runner includes SwoleSim and the disassembler.

Run `swole --help` for the installed runner's commands, and `swole <command> --help` (or `-h`) for
the options that command takes, with examples. `swole --version` or `-V` prints the runner's version.

```text
swole sim [<base>] [--filter <pattern>... | --benchmarks <file|->] [--allow-missing] [--out <file>] [--report <file>] [--json | --all-details] [--jobs <n>] [[--build <command>] --program <command>... | [<selectors>] [-- <cargo bench args>]]
swole bench [<base>] [<selectors>] [--filter <pattern>... | --benchmarks <file|->] [--out <file>] [--report <file>] [--json | --all-details] [-- <cargo bench args>]
swole inspect [--json] <benchmark> [<base> | --base-dir <folder>] [<selectors>] [-- <cargo bench args>]
swole inspect [--json] --native <benchmark> [<selectors>] [-- <cargo bench args>]
swole list [--json] [--filter <pattern>... | --benchmarks <file|->] [<selectors>] [-- <cargo bench args>]   # one name per line, none run
swole fingerprint sim|bench
swole test [<filter>...] [--timeout <dur>] [--jobs <n>] [--no-fail-fast] [--no-clippy] [--allow-warnings] [--no-sandbox] [--real-time] [--shuffle <seed>] [--ignored] [--no-cache] [-- <cargo test args>]
swole check [--no-clippy] [--allow-warnings] [--no-cache] [-- <cargo test args>]
swole doctor [--json]   # what this host lets swole measure and test, and how to grant the rest
swole skill             # the agent skill for this version, a SKILL.md
swole --version
```

With `<base>`, a commit, each mode measures `<base>` as well as the working tree and prints
each change, as [Compare](#compare) says; `--out` is then `bench`'s alone, and `--allow-missing`
none's. Elsewhere than x86_64 and aarch64 Linux with glibc, `sim` and `inspect` fail before any checkout or build, naming `swole bench`.

Every option that takes a value takes it as `--flag <value>` or `--flag=<value>`.

`<selectors>` are Cargo's own flags that `sim`, `bench`, `inspect`, and `list` pass on, in any
order with `<benchmark>` and `<base>`: `-p`/`--package <name>`, `--bench <name>`,
`--features <list>`, `--all-features`, `--no-default-features`, and `--manifest-path <path>`, as
in `swole sim main -p moq-net --bench varint`. Cargo's other flags go after `--`, following the
selectors: one given before it fails, naming what to pass instead.

After `--`, use `--manifest-path <path>` for the manifest. Swole refuses Cargo's short `-m`
spellings there so its metadata and Cargo's build always select the same manifest.

`swole test` and `swole check` [build and run the workspace's tests](#test) rather than its
benchmarks.

`swole skill` prints [skills/swole/SKILL.md](../skills/swole/SKILL.md) as this version of swole shipped
it, byte for byte, and takes no arguments.

`cargo swole <command>` is the same as `swole <command>`.

## Contents

- **CLI & selection:** [Selecting benchmarks](#selecting-benchmarks)
- **Simulated counts (`swole sim`):** [What it counts](#what-it-counts) · [Simulated cycles](#simulated-cycles) · [Randomness and the clock](#randomness-and-the-clock) · [Paths and the environment](#paths-and-the-environment) · [What a benchmark reads](#what-a-benchmark-reads) · [CPU features SwoleSim hides](#cpu-features-swolesim-hides)
- **Native timing (`swole bench`) & host setup:** [Bench](#bench) · [Capabilities](#capabilities) ([Doctor](#doctor), [Privileges](#privileges))
- **Comparisons & profiling:** [Compare](#compare) · [Inspect](#inspect)
- **Shared measures & harness:** [Fingerprints](#fingerprints) · [Allocations](#allocations) · [Harness modes](#harness-modes) · [Throughput](#throughput) · [Recorded counts](#recorded-counts) · [Diagnostics](#diagnostics)
- **Protocol & outputs:** [Wire protocol](#wire-protocol) · [Output](#output) ([List JSON](#list-json), [Inspect JSON](#inspect-json), [Markdown and metrics](#markdown-and-metrics), [Report JSON](#report-json))
- **Workspace testing (`swole test` & `swole check`):** [Test](#test) ([Check](#check))
- **Design records:** [Design records](#design-records)

## Selecting benchmarks

`sim`, `bench`, and `list` take either repeatable `--filter <pattern>`
or `--benchmarks <file>`. A filter selects **every** name containing its literal, case-sensitive
pattern. Multiple filters select their union. The file selects exact names, one per line, ignoring
blank lines and surrounding whitespace. An empty benchmark file is refused. Use `--benchmarks -`
to read that list once from stdin. Repeating `--benchmarks -` is refused because stdin can be read
only once. Repeating a file path uses the last list.

```sh
swole list --filter benches/encode.rs:: --filter=decode
swole sim HEAD --filter encode
printf '%s\n' 'crates/net/benches/encode.rs::packet' | swole bench --benchmarks -
```

Each pattern or exact name must match at least once, on either side for a comparison.
Standalone `sim --allow-missing` reports missing selectors and counts the rest. Selecting
nothing fails even with that flag. Use exact names for a bisect.

When every selector starts with a known benchmark source path followed by `::`, swole
uses Cargo metadata in each checkout to narrow the build. Exact names use the full
workspace-relative path. A filter such as `benches/encode.rs::` keeps targets in **every**
default member whose source path ends that way. An unknown path, a matching submodule file
under another benchmark directory or a plain substring keeps normal discovery. For sources
included from outside the benchmark directories, pass `-- --benches` to force full discovery.
Explicit Cargo package, workspace or target selectors take precedence.
Before dropping packages, swole checks that `cargo tree` resolves the same features for
all retained dependencies. Otherwise it keeps the default packages. Swole leaves
`required-features` to Cargo and never enables features to satisfy a selector.

`sim --out` keeps the full Cargo build so a bisect's subset has the same metric series as
the full run. The [environment hash](#what-a-benchmark-reads) includes variables read by
every compiled unit. A narrower build can therefore change the `env` and `build_variables`
reported by `sim --report` and the environment note in a comparison.

## What it counts

### Build and discovery

`swole sim` counts, in a Cargo workspace, its benchmark targets, written with [swole](../crates/swole/README.md),
as `bench` measures them. It builds them once, passing Cargo the selectors, such as
`-p moq-net --bench varint`, and any arguments after `--`. Every mode builds with the same flags,
so switching between them recompiles nothing. By default, swole passes
`--remap-path-prefix=<workspace>=${workspace}` and
`--remap-path-prefix=<cargo-home>/registry=${cargo_registry}` to rustc. This keeps source paths
in panic locations and debuginfo stable across checkouts and Cargo homes (`CARGO_HOME`, else
`~/.cargo`). Other paths, including Git dependencies under `<cargo-home>/git` and paths a build
script bakes in with `env!`, can still vary. The environment's rustflags come next, so its own
remaps take precedence. Last come `-Cdebuginfo=limited -Cstrip=none`, which
keep the symbols and line tables `sim` and `inspect --native` attribute costs by whatever the Cargo profile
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
the build. The probe runs its build script from temporary storage in both modes. Set `TMPDIR` to
an executable filesystem if the system temporary directory is mounted `noexec`.
The probe links its build script with those flags from a scratch directory, so a flag that names a file relative to the workspace (`-C link-arg=./extra.o`) fails it where the build would not; give such a path absolutely. An `@file` of rustflags is refused, since the fingerprint cannot see inside it. A build whose targets get different flags is refused, since one set goes to every target, as is the
unstable `host` config's rustflags, which swole would not merge. Where nothing sets rustflags, these are the only flags.
Each target lists its benchmarks first. A harness target evaluates the args to name the cases
(`SWOLE_LIST=1`), leaving throughput expressions, setups, and calls for execution. Any other
target, such as Criterion's, runs as its `main` does with no arguments and lists none.
swole runs a harness target only when the `swole` it was built with, whose wire protocol its
listing prints (`swole protocol <n>`), speaks swole's own, and the harness refuses a swole of any
other, which passes its protocol in `SWOLE_PROTOCOL`: either fails before measuring anything,
naming both protocols and which side to upgrade. A breaking change to the environment, stdout or client requests raises the protocol
once between published releases. Releases that keep it pair freely. Then each benchmark runs alone in
its own SwoleSim process, through the harness's `SWOLE_BENCH`. A target that lists no benchmark
through the harness, such as one whose `#[bench]`es are all compiled out on the host or have empty
args, a plain `main`, or one written with Criterion, adds none, and swole names it on stderr.
In a package depending on `swole`, a target with Cargo's default `harness = true` that prints
no swole protocol fails discovery in the working tree. Add `harness = false` to its `[[bench]]`
entry in `Cargo.toml` and call `swole::main()`. On a comparison's base, including `--base-dir`,
swole names the target on stderr and skips it. A run left with no benchmark at all fails, naming
any target it skipped in the working tree and how to write one with swole's harness.
It builds them with `cargo bench`, with itself as the targets' runner, which records how Cargo
launches each target, its directory and whole environment (`[env]`, `CARGO_MANIFEST_DIR`,
the library path), instead of running it; every listing and count launches the target the
same way. Those records live in a directory only the user can read, removed once read. A
runner a config or the environment sets for a target being built, by its triple or a matching
`cfg()`, fails the run before anything builds, naming where it is set and how to unset it; one
for any other target, such as a `wasm32-unknown-unknown` runner on a native build, is left
alone. Once built, an `[env]` that sets `GLIBC_TUNABLES`, which the fingerprint reads from the
environment, fails the run too, as does an argument for the targets after Cargo's own `--`, which
the harness does not take. Choose benchmarks with `--filter` or `--benchmarks`.

### External programs and boundaries

Elsewhere, `sim` counts the programs `--program` names, each a shell command whose program brackets its
benchmarks itself, with swole's harness or Callgrind's client requests, after `--build`'s
command builds them. Each program runs under SwoleSim, which follows every thread, `fork`, and
`execve` its processes make, so a command may go through a shell or `just`.

For a harness benchmark, `SWOLE_BENCH_FN` (`0x5357_0005`) gives SwoleSim the address the
harness calls through its function pointer. SwoleSim starts the instruction, cache, branch and
heap counts on entry to that function. It includes the outer return, matching the return
address and stack depth on the calling thread, so recursive calls and tail calls count in full.
The harness's call instruction, argument handling, result handling and client requests are
outside that window. `DUMP_STATS_AT` gives the completed count its name. SwoleSim v6 starts
a new [fingerprint](#fingerprints) series for this boundary.

`sim` and `inspect` without `--native` name the benchmark and fail if its compiled body
is empty or a single block that just returns a constant. SwoleSim recognizes immediate
values, zeroed registers, RIP-relative addresses and loads from read-only mappings,
even with a standard stack frame. It accepts argument-dependent returns, writable
loads and stores. The check cannot detect partial optimization or follow control flow.
Return the result, and pass constant inputs and unused intermediate results through
`swole::black_box`. Native `bench` keeps its timing windows and can time the overhead
of an empty call. Its calibration guard fails only if even `MAX_ITERATIONS`
calls cannot fill a sample.

External `--program` benchmarks, including Rust and C programs, can bracket their work with Callgrind's client
requests. SwoleSim serves `ZERO_STATS` and `START_INSTRUMENTATION` before the work, and
`STOP_INSTRUMENTATION` and `DUMP_STATS_AT` after it. A `--program` using swole's harness
must also use the new function boundary. SwoleSim rejects a harness setup request followed
by a Callgrind window, as an older harness would send.

In either case the count is `Ir`, the instructions
executed, on every guest thread, beside its [simulated cycles](#simulated-cycles). The run fails
on a benchmark with zero instructions, two benchmarks of one name, a job that measured a
benchmark other than the one it names, a job that fails, and a name `--benchmarks` lists that no benchmark has, so a
bisect step never reads a suspect it could not count as clean. With `--allow-missing`, `sim`
instead names each such name on stderr, and in the job summary under GitHub Actions, counts
the rest, and fails only when none is there: a bisect step at a commit before a suspect was
added, or after a rename, keeps its other suspects' counts, and Kixel Quest reads one
`metrics.json` lacks as unmeasured. A compare fails on such a
name only when neither side has it, since a change may add or remove a benchmark. A program's benchmarks all
run even when a filter or exact list selects only some. Only selected Cargo benchmarks run.

One process may dump several benchmarks. Each `DUMP_STATS_AT` empties the
[simulated caches](#simulated-cycles) and forgets the predictor's branches, so the next starts cold
whatever ran before it, while `ZERO_STATS` keeps both, so a program may warm them up
under instrumentation, zero, then measure. The heap stays shared: what an earlier benchmark allocated and
freed moves where a later one's allocations land, and so can its counts, so an allocating
benchmark repeats exactly only beside the same others in the same order.

### Threads and sampling

SwoleSim runs a process's guest threads one at a time, and which runs next depends on host
timing. So a benchmark beside which another guest thread ran while it counted, which SwoleSim
sees even when the thread is gone by the call's end, counts what that thread ran meanwhile, which
the host decides, and is labeled `threaded`. `sim` counts each such benchmark's job five times in all, and records the
median of the five, with their least and most beside it, marked sampled (`~`): for every measure, its instructions,
cache misses, branch mispredicts, and estimated cycles alike, in the tables and as `lower` and
`upper` in `--report`, and for the instructions and estimated cycles, as `lower_value` and
`upper_value` in `metrics.json`.
A benchmark that ran alone counts once: under SwoleSim's [pinned inputs](#randomness-and-the-clock)
it repeats exactly, but for an input the host decides, such as the order a
directory lists its entries in, which no repeat on one host would show.

### Kernel emulation boundary

SwoleSim's kernel emulation is frozen to what Rust benchmarks need for compute, memory,
allocation, and the reactor used by `moq`. This includes Tokio's `epoll`, `eventfd`, and
`inotify` support, loopback TCP and UDP, `io_uring`, and the GStreamer plugin scanner.
Use native `swole bench` for multi-language runtimes, real I/O, or kernel ABIs outside this scope.

SwoleSim fails a job loudly rather than count what it cannot run faithfully: a system call it
does not handle (`unsupported syscall N (name)` when known), a file a measured call opens for writing, a kernel file
other than `/dev/null` opened for writing (`unsupported writable guest open`) or read, unless
SwoleSim [writes it itself](#paths-and-the-environment) (`unpinned guest read`), `mremap` of
executable code or to grow shared memory, and an instruction it cannot trace, such as an AMX tile access. Both W^X
and writable-executable (RWX) JIT or self-modifying code pages are supported: translated RWX pages
stay read-only on the host so a guest store traps and drops their translations before retranslating
(failing if a dropped page holds a hooked allocator or environment entry point).

When SwoleSim refuses an operation, it names the guest executable and suggests a fix.
It includes the guest architecture's Linux syscall name when known and the function at the guest
instruction when symbols are available. Inside a measured call it also shows up to
three callers from the guest stack, skipping libc, the dynamic loader and Rust library helpers.

Limit-set requests through `prlimit64` update only the guest's virtual soft file-descriptor limit,
which starts at 1024 and can rise to 4096. The raised limit survives both `fork` and `exec`.
SwoleSim numbers the guest's descriptors itself, each the lowest free one, so neither the host's
`ulimit -n` nor a descriptor the launcher left open moves a number or an `EMFILE`. A host with no
descriptor left for one the guest's limit allows fails the run.
Its address space and data limits read as unlimited, whatever the host's.
The `sysinfo` call reports the same pinned 16 GiB guest memory, and `pidfd_open` returns
`ENOSYS`, so Tokio's process wait falls back to its signal reaper.

TCP and UDP sockets on `127.0.0.1` and `::1` communicate within one simulated process. The IPv4
and IPv6 wildcard addresses, `0.0.0.0` and `::`, are emulated as their family loopback address.
SwoleSim assigns ephemeral ports deterministically and handles connections, datagrams,
UDP segmentation and coalescing, and `epoll` readiness in memory. It never opens a host
Internet socket. Naming a destination outside these two addresses fails the run. Counts cover
the guest code that uses the sockets. Use `bench`
to measure the host network stack.

`io_uring` drives those sockets too, as `moq-uring` does. SwoleSim keeps the submission and
completion rings in memory it maps at the guest's next free anonymous address, and runs each
request as the matching nonblocking call: one that would block completes once its socket can,
even if the guest only reads the completion queue without entering. It handles the NOP,
SENDMSG, RECVMSG (multishot too, into a registered provided-buffer ring), FUTEX_WAIT (which a
plain `FUTEX_WAKE` completes) and ASYNC_CANCEL requests; the CQSIZE, CLAMP, SUBMIT_ALL,
COOP_TASKRUN, TASKRUN_FLAG, SINGLE_ISSUER, DEFER_TASKRUN and NO_SQARRAY setup flags; waits
with a signal mask and a relative or absolute timeout on the guest clock; and completions past
a full queue, held until the guest makes room. It reports only the features it honors:
SINGLE_MMAP, NODROP, SUBMIT_STABLE and EXT_ARG. Any other
opcode, setup, enter, SQE or register flag, or a request on a host descriptor, fails the run
naming it.

The GStreamer plugin scanner uses blocking pipes. Rust's `Command` uses a `SOCK_SEQPACKET`
socket pair to learn of a child's failed exec. Both stay on the host so processes can share
them. A measured call may read neither. It may write only to these and to the standard output and
error the program started with, through any duplicate of them, never to a file that took their
number. Standard input is an empty pipe, which refuses writes. Creating a nonblocking pipe or changing an inherited standard stream's
nonblocking flag fails the run.

Loopback sockets, rings, Unix stream socket pairs, and `epoll`, `eventfd`, and `inotify` files
stay with the process that opened them. A forked child may close its copy of each descriptor (one by one
or with `close_range`), read or set its close-on-exec flag, and exec once every copy is
close-on-exec, as a spawn does. Any other use
of one in the child, and an exec that would keep one open, fails the run naming it.

A program starts with every signal at its default action and none blocked, whatever its launcher
ignores or blocks. Its process id is 4242, and its threads and children count on from there, 4243
first, the same every run. A forked child's own take ids its own picks, above 65536.
`kill`, `wait4`, and `waitid` know a process's parent and children by these ids, and no other
process. A `vfork` or `posix_spawn` child runs on a copy of its parent's memory as the parent waits
for it to run another program. One that ends without doing so, such as a spawn of a missing
program, fails the run, since the error it left in its copy would never reach its parent.

`poll` and `ppoll` answer for these sockets, `eventfd`s, and `inotify` files from
their readiness in memory (a closed one reads as invalid, as Linux reports it), and for the host's
pipes from the host, in one wait that a change to either, a timeout, or a signal ends, as
GStreamer's `GstPoll` waits on its plugin scanner. A timeout ends a wait on the files in memory alone
on the guest clock, and one that watches a host's pipe on the host's. A host's pipe in a measured call's `poll`,
an `epoll` or `io_uring` descriptor, or a descriptor of any other kind, fails the run, except Rust's startup probe of the standard
streams, which asks for no events and waits for none. `fsync` and `fdatasync` refuse a pipe, as
Linux does, and pass a file setup wrote to the host.

Each job's output sits under `target/swole/jobs-*`, beside the report each of its processes'
images writes. Each run takes a directory of its own there, so runs in one tree never read each
other's reports. A job error that names a directory keeps the logs there. All other exits,
including interrupts, remove the temporary jobs. `--out` and `--report` replace regular files
atomically after writing a complete JSON document. Streams and devices receive the JSON directly.

## Simulated cycles

An instruction count misses what costs a real core most: data laid out so it misses the cache,
and branches it cannot predict. So every count also simulates caches, as Cachegrind's model
does, sized outright rather than from the host's: a 32 KiB, 8-way first level for instructions
(I1) and one for data (D1), and an 8 MiB, 16-way last level (LL), each of 64-byte lines replaced
least recently used first; and branches, with a gshare predictor for conditional ones and a
512-entry branch target buffer for indirect ones. A return is no indirect branch, since a core's
return stack predicts it. On x86_64 the guest's CPUID cache leaves describe these caches, and on
aarch64 its `CTR_EL0` describes their line size, so code that sizes its work by the cache follows
the simulation rather than the host. Each benchmark reports every event Callgrind defines, by
Callgrind's names:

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
estimated cycles = base cycles + 10 (I1mr + D1mr + D1mw) + 100 (ILmr + DLmr + DLmw) + 20 (Bcm + Bim)
```

The base-cycle term is one cycle for each ordinary instruction. A `REP` string instruction costs
one cycle when it runs zero iterations, `20 + ceil(bytes / 32)` for `movs` and `stos`, two cycles
per element for `cmps` and `scas`, and one cycle per element for `lods`. Its Callgrind `Ir` remains
one per element, so `estimated cycles` can be lower than `Ir` on `REP`-heavy code.

The weights are KCachegrind's classic cycle estimate's, plus a mispredict's typical penalty. They model no real core, so a change of a few percent
says where to look rather than what a host will time: `bench` times. But the simulation is
deterministic, so a benchmark that runs alone repeats its every event exactly, as it does its
instructions, and two layouts or branch patterns that run the same instructions part clearly.

SwoleSim places every guest mapping itself, so its misses repeat across hosts, where a QEMU TCG
plugin or a DynamoRIO client would count at addresses the host kernel picks.
[docs/sim-backends.md](sim-backends.md) records
the spikes that chose it over Callgrind and those two.

### Hot functions

A `sim` run without `<base>` also prints each benchmark's three hottest functions by self
estimated cycles, from the profile SwoleSim already writes (the first run's, marked when the
benchmark counts more than once), each with its share of the benchmark's estimated cycles and the
direct caller whose calls cost most, so a suite triages without a `swole inspect` of each
benchmark. A suite of more than 10 benchmarks prints each one's hottest alone, a line each, and
`--all-details` all three. Above 50 benchmarks, stdout's tables hold only the 50 costliest by
estimated cycles (see [Output](#output)). `--report` writes each benchmark's ten hottest as `functions`, hottest
first: each one's `function` and `object`, its `share`, its `self` count of every measure, and up
to three `callers`, the costliest first, each with how many `calls` it made and their `inclusive`
instructions and estimated cycles, what the callee and all it called in turn ran, leaving out a
recursive call of a function already running further up the stack, which the outer call counts. A caller is the
direct one SwoleSim's shadow call stack records, such as Rust's allocation shim for `malloc`: the [sites](#sites)
name where allocations come from in the workspace's own code. Reading them moves no count and no
fingerprint.

## Randomness and the clock

A count follows everything before it in the process, down to the allocator's state, so a seed
or a clock read that differs from run to run moves it. So SwoleSim answers each such input
itself, in every process it runs, with no preload and no change to the executable:

- randomness: the `getrandom` system call, `rdrand`, and `rdseed` draw from one fixed-seed
  stream, and the auxiliary vector's `AT_RANDOM` bytes are fixed, so std's `HashMap` seeds and
  the `getrandom` crate's bytes repeat;
- the clock: `clock_gettime`, `gettimeofday`, and `time` read one guest clock, whichever clock
  they name, that starts at the same instant in every run and advances 1 µs a read, and a sleep
  (`nanosleep` or `clock_nanosleep`) moves it by what it asked without waiting, while the
  process's other threads take their turn; the guest has no vDSO, so every clock read reaches
  SwoleSim;
- `rdtsc` and `rdtscp` read a counter that steps 1 to 4,096 ticks a read, from a fixed seed, so
  the health tests of a jitter entropy source, such as aws-lc's, pass; on aarch64, `cntvct_el0`
  reads the guest clock in nanoseconds, as `cntfrq_el0` says;
- the process: `getpid` in the process swole starts returns the same id every run;
- the CPU: the guest's `CPUID` hides RDRAND and RDSEED, and its `AT_HWCAP2` RNDR, so OpenSSL,
  BoringSSL, and aws-lc, which mix such an instruction into each draw where the CPU has it, draw
  from `getrandom` instead, and it [hides more](#cpu-features-swolesim-hides) besides.

These hold whether setup or a measured call reads them, so a measured call may read the clock or
draw randomness. Host timing still decides which guest thread runs next, so a benchmark another
thread ran beside can still move, as [What it counts](#what-it-counts) says.

## Paths and the environment

The same binary counts differently when its process starts with a longer path or a larger
environment, since both sit on the initial stack and in the heap, and move the addresses, and
so the copy loop glibc picks, after them. So SwoleSim loads each process itself, at fixed
addresses whatever the host kernel's layout or ASLR: the executable, its loader, the heap's
start, every mapping the process makes, and the initial stack, whose pointer sits 1 MiB below its
top however long the arguments, with each environment variable in a slot of its own at a fixed
address, so no variable's length moves another's. A process whose arguments and the pointers to
them take more than that 1 MiB fails. Since the names of the launch's variables decide which slot
each value takes, they enter the hash of [what a benchmark reads](#what-a-benchmark-reads).

A `sim` job's executable also launches through a hardlink at
`/tmp/swole-<16 hex digits>/<its file name>`, or a copy where `/tmp` is on another
filesystem or the file is another user's. SwoleSim shows the guest one fixed path for it,
`/tmp/swole-0000000000000000/<its file name>`, as its `argv[0]`, `AT_EXECFN`, `/proc/self/exe`,
and command line, so a benchmark that compares, hashes, or parses its own path counts the same
on every run whatever its checkout's or target directory's path. `/proc/self/maps`, which glibc
reads into the heap as a Rust program starts, names each mapped file by its file name alone.
SwoleSim walks each path the guest names before it answers, so every spelling of one of these files
gets the same answer: through `.` or `..`, a directory descriptor, a symlink, `/proc/thread-self`, or
the guest's own process or thread id. A path to another process's `/proc` entry, or to a thread's
file that differs from its process's, fails the run, as does listing a directory under `/proc`,
`/sys`, or `/dev`, whose entries are the host's. The guest has no terminal, so opening
`/dev/tty` fails as Linux does without one. Opening its own executable to write fails with
`ETXTBSY` under any name outside the fixed directory below, where any write fails the run.
A measured call may open one of the files below only by a path that no link outside `/proc` leads to.
The guest's reads of a path under that fixed directory (`open` to read, `access`, the `stat` and
`statfs` calls, `readlink`, and `inotify_add_watch`) and its `execve` of one reach the same path
in the launch's own directory, so `realpath` of its own path returns the fixed one, and any other
use, such as a write, fails the run. SwoleSim reads the image, but when a
benchmark runs its own executable again, the guest's `execve` checks execute permission on
the staged path. So `sim` fails where `/tmp` is mounted `noexec`.
`$ORIGIN` names that fixed directory, whose lookups reach the launch directory under `/tmp`, so a `sim` benchmark finds no library beside
its executable through it; Cargo passes its own library directories on `LD_LIBRARY_PATH`
instead. The loader copies each of those entries to its heap, so each entry under the build's
own directories, such as Cargo's `deps` and a build script's `OUT_DIR`, reaches it through a
symlink at `/tmp/swole-<16 hex digits>/.lib/<index>`, in its place, and finds the same
libraries, by `DT_NEEDED` or `dlopen`, as long whatever the target directory's path. A
`--program`'s shell launches without systemd's per-run `INVOCATION_ID` and with the same fixed path, but the program it runs gets its own arguments, so a command
that expands a checkout's path, such as `"$PWD/target/probe"`, can still move with that path's
length.

Each `sim` job also keeps to the CPUs swole may run on, only the performance cores on a hybrid
host, so counts stay on the CPU class the fingerprint probed. It may move between those CPUs, so
jobs side by side spread as the kernel spreads them. When the caller already restricts its CPU
affinity, `sim`, `inspect`, and `test` skip `mbx reserve` rather than charging that narrowed mask
against mbx's shared scheduler pool. The guest sees one CPU on every
host, whatever its cores, affinity, or cgroup quota: `sched_getaffinity` names one CPU, and opens
of `/proc/self/cgroup` and `/proc/thread-self/cgroup` read an empty file, so
`std::thread::available_parallelism` counts one and Rust's quota probe reads no host scope. The
kernel files SwoleSim writes itself agree: `/sys/devices/system/cpu/online` and
`/sys/devices/system/cpu/possible` read `0`, so glibc's `get_nprocs` counts one; `/proc/stat`
names the aggregate `cpu` and `cpu0`, with every count zero; and `/proc/sys/vm/overcommit_memory`,
which glibc's allocator reads, holds Linux's default, `0`. Memory is pinned the same way:
`/proc/meminfo` shows 16 GiB total, all of it free and available, and no swap. The `sysinfo`
call reports the same pinned total and free memory. The size is what the guest is told, not a
limit: its allocations still come from the host, which may have less.
`/proc/filesystems` lists a fixed set of filesystems from a stock Linux kernel.
A process's own command line, at `/proc/self/cmdline`, `/proc/thread-self/cmdline`, or
`/proc/<its pid>/cmdline`, reads the `argv` it was launched or `execve`d with, the bytes its stack
already holds. The runner's own launch's first is `/tmp/swole-0000000000000000/<name>` on every run, and an
`execve`d image's is what its caller passed.
The synthesized files open as Linux opens a file the user may only read: a write fails with `EACCES`,
and `O_DIRECTORY` with `ENOTDIR`. All but `maps` may be opened and read inside a measured call too,
though a stat or access check by path still reaches the host; and
`SWOLE_ONE_CPU=1` in its environment tells a benchmark that checks the CPUs it may use that `sim`
gave it one. SwoleSim runs the guest's threads one at a time anyway, and scaling across cores is
`bench`'s to measure. The build must keep any paths outside the [default remaps](#what-it-counts)
fixed across checkouts. A compare counts both sides from one directory.

## What a benchmark reads

A count also follows the variables a benchmark reads, and the files: rind's aws-lc picks its
code by `OPENSSL_ia32cap`, and a build script that reruns on a variable can build another
library. Hashing the host's whole environment would give every host its own series, since `PATH`,
`HOME`, and the user differ; clearing it would break a benchmark that reads a variable on
purpose. So swole hashes what each benchmark reads:

- at run time, each variable its processes look up through glibc's `getenv` or
  `secure_getenv`, set or not, by the hash of each value it had, which SwoleSim records as the
  lookup returns, and those glibc and its loader read before any lookup (`GLIBC_TUNABLES`,
  `MALLOC_`, and `LD_` variables other than SwoleSim's forced `LD_BIND_NOW=1`) by their values. SwoleSim always
  launches guests with `LD_BIND_NOW=1` and leaves that fixed value out of the inputs. A process that reads its environment array
  itself, or changes its environment, takes the whole environment as its input;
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
  exists, counts in a series of its own on a host where the path differs;
- and at run time, each object its processes map as code outside the checkout and its build (whose
  own code the count already follows, so a rebuilt `--program` keeps its series), by a digest of
  its contents, what
  `uname` and each `stat` outside the loader returned, and the type of each filesystem a `statfs`
  outside it found (not its free space or inode counts, which move run to run), by a digest, and the names of the
  launch's variables, which [place](#paths-and-the-environment) each value.

The variables swole's harness or launch sets, and those Cargo sets for a build or a launch
(`SWOLE_`, `CARGO_`, `OUT_DIR`, `LD_PRELOAD`, whose libraries' digests the series holds as code it maps, and the `TARGET`, `PROFILE`, and the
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
enter the hash are among them, but for SwoleSim's dynamic loader search below: those not under
the directory or the build, nor left out below.

The path hash has four limits, each a read that can change a count while the hash stays put:

- the temporary directories (`/tmp`, `/var/tmp`, `/dev/shm`, `$TMPDIR`, and Cargo's
  `CARGO_TARGET_TMPDIR`) are left out whole, since a setup names its scratch files afresh each run
  and swole cannot tell those from a host marker there, so a setup that picks its workload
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

SwoleSim records each path a process opens, stats, lists, reads as a link, watches with inotify,
checks access to, or changes directory to with `chdir` or `fchdir`. Directory changes affect only
the guest process and fail the run inside a measured call or into the pinned launch directory.
SwoleSim observes system calls directly, including glibc's internal calls and raw `syscall`.
It records `getcwd`, any errors, and link targets, naming paths relative to the directory swole
runs in when under it. A process's look at itself, under
`/proc/self`, is recorded by the guest's own ids and descriptor numbers, which repeat. It also marks, without a path or result, that the benchmark forked a
process, which enters no hash; SwoleSim follows the child, which traces its own reads. A read
inside a measured call costs instructions that move with the host: glibc's `getenv` scans the
environment in order, so another variable before it moves the count, and a file's contents are
the host's. So a measured call that reads a variable, the environment array, a path, the working
directory, `uname`, `/proc/self/exe`, or its own maps fails the run, naming the read,
whether or not another thread ran beside it: read it in the benchmark's setup, which no count
includes. The clock and randomness are [pinned](#randomness-and-the-clock), as are the kernel
files SwoleSim writes for its [one CPU and memory](#paths-and-the-environment), so a measured call may read
those. Every such failure is found from the first round, so the run fails before it counts
any sampled benchmark again. A count's call follows one the harness does not count, so a
read a library makes once a process, as aws-lc's first draw of randomness stats
`/dev/sysgenid`, lands outside it. A harness that never says which call it measures fails an
exact count, since its reads would all pass as setup's. A path
the host owns, read outside a count, enters the hash by its call, the error it found, and a link's
target. Opening a regular file for reading also includes a digest of its contents, even through a
checkout symlink. An exact run fails if it cannot verify the file against its identity at open time.
Files under `/proc`, `/sys`, and `/dev` stay path-only, as do setup's own unnamed files, such as
`O_TMPFILE`'s, and a read of a kernel file's contents fails the run, since they are no pinned
input, but for `/proc/self/maps` and the [kernel files SwoleSim synthesizes](#paths-and-the-environment).
The report's `files` lists each path as setup
requested it, so a checkout symlink appears there while its target's digest moves the series.
SwoleSim also sees glibc's dynamic loader's library search, each `glibc-hwcaps` directory,
`ld.so.cache`, and search-path candidate it probes, which enters the hash, since the candidate it
finds is an input, but not `files`, which name what the program itself read.
A host that has `/dev/sysgenid` where another has none counts in a
series of its own. Left
out are the checkout and what the build wrote, which name where the build is, and what the launch
picked, which another host with the same shell would not share: the Nix store, another process's
`/proc/<pid>`, and the cgroup hierarchy `std::thread::available_parallelism` reads `cpu.max`
under. A link's target in the Nix store or the build is left off its entry, as `/etc`'s links into
the store change with each system generation.

## CPU features SwoleSim hides

SwoleSim's guest CPUID is the host's with features hidden: RDRAND and RDSEED, whose randomness
it [pins](#randomness-and-the-clock) through `getrandom` instead, AVX-512F and its dependent
features when AVX-512BW is unavailable, and AVX10, AMX, and APX,
which remain unavailable to the guest. A `sim` run names
the host's features it hides on stderr as it starts, as `swole doctor`'s `sim_cpu_features`
check does, and code that picks a path by one, such as a tile-accelerated kernel, counts its
fallback; code built to require one fails the run where
it reaches an instruction SwoleSim cannot trace. A harness benchmark whose args check one lists
natively and not under SwoleSim, so `sim` lists each harness target under SwoleSim too, and
counts what that lists. A whole-workspace `sim` skips a benchmark only the host lists, naming it
on stderr with the features SwoleSim hides. One selected by `--benchmarks` or `--filter` fails the run, a compare's
once both sides are counted, unless `--allow-missing`, which skips it with the same warning. A
`sim` report holds both as `hidden_cpu_features` and `skipped_by_sim`. A benchmark only SwoleSim
lists, such as such a feature's fallback, is counted, its [allocations](#allocations) too.
`swole inspect` lists the same way, and fails on a name only the host lists.

On aarch64 the guest starts with Armv8.0-A, floating point and Advanced SIMD. Its
`AT_HWCAP` is the host's mask intersected with `fp`, `asimd`, `aes`, `pmull`, `sha1`, `sha2`,
`crc32`, `atomics` (LSE), `asimdrdm` (rounding doubling multiply accumulate), `sha3`,
`asimddp` (dot product) and `sha512`. Each bit is independent. With all of them the mask is
`0x3211fb`. `AT_HWCAP2` is always zero. Rust and glibc can therefore select the hardware
path for an extension the host has. For example, outlined atomics take the LSE path where
available and the load-exclusive/store-exclusive loop elsewhere. Each LSE instruction counts
as one write, including a compare-and-swap that misses. SwoleSim refuses LSE on shared memory
and at addresses that are not naturally aligned to the full access width.

Other features, including SVE, SME, I8MM, BF16, pointer authentication and memory tagging,
stay hidden. Code built to require a missing feature, for example with `-C target-cpu=native`,
fails the run when it reaches such an instruction, even if it intended to catch a trap.
Otherwise two hosts could count different paths under one fingerprint. A guest's own cache
maintenance (`dc cvau`, `ic ivau`), which a JIT issues after it writes code, and hosts whose
pages are not 4 KiB also fail the run.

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
independent evidence of it, so one would look far tighter than a repeat run bears out. The run's timed
processes are not shimmed for randomness or time, so their randomness, clock, and addresses are
the host's own. On Unix, swole pads the arguments and environment to 960 KiB with
`SWOLE_PAD_00` to `_15` so the stack starts at the same alignment regardless of path. Linux
allows a quarter of the stack limit for them, so a limit under 3.75 MiB (`ulimit -s 3840`)
fails the run. On macOS, `swole doctor` checks the space against `ARG_MAX`.
Each Unix process runs a fresh copy of its executable in the run's own directory, so where the
host lays the file's pages in memory is drawn anew for each process rather than fixed for each
side's file as long as the host caches it. Each copy is removed once its process exits. On
Windows, each runs its original executable, so a DLL beside it still loads.

For a bare benchmark or a `Copy` argument without `setup`, one clock covers the whole
sample unless the result needs dropping. The harness keeps one argument and passes a
copy through `black_box` on every iteration. Neither path allocates a sample buffer.
For other arguments without `setup`, the harness clones the argument just before each
call, outside the timed interval. The timing window reports `input_drop` if the argument
needs dropping and `input_clone` otherwise.

`swole bench <base>` builds `<base>` in the worktree a compare keeps, then the working tree.
Both sides' harnesses must speak the runner's wire protocol, as for `sim`. When both sides have
a benchmark and use the same kind of timer, they calibrate together, doubling until either
side fills a sample and then confirming that size once. Then **each pair gets two fresh processes**, one per side. Each runs
one startup call, then warm-up batches doubling from one through the calibrated size,
even when that size is one. Once both are warm, each takes one measured sample and both
exit. The runner randomizes launch order, the order of each warm-up batch and measurement
order separately for each pair.

Even with padding and fresh executable copies, the layout of a process can move a short
benchmark by 5–15%. Repeated samples from the same processes can give a narrow interval
around that difference [even on identical sources](https://github.com/kixel-ai/swole/issues/434).
With fresh processes, a particular layout affects only one ratio. The two samples still run
back to back so load common to both tends to cancel. Setup runs for every pair, with only
two setups held in memory at once. The sampling budget includes launches, warm-up and exit
after calibration. The reported times exclude them.

Each side's time is the median of its samples per call. The change is the median of the
pairs' log ratios, transformed back to head over base, with a 95% confidence interval from
their order statistics. The pairs use the same checkpoints and 100 ms floor as a standalone
run, with [extra time for expensive setup](#verdicts). The interval shares the 5% error
budget across nine looks at the data. This assumes independent ratios. Persistent asymmetric
load can still bias a comparison, and the confidence level applies to one benchmark at a time.

If one side uses wall-clock time and the other times itself, each side calibrates and times
independently. The table shows both
times and `timer changed`. A benchmark only one side has times alone, as added or removed, and a base's target that lists
none times as none, as [What it counts](#what-it-counts) says, so a base from before a rewrite to
the harness still has its head's times reported. A base builds into its worktree's own
`target/`, in place of any target directory the run names. Each side builds only the Cargo
selectors its own revision has, as [compare](#compare) selects them, the working tree's from its
files whether committed or not, so a `-p` or `--bench` naming a new or removed package or target
times its benchmarks as added or removed, and a side left with none of them times none. A
selector neither side has fails before either side builds.
The base's worktree stays locked until the last benchmark is timed.

### Verdicts

For comparable pairs, the table and JSON use the same 95% interval of head over base.
A lower bound above 1.02 means `slower`, an upper bound below 0.98 means `faster`, and an
interval entirely inside [0.98, 1.02] means `unchanged`. Every other interval is
`inconclusive` because it includes both a practical change and a change within ±2%.

When the two sides cannot be compared fairly, the verdict is `unresolved`. The first
applicable reason wins.

- **Timer changed** (`timer_changed`). One side uses wall time and the other returns its
  own duration. The two independent timings have no paired ratio or interval.
- **Mixed timing windows** (`mixed_window`). One side timed per-`sample` (one clock bracket around `iterations`
  calls) and the other timed per-`call` (one clock bracket per individual call). Per-call timing
  applies when the benchmark returns a value that needs dropping, uses `each`, `before` or `after`,
  takes a setup result by value, or takes an argument that needs cloning. The extra clock reads
  prevent a directional verdict even well above clock resolution.
- **Short per-call window** (`short_per_call_window`). Both sides time each call and
  one clock tick reaches 2% or the measured clock-read overhead reaches 10% of either
  side's median. The limit is inclusive at
  `max(clock_resolution_ns / 0.02, clock_overhead_ns / 0.10)`. Whole-sample and
  self-timed measurements are exempt from this check.
- **Throughput changed** (`throughput_changed`). Both sides declare work per call and
  the amount or unit differs. Adding or removing just the declaration leaves the time
  comparison intact. For the same unit, the wall-clock `throughput` detail compares
  the ratio of work per call divided by the paired time ratio. Different units have
  separate added and removed rows. Mixed or short windows leave the paired rate
  unresolved too.

At startup, `bench` measures `clock_overhead_ns` as the median of 50 means, each from 128
empty `Instant::now()`/elapsed brackets after ten warm-up reads. Batching keeps coarse clock
ticks from quantizing the estimate to zero. No overhead is subtracted from the timings. Standalone runs warn at the same
per-call limit and suggest `swole sim` for sub-microsecond work.

`bench` probes the host monotonic clock's tick resolution without confusing read latency for
quantization: `mach_timebase_info` on macOS, `QueryPerformanceFrequency` on Windows, and
`clock_getres(CLOCK_MONOTONIC)` on Linux combined with `CNTFRQ_EL0` on Linux aarch64 and observed
quantized steps where repeated back-to-back reads return identical timestamps.

Paired sampling takes at least ten pairs. It stops at a checkpoint after the floor if the
interval is past 2% or wholly within it, or the pair is already unresolved. Same-unit
throughput changes on wall-clock windows keep sampling until their normalized rate interval
settles, while unit changes, self-timed work, mixed windows, and short per-call windows stop
at the first eligible checkpoint. The usual sampling budget is 3 s. At ten pairs the
interval spans the full range, so one unusual launch can mask a change. If the budget runs
out before the second checkpoint and the interval is still inconclusive, sampling can
continue until the first of 20 pairs, 1 s spent on measured benchmark time across both sides,
or 15 s of total pair time. These limits are checked after each complete pair. The 15 s
allowance includes 12 s for 40 setups of 300 ms each plus the usual 3 s.

The table marks each
unflagged change `(unchanged)` where its interval lies within 2% of no change, `(inconclusive)`
where it is too wide to tell, and `(unresolved)` where its verdict was withheld (with a note below
the table explaining why), and only a change its verdict flags (`faster` or `slower`) ranks as
moved.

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
On Windows a benchmark is `threaded` when the process had a thread it did not start with as a
sample started or ended, which a worker the loader adds under load may be. A sample spans many
calls, so a thread started and joined within one goes unseen. When none was seen, thread coverage
is unknown. Usage covers the whole sample, including steps and inputs built between calls.

On x86_64 and aarch64 Linux with glibc, `bench` always preloads `threads.so` into timed processes,
even without perf counters. It detects workers started and joined within a sample so they can use all the
[cores](#cores) available to the benchmark. The report records `threaded` as true or false
even when only timing observed the threads. The preload leaves the host clock and randomness alone.

Where the host has perf counters, `bench` times and counts on the same core. It counts each side
with the counters the [probe](#capabilities) found, in an unpadded process with the same thread
preload and warmup as timing. It measures one sample of the same number of calls with the
counters running inside its clock and reports each call's share.
For threaded benchmarks, the counter processes open counters every thread
inherits (perf's `inherit`, which the harness starts and stops with the same `prctl`s and reads
with `read()` after its sample, summing every thread's count, a thread gone by then among them),
when its timed samples saw another thread, or once a count of the calling thread's counters sees
one, and count five times. Counters and same-group ratios use the median of the five with their
least and most, marked sampled (`~`) in the table and as `lower` and `upper` in `--report`. Paired
results compare their spreads, and a note under the table names the threaded benchmarks. A table after the times
prints every measure of each benchmark that moved, beside the base's and its change when paired,
with the [ratios they derive](#diagnostics), as [Output](#output) says, and `--report` writes
them all.

Windows `bench` keeps the Cargo environments it captures in an owner-only directory in the user
profile; an account run without a profile, as under `runas /noprofile`, uses `TEMP` instead.
Either fails unless only that account, Administrators, SYSTEM, and TrustedInstaller can replace
it or any directory holding it, or make it a mount point. Benchmark names use `/` for file
separators, which `bench` pairs and `--benchmarks` selects on every host; two benchmarks on one
side whose names differ only by that separator fail the run.

### Functions

`bench` samples no functions: a `sim` [compare](#compare) attributes a change to functions by
exact counts, and [`swole inspect --native`](#inspect) samples one benchmark's source lines and
instructions with `cycles:pp` on hardware `sim` cannot model.

### Cores

On Linux, `bench` takes an exclusive `flock` on `/dev/shm/swole-bench.lock` once its builds are
done, shared by every user and every checkout, which the kernel drops however the run ends. A run
that finds it held says so and waits, so concurrent `swole bench` and `swole inspect --native` runs
time one after another and never beside each other. Holding it, the run times every benchmark
process that runs no other thread on one CPU, so a sample never migrates and a pair's two sides
run on the last CPU in the allowed set. On hybrid Intel hosts swole prefers the `cpu_core`
performance cores. With counters, the allowed set is restricted to the selected PMU. On
heterogeneous Arm hosts swole prefers the PMU whose last allowed CPU has the highest kernel
`cpu_capacity`. Ties or missing capacities favor the PMU with the most allowed CPUs, then the
first by name. Each benchmark starts on every CPU swole may time on, so one that checks at setup that it may use the host's CPUs can, and narrows to the
one CPU, in a new process, once its first call runs no other thread. One whose first call runs
another thread would have its threads serialized on one CPU, so it keeps every CPU, and the run
says so; its counting processes run there too, and count every thread, as above. One whose threads
start only later is timed and counted again on them.

Windows pins no CPU: on a hybrid host, every timed pass runs on the performance cores, on
whichever of them Windows schedules; on a host with one kind of core, anywhere.

The lock keeps other `swole bench` runs off the host, not the host's other processes, which
the run says unless the kernel excludes the CPU from scheduler load balancing (`isolcpus`, listed in
`/sys/devices/system/cpu/isolated`); even then a task pinned there may still run on it. swole
never changes a cpufreq policy: the run reads the governor its CPU times under, which enters the
[fingerprint](#fingerprints), so times under two governors never share a series.

## Capabilities

`bench` probes once, before anything builds, what the host lets swole count, and
print it: `kernel.perf_event_paranoid`, whether swole holds `CAP_PERFMON` (or `CAP_SYS_ADMIN`),
the PMUs under `/sys/bus/event_source/devices`, the core PMU, and the counters it found. The probe
opens each counter as a job will, on a thread pinned to the PMU's CPUs, with swole's own
privileges, so what it finds is what each job gets; the native [fingerprint](#fingerprints) holds
all of it.

- With `perf_event_paranoid` at most 2, or `CAP_PERFMON`: perf's generic hardware events
  `instructions`, `cycles`, `branches`, `branch-misses`, and `cache-misses` (which Linux maps to
  the last-level cache on Intel, L2 on AMD Zen, and L1D refills on ARM), each counted in user space alone (`:u`),
  and the instructions a cycle and [ratios](#diagnostics) they derive. A PMU that lacks one of
  them counts the rest. The harness starts and stops them with `prctl` around its counted
  sample, as its clock brackets it, so a count holds only the few dozen user-space instructions
  either side of those system calls, once a sample, or once a call where the clock brackets each
  call alone.
- No counters on macOS, on x86_64 or aarch64 Linux above 2 without `CAP_PERFMON`, or
  without a PMU: `bench` times by wall clock with rusage alone, saying why.
- No counters on x86_64 Windows, which swole counts no hardware counter on: `bench` times by
  wall clock with process usage alone.

A PMU holds only so many counters at once, and the kernel shares more among them by turns,
scaling each up by a guess. swole never lets it: a job opens every counter in one group, which
the PMU counts whole or not at all, and the probe checks the PMU schedules that group, leaving
`bench` timing by wall clock alone, saying why, when it cannot, as when the NMI watchdog or
another perf session holds its counters. A
counter some other user of the PMU still crowded out during a count fails the run.

### Doctor

`swole doctor` reports every optional capability this host gives swole, with the probes the runs
themselves use, and changes nothing: it takes no bench lock, writes no cache, and
builds or runs no benchmark. It names the executable it probed and, on Linux, whether that holds `CAP_PERFMON`,
and notes when `cargo swole` runs a `cargo-swole` without the capability a `swole` beside it holds.
Each check is `available`, `denied` (a permission or setting grants it), `unsupported` (the
hardware or kernel lacks it), or `indeterminate` (a probe it needs could not
run), and each that is not available says what it would unlock and the commands that grant it:
`sysctl`, `setcap` or a NixOS wrapper, `ulimit -s`,
or an AppArmor profile that lets swole's test batches alone create user namespaces. It probes the
test sandbox through the executable batches run through, whose confinement decides it.

| check | for | probes |
| --- | --- | --- |
| `bench_counters` | `bench` | the counters `bench` opens on x86_64 and aarch64 Linux with glibc. A VM without PMU passthrough reports `unsupported` once permissions allow the probe |
| `sampling` | `inspect --native` | `cycles:pp`, for [native inspection](#inspect); a refusal on a host that already grants perf access, as a container's seccomp gives, is `indeterminate` |
| `sim_cpu_features` | `sim`, `inspect` | the [CPU features SwoleSim hides](#cpu-features-swolesim-hides), from the host's CPUID, or on aarch64 its `AT_HWCAP` and `AT_HWCAP2`, beside the guest's, with SwoleSim's version and guest CPU policy; `unsupported` when it hides an ISA feature, such as AMX or SVE, and `available` when only random sources, hidden on every host |
| `stack_limit` | `bench` | whether the Linux stack limit or macOS `ARG_MAX` allows a 960 KiB padded launch |
| `tmp_exec` | `sim` | an executable `/tmp` |
| `test_sandbox` | `test` | `swole test`'s namespaces, read-only mounts, and Landlock |
| `test_io_uring` | `test` | an io_uring inside the sandbox |

`--json` prints the same as one object: `schema_version` (4), `executable` (`path`, `cap_perfmon`,
and any `note`), the names of the checks not available under `degraded`, and `checks`, each with
its `name`, `state`, `affects`, `detail`, `unlocks`, and `fix` commands. It exits 0 whatever is
missing, and fails only when a probe itself errs.

A `sim` or `bench` run that a capability the host could grant limits (one `denied` or
`indeterminate`) prints one line on stderr naming each, `hint: this host limits the run
(bench_counters denied, ...): ...`, and its `--report` holds the checks that run depends on as `capabilities`,
the same object without `executable`, with doctor's `schema_version`, whose `degraded` lists every check not available.

### Privileges

On a host whose `perf_event_paranoid` is above 2, as some distributions set it, or to sample
with `inspect --native`, grant `CAP_PERFMON` to swole alone, so it counts while every benchmark
target runs as an ordinary program: swole opens each job's counters before the target `exec`s, which drops the capability, and clears
the ambient capabilities a wrapper may have raised, so no target inherits it. Anyone who can
run the granted binary can count what swole launches.

```bash
sudo setcap cap_perfmon=ep "$(command -v swole)"   # a cargo-installed binary
```

[`swole inspect --native`](#inspect) needs `perf_event_paranoid` at most 0 or `CAP_PERFMON` to
sample, and fails rather than run without it.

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
it, since glibc strips the launch's `LD_LIBRARY_PATH` from a program that holds capabilities,
and no benchmark should inherit them.

On Windows, swole needs no privilege and counts no hardware counter, so it never asks for
elevation. It drops none either: an elevated swole builds and runs both revisions' build scripts
and benchmarks elevated, as `cargo bench` would, so run it from an unelevated terminal.

glibc starts a program that holds a capability in its secure mode, which drops `LD_LIBRARY_PATH`,
`GLIBC_TUNABLES`, and the loader's other variables from its environment, so a granted swole and
everything it runs never see them. A count's fingerprint reads the environment swole sees, so it
records the tunables as unset.

## Compare

All checkouts linked to one Git repository share a single compare worktree under
`~/.cache/swole` (or `$XDG_CACHE_HOME/swole`), keyed by Git's common directory.
`sim` builds both sides there, while `bench` and `inspect` build only the base there.
Cargo builds there share its top-level `target/` even for nested workspaces. A `sim` comparison
honors `--target-dir`, `CARGO_TARGET_DIR`, `CARGO_BUILD_TARGET_DIR`, and Cargo's `build.target-dir`
setting. Keep the cache outside both the main checkout and the one you run from so Cargo cannot
inherit either one's `.cargo/config.toml`.

`swole sim <base>` counts `<base>` and the working tree from the same relative directory
in that worktree and prints a Markdown table of each benchmark's base, head, and change, the largest
changes first, then the benchmarks one side has, then those that held, with the [likely
cause](#diagnostics) beside each regression; then one of every other measure that moved: for
`sim`, each [simulated event](#simulated-cycles) and the estimated cycles, whose change moves a
benchmark as its instructions' does, the headline's change naming it (`+0.00%, cycles +4.26%`)
whenever it moved. If either count is sampled (`~`), an exact count `v` occupies the interval
`[v, v]`. Overlap at even one endpoint means `within spread`. Only disjoint intervals move
the benchmark (`beyond spread`).

Changing `self_timed` marks the headline `unresolved, scope changed`. A note identifies
which side counts the whole self-timed call. Changing the amount or unit of work declared
on both sides marks it `unresolved, throughput changed`. These rows sort with added and
removed benchmarks. Their shared detail rows are unresolved, except that a change of
amount alone still permits comparisons per byte or per item. Adding or removing a throughput
declaration keeps the raw counts comparable.

For comparable benchmarks `sim` then names, for each measure of each
benchmark the details print, in their order, the three to five functions whose own cost moved it most, from the profiles SwoleSim already writes
(the first run's, marked when the benchmark counts more than once), with a function one side's profile lacks
marked, and then the [sites](#sites) behind each allocation change. `swole bench <base>` times
both checkouts [paired](#bench). Both sides' harness targets must speak the runner's wire protocol, as
[What it counts](#what-it-counts) requires, so a base whose `swole` predates a protocol raise
fails the run (a base on an unreleased Git revision between raises is not caught). One directory
counts both sides, so a path the build compiles in, such as a panic's location, is the same in
each and moves neither count. The worktree keeps build products for the next side and the
next compare, so the head rebuilds only what differs from the base.
Compare worktrees unused for 14 days, and worktrees whose original Git registration is gone, are
pruned opportunistically from the cache when another compare starts.
It first snapshots the working tree as a commit on `HEAD`, through an index of its own, so the
caller's index and stash stay as they were: every tracked file as it is on disk, staged or not,
and every untracked one Git does not ignore. An ignored file the caller has, such as a local
`.env`, is on neither side. Build products under `target/`, and under the target
directory Cargo is given where that is inside the worktree, stay warm for the next side. Other
untracked files are removed before each side builds, so each resolves its own dependencies. A submodule with uncommitted changes fails the run, since the snapshot holds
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
The cached worktree checks out every tracked file even if its first caller uses sparse checkout.
Another comparison of the same repository names the lock beside the worktree and waits until
this one has counted both sides.

## Inspect

`swole inspect [--json] <benchmark> [<base> | --base-dir <folder>] [<selectors>] [-- <cargo bench args>]` says where one benchmark's simulated
cost falls inside its hot functions, so a missed vectorization, an inlining change, a bounds
check, or bloated code reads off one command. It builds the benchmarks with symbols and line
tables, like `bench`, and runs the one named, a whole name or any part that names only one,
under SwoleSim, as `sim` counts it, costing every source line and instruction, which `sim` itself
leaves off, so bulk counts stay fast. It lists the benchmarks under SwoleSim as `sim` does, so it
fails on a name only the host lists. As in `sim`, a measured call that reads the environment or
files fails the run. Both forms of `inspect` disassemble ELF code in process, x86_64's with
`iced-x86` in AT&T syntax and aarch64's with `yaxpeax-arm` in Arm's. A simulated run prints:

- the benchmark's estimated cycles and instructions, and the hottest functions by self cost, each
  with the byte size of its symbol in the benchmark's executable, and that executable's whole
  `.text`;
- the source lines whose cost is greatest, each with its text, a file named relative to the
  repository, under Rust's library, or as `<crate>-<version>/<file>` for a registry crate's,
  including one a build remaps to `${cargo_registry}`, whose text is read from that exact version
  under Cargo's home (`CARGO_HOME`, else `~/.cargo`) and left blank when absent;
- the disassembly of the three hottest functions of the benchmark's own executable, each executed
  instruction with the instructions and cycles it cost and its source line, the hottest 120 when
  more ran.

SwoleSim never runs code paths that need the CPU features it hides, such as AMX, and it
models a fixed cache and branch predictor, so it cannot show what real hardware does. `swole inspect
--native <benchmark>` does instead: it builds and times the benchmark as `bench` does, on a pinned
CPU under the bench lock, then samples its timed calls with precise cycles (`cycles:pp`) until it holds 20,000 samples
(about a second at 5 GHz, longer on hosts with a lower `perf_event_max_sample_rate`, where it starts
at a period that fits the cap at the core's maximum clock and steps up to 8,000,009 cycles while the
kernel throttles it), or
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
cache, so the report says they are one run's. Since it samples whole CPUs, it needs
`perf_event_paranoid` at most 0 or `CAP_PERFMON` ([Privileges](#privileges)), as `swole doctor`'s
`sampling` check reports, and fails rather than sample imprecise cycles, whose samples land past
the stalled instruction: on a host with neither IBS op nor an Intel CPU, and on one with no precise
PMU. It also fails on an IBS sample whose raw data it cannot read as its op's, or when every sample
weighs nothing; IBS samples with no recorded address or no consistent latency weigh nothing, and
the report counts them. It takes no `<base>`.
An Arm PMU can open `cycles:pp` as imprecise cycles, so `inspect --native` is explicitly unsupported
on aarch64 Linux; [docs/native-inspect-arm.md](native-inspect-arm.md) records why Arm's SPE does not
replace it yet.
[docs/native-inspect.md](native-inspect.md) records
the spike that measured both vendors' samples.

To compare against a commit, pass `<base>`. Swole profiles it in compare's cached worktree.
If the build needs fetched or untracked files, prepare a directory and run
`swole inspect sum --base-dir ../prepared`. Swole builds the folder in place, without a Git
checkout, reset, cleanup, or setup hook. The report and progress messages label the base by
the supplied path. Source paths are relative to the two directories so lines pair up even
outside Git. `--base-dir=<folder>` works too. Neither form accepts `<base>` or `--native`.

Supply the directory corresponding to the current directory. Cargo selectors apply to each
side separately. Swole looks for `Cargo.toml` in the folder or uses the same relative
`--manifest-path` there, mapping an absolute path under the current directory into the folder.
The base builds into `<folder>/target` even when the head uses `CARGO_TARGET_DIR` or
`--target-dir`. Keep the head's build output separate.

Both comparisons print each count, symbol size, and `.text` as base → head,
the source lines whose cost moved most, and for
each hot function both sides have, a diff of its disassembly: each instruction only one side
has, with its cycles and source line. The diff compares decoded instructions and operands.
It ignores shifts in branch targets and instruction-pointer-relative addresses, keeping the
names of the symbols they reference when available. A branch inside a function counts as
changed if its destination no longer matches the same instruction in the diff. Source lines
compare by file and number, so a line the change moved reads as changed. A run counts once,
so a benchmark that ran another thread beside it says its costs can move.

Every `--report` of `sim` and `bench` also records `text_bytes`, the size of the
`.text` of the executable each benchmark ran in, by side, read after the run, so a regression
in code size shows without inspecting.

## Fingerprints

Counts compare only within one environment. On x86_64 SwoleSim presents a CPU derived from the host's,
and a binary that picks a path by CPU feature, such as glibc's string functions or Rust's
runtime detection, counts differently on another; so can another SwoleSim, or another policy for
the CPU it presents, and glibc's tunables, which mask features under the same CPU, and another
libc; so can another simulated cache or branch predictor, and another cycle model moves the
estimated cycles; so can the rustflags the host gives the build, such as
`-C target-cpu=native` in `~/.cargo/config.toml`. So each run fingerprints its environment:
the architecture, SwoleSim's version (`backend`) and its guest CPU policy, every
CPUID leaf the guest reads, or on aarch64 its `AT_HWCAP`, `AT_HWCAP2`, and the system registers
that describe the CPU, `GLIBC_TUNABLES` as the benchmarks inherit it, the libc SwoleSim
mapped for the benchmark processes (by ELF build ID), the
[simulation](#simulated-cycles)'s caches, predictor, and cycle model, how SwoleSim launches a
counted process (fixed guest mappings and stack, no vDSO, LD_BIND_NOW=1), the CPUs it may run on and the memory it
is shown, the default workspace and Cargo registry remap scheme (independent of the host's
paths), and the rustflags the environment or Cargo's configuration gave the build. Repeats of
the default remaps before any other remap are omitted when they leave the same paths in effect.
Where the flags set a `target-cpu` or `target-feature`, swole also includes what `rustc` resolves
them to (the CPU `native` names and the target features enabled), since `rustc` reads the real CPU
where SwoleSim's CPUID hides some of it, AMX for one. A build given no rustflags has the
label of the host alone, as does a program built outside swole with `--build`, since swole
never sees its flags.

Swole hashes these inputs into a label such as `x86_64-3059cd1d9e65`, whose architecture keeps
x86_64 and aarch64 counts in series of their own.
The measure every count records names it, `instructions
(x86_64-3059cd1d9e65)` and `estimated cycles (x86_64-3059cd1d9e65)`, so counts from two environments never share a Kixel Quest series, and
a hardware change starts a new series instead of reading as a regression. `swole
fingerprint sim` prints the host's label for swole's own libc on stdout and its inputs on stderr,
a line each: `arch`, `backend`, `guest CPU policy`, `libc: build-id <hex>`, `GLIBC_TUNABLES`,
`simulation`, `launch`, `cpus`, `memory`, `remaps`, the rustflags, and what the guest reads of its CPU. A measurement checks
that its measuring processes loaded a single libc build, and prints the fingerprint for that
build, which adds the build's rustflags, after counting.
Each benchmark's series also carries the hash of [what it reads](#what-a-benchmark-reads).

A native measure, `bench`'s time, follows the host's own CPU, and the
counters it reads follow what the host lets swole count. So `bench` fingerprints the
architecture, the CPU's model as `/proc/cpuinfo` or macOS's `machdep.cpu.brand_string` names
it, how many CPUs the run may use, and the build's rustflags as above; on Linux, everything the [capability probe](#capabilities) finds:
`kernel.perf_event_paranoid`, whether swole holds `CAP_PERFMON`, the PMUs the kernel lists, the
core PMU and the counters it opens, the mapped libc
image (by ELF build ID) loaded by the benchmark processes (refusing runs that mix libc builds or
leave a process's libc unverified) and `GLIBC_TUNABLES`, which pick glibc's string and memory
routines; and the cpufreq governor of the
[CPU](#cores) it times on, read and never set. `swole fingerprint bench`
runs a standalone host probe using the runner's own libc and taking no bench lock, printing that probe's
label on stdout and its inputs on stderr; when a workspace's benchmark targets load a different libc (such as a
Nix-packaged runner running benchmarks built in a project dev shell), `bench`
fingerprints the benchmark's mapped libc instead, and the governor it found, so look up a measurement series by the fingerprint printed by
the run or recorded in `--out` / `--report`.

On x86_64 SwoleSim presents the host's own CPU, not a fixed one: its guest CPUID is the host's, less the
[features it hides](#cpu-features-swolesim-hides), with the leaves that describe one core (its
APIC ID, topology, and core counts) zeroed and the cache leaves describing the simulated caches.
So two x86_64 hosts share a fingerprint only when their CPUs present the same remaining leaves and
the other inputs match. An aarch64 guest shows only the [few features](#cpu-features-swolesim-hides)
SwoleSim supports, so two aarch64 hosts present the same guest CPU when their supported
feature bits match. A change to SwoleSim that can move a count moves its version, its CPU
policy's, or the launch's, `cpus`, or `memory` line, so counts from before and after never share a
series.

## Allocations

Every mode counts each benchmark of swole's harness's heap allocations: `alloc_count`, the
allocations a call makes; `alloc_bytes`, the bytes they ask for; `peak_live_bytes`, the most
bytes the call's own allocations hold at once, which a free of a block allocated before the call
never lowers; `retained_bytes`, the heap the call still holds when it returns, its returned
value included: the bytes it allocated less every byte it freed, blocks from its setup included,
so a setup structure the call regrows counts only its growth, and a call that frees more than it
keeps, such as one that drops its input, reads negative; and `setup_bytes`, the heap the call
starts with that the process did not hold before the case's setup: the same net change, from just
before the setup to just before the call, so it holds the input the call reads, what a
`before` or `after` closure captures, whatever steps and the uncounted call before it left, and whatever else the process keeps from then, such as a
thread's, but not an arg's own heap, which swole builds as it lists the cases. A benchmark that defers its frees, as an epoch-based collector does, flushes them
inside the call for them to count. Each process that counts them sets the benchmark up and
calls it twice, and counts allocations during the second call, so neither
setup, the first call, nor the call's output's drop counts toward the call's own measures: a
structure kept across calls that the first call grows to fit reads no growth in the second, but
in `setup_bytes`. A `realloc` counts as
an allocation of its new size and a free of the old block.

- `sim` counts them in the same SwoleSim pass as its instructions: SwoleSim traps glibc's
  allocator entry points (`malloc`, `calloc`, `realloc`, `reallocarray`, `free`, `posix_memalign`,
  `aligned_alloc`, `memalign`, `valloc`, and `pvalloc`) as the guest calls them, reading each call's
  arguments and result without running code of its own in the guest, so they add nothing to any count. It
  tracks every block from the start of the process, so a free during the counted call knows the
  size of a block from before it.
- `bench` counts them in a pass of its own, under an interposer of glibc's allocator (`malloc`,
  `calloc`, `realloc`, `reallocarray`, `free`, `posix_memalign`, `aligned_alloc`, `memalign`,
  `valloc`, `pvalloc`) that swole preloads with its thread count, under the host's randomness and
  clock, as its times are. The interposer tracks every block it hands out from the start of the
  process, though not one the loader allocated before the interposer found the allocator. No
  other pass loads it, so its hooks' instructions are in no time or counter. On macOS, `bench`
  inserts an interposer of libSystem's allocator with `DYLD_INSERT_LIBRARIES`. On Windows,
  `bench` reports that allocation counts are unavailable.

A call no other thread ran beside, as the harness [watches](#thread-detection),
counts exactly, the same on every run, but for one whose allocations follow an input the host
decides. One beside which another thread ran, even one that never allocates, or whose setup
did, even one it started and joined, is sampled: SwoleSim's hooks and the
interposer count every thread's allocations and cannot tell whose each was, so the count, or the
pass, runs five times and each measure is the median of the five, with their least and most, marked `~` in
the tables. In `sim`, an exact count compares against the [sampled range](#compare).
In `bench`, a single reading beside a sampled range gives only a `~` change without a verdict.
A change of `retained_bytes` or `setup_bytes` is its signed difference in bytes, never a
percentage, which from a base at or below zero would read backwards. No throughput divides
`setup_bytes`, since the call processes none of what setup holds.

A benchmark whose global allocator never reaches glibc's `malloc`, as a `#[global_allocator]`
that maps memory of its own or a static allocator that defines `malloc` in the executable does,
has no allocation counts rather than counts of none: the harness first allocates through the
global allocator and, when SwoleSim's hooks or the interposer see nothing, says so, and swole
names the benchmark on stderr. Under `bench`, a static executable, which loads no interposer,
fails the pass.

`--out` holds the five as `alloc_count (<fingerprint>+<counter>)` and the rest, the mode's
fingerprint followed by a hash of what counted them, SwoleSim's hooks under `sim` and the
interposer under `bench`, since a change to how it counts can move them, and the hash of [what the benchmark reads](#what-a-benchmark-reads) when it
reads any, beside the headline for each benchmark that has them, a sampled one's with its `lower_value` and `upper_value`.
`--report` marks each as an allocation measure (`"pass":"allocation"`) and says whether it is
`sampled`, and adds `alloc_churn`, the bytes a call allocated for each byte of its peak.

### Sites

`sim` also names where each benchmark's allocations come from, from the profile SwoleSim
already writes: SwoleSim names each call into glibc's allocating functions by up to 40 callers on
its shadow call stack, and an allocation's
site is the first of them in the workspace's own crates, else the first outside the allocator,
glibc, and Rust's standard library, whose generic helpers count as the code that called them, with
the function it called toward the allocator: `` `a::fill` → `<alloc::raw_vec::RawVec<u64>>::grow_one` ``.
A `#[global_allocator]`'s own code, under Rust's allocation shim, counts as the allocator's. A call
one allocating function makes to another, as `realloc` of no block makes to `malloc`, is the outer
call's allocation, so the sites partition the allocations as SwoleSim's hooks count them: each
takes a call's stack as it counts its allocation, and an allocation that fails is neither. A
sampled benchmark's sites are its first run's. `--report` writes every site of each side under the
benchmark's `alloc_sites`, the most allocations first (`function`, `calling`, `allocations`), and a
`<base>` compare prints, below the functions behind each change, the three to five sites whose
allocations moved a benchmark's most its way, as it picks [functions](#compare). Sites count calls,
not bytes.

## Harness modes

A benchmark must be synchronous. Returning a `Future` fails to compile. Drive async work
to completion inside the benchmark with `runtime.block_on(...)`. For exact `sim` counts
with Tokio, build a current-thread runtime in setup.

Use `#[bench(setup = make, each = prepare)]` to give each call a fresh input that can
borrow from a setup built once. The harness passes the setup to `prepare` by mutable or
shared reference, then measures the benchmark. With a borrowed input it drops the output
and then the input after measurement, before preparing the next call. By value, the
benchmark owns the input and any drop inside the benchmark counts. This per-call window
applies to `sim`, the clock and hardware counters in `bench`, and both forms of `inspect`.
A sample's process usage still covers all its steps. `each` requires `setup` and excludes
`before`, `after` and `self_timed`.

Use `#[bench(self_timed)]` for a benchmark that takes `swole::Iterations` last and returns
the total `std::time::Duration` it timed. It may declare `args`, `setup`, `bytes` or `items`.
The harness rejects incomplete iteration consumption on every call, including warm-up.
`sim` rejects a zero duration in the counted call. `bench` rejects it in every sample it
keeps, allowing calibration to grow a batch past one tick of the host clock.
Reading `remaining()` or splitting the work with `split(workers)`
consumes no indices. Workers must consume and drop their shares before the call returns.
`sim` requests one iteration and counts the whole call, as do the allocation pass and
the hardware counters over their respective calls. The report's `self_timed: true` and
the note under the table describe this wider scope. A single-threaded `sim` count and
its comparison remain exact. Only other threads running alongside it make it sampled.
`inspect --native` refuses self-timed benchmarks because it cannot see their clock boundaries.

## Throughput

A case can declare the bytes or items processed per call. The harness evaluates `bytes` or
`items` once per selected case in each process, before the setup function and outside the
timed or counted call. This work stays outside the [setup heap measurement](#allocations).
Either takes an integer expression, or with `args`, a function of a clone of the case's argument. Only
the selected case's throughput reads enter [its input trace](#what-a-benchmark-reads).

Alternatively, setup can return `swole::with_bytes(value, n)` or `swole::with_items(value, n)`.
The harness reads the count from the first fixture and passes the inner value to the benchmark
and any steps. Borrowed inputs are built once. For an owned input the first call consumes that
first fixture, and each later setup must repeat the same unit and count. Declaring throughput
both on the attribute and in setup is a compile error, as is a literal zero or negative count
on the attribute. A change between calls or another count outside `1..=u64::MAX` fails the run.
Both forms produce the same `swole throughput <bytes|items> <n> <name>` record.
See the [harness examples](../crates/swole/README.md#throughput) and [report fields](#output).

## Recorded counts

A benchmark's own [counters](../crates/swole/README.md#recorded-counts) appear beside
swole's measures. `swole::Counter::new` sums the values passed to `.add(n)`, and
`swole::Peak::new` keeps the largest value passed to `.record(n)`. Both default to
`count`. The const builders `.in_ns()` and
`.in_bytes()` declare the unit of the supplied values. A static declaration rejects
swole's reserved measure names at compile time.

- `sim` reads the sum or maximum for one measured call. A call alone repeats exactly
  under pinned inputs. A call beside which another thread ran counts five times,
  and each measure is the median of the five with their least and most (`~`).
- `bench` divides each timed sample's sum by its iteration count. A maximum is the
  peak over all iterations in that sample. For example, if two calls record 10 ns
  and 30 ns, the sample contributes 20 ns for a sum and 30 ns for a maximum.
  Each side reports the median of the sample values with its interval, including
  for peaks. Paired changes use the median of each pair's head over base with its
  interval. Positive base samples with a zero head use linear paired ratios. If any
  base sample recorded zero, the change compares the medians, marked within or beyond
  their intervals.

Sums also have a share per byte or item of declared
[throughput](../crates/swole/README.md#throughput), such as `turns/item` in `count/item`.
Peaks have no such share. A counter present in some samples of a side contributes
zero in samples of that side that lack it.

Share one module-level static per name in each process. Before printing tables or
writing results, `sim` and `bench` check that all selected benchmarks in the working tree
use the same aggregation and unit for each name. A matching benchmark must also agree
with its base on each name they both record. A conflict between benchmarks confined to
the base produces a warning so a change that renames the conflicting metric can pass.

The runner checks each [wire declaration](#wire-protocol)
and rejects duplicate or reserved names. The table, `--report` and `--out` use the
declared unit, with plain counts shown as bare numbers in the table. `--out` holds each
as `<counter> (<fingerprint>)` beside the headline, with the
[environment's hash](#what-a-benchmark-reads) where the headline has it and
`lower_value` and `upper_value` for sampled values. All benchmarks sharing a series
in one metrics file must agree on its unit and aggregation, even when `bench --out`
includes a conflicting base. Counters enter no fingerprint.
`sim` fails if any recorded value reaches `9,000,000,000,000,000`, the exact count limit.

## Diagnostics

Beside each measure a run takes, swole derives the ratios that say why a benchmark runs as it
does, each where the run took what it divides, into the details table and `--report`:

- misses per thousand instructions (`MPKI`): natively the cache misses and branch mispredicts
  (`cache MPKI:u`, `branch MPKI:u`), and under `sim` the simulated L1 instruction and data,
  last-level, and branch misses (`LL MPKI`);
- the branch miss rate, mispredicts over branches;
- under `bench` except on Windows, which charges CPU time a whole tick at a time, the kernel's
  share of the CPU time, from rusage;
- under `bench`, where one clock times each whole sample, except on Windows, which charges CPU time
  a whole tick at a time, `CPUs busy`: the process's average CPU
  occupancy, the CPU time it used, user and system, over its samples' wall clock, as the harness
  measures both, sampled between the least
  and most one sample was, since the scheduler moves it. Under one, the process was off the CPU,
  as on a lock or I/O, or when the host ran something else; over one, it ran threads in parallel,
  any of the process's beside the benchmark's own included.

A ratio of a sampled measure is sampled, its spread the widest its inputs' allow. A percentage's
change shows in points (`pp`).

A paired `bench`'s regression, a slowdown whose whole interval lies above no change, and a
compare's, a headline count, or `sim`'s estimated cycles, grown past its spread, names its likely cause in a column beside it, from the
first two of these its measures show, each citing the measure on both sides: `off-CPU` (`CPUs
busy` lost 0.1 and ended under 0.9), `more instructions` (1% more), `memory-bound` (the native
cache, simulated last-level, or simulated L1 data MPKI grew by a quarter and 0.1), `branch
mispredicts` (its miss rate gained half a point, or its MPKI grew as memory-bound's do),
`frontend-bound` (the simulated L1 instruction MPKI did), `kernel` (its share gained 5 points),
and for a time that moved 1 to 3% with its instructions, branches, and some MPKI counted on both
sides the same, `likely code alignment`: the same code at other addresses, as an unrelated change
can shift it.
A sampled measure counts only past its spread, a side counted once past its one value.

### Findings

A standalone `sim` or `bench` run flags where each benchmark is worth investigating,
after its other tables: a `Findings to investigate` table, every finding of a suite of at most ten
benchmarks or with `--all-details`, else each one's likeliest, of only a standalone `sim`'s 50
costliest benchmarks above 50 (see [Output](#output)), and in `--report` each benchmark's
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
| `major-faults` | above 0.01 major faults a call, always `high` |
| `minor-faults` | above 1 minor fault a call, as glibc's `mmap` of each allocation over 128 KiB takes |
| `cache-misses` | `cache MPKI:u` above 1 on x86, or above 20 on aarch64 where Linux maps the generic event to L1D refills |
| `ll-misses`, `l1d-misses`, `l1i-misses` | under `sim`, the simulated last-level MPKI above 1, L1 data above 20, L1 instruction above 5 |
| `hot-code-bloat` | under `sim`, `l1i-misses` with one function holding half or more of the I1 misses, which it names |
| `branch-misses` | a branch miss rate above 5%, or branch MPKI above 5 |
| `kernel` | the kernel's share of a sample's CPU time above 20% |
| `off-cpu` | `CPUs busy` below 0.9 |
| `low-ipc` | `IPC:u` below 1 |

`sim` counts one call after one warm-up, whose cold caches and predictors put a short
call past every MPKI threshold, so there an MPKI or branch miss rate flags only once the call took
10,000 misses or more in every sample. A fault's count
covers a sample's setup beside its calls, so its finding names either, and `bench` reports each
fault count with the least and most a sample took a call. A call's `retained_bytes` flags nothing: the harness drops a returned value
after the call, and a dropped input frees memory, so only growth across calls would show a leak.
A comparison names causes instead, and writes no `findings`.

## Wire protocol

The runner drives `swole::main()` through environment variables and, for timing, stdin.
The harness accepts only Cargo's `--bench` and `--quiet` arguments. It starts each group of
stdout records on a fresh line, even if the benchmark left a line unfinished. A case name
can contain spaces and always occupies the rest of its line.

### Listing and selection

The runner sets `SWOLE_PROTOCOL` to its protocol number (currently `3`) and selects one
of two operations. The harness rejects a missing or mismatched version before either operation.

- `SWOLE_LIST=1` prints `swole protocol <n>` followed by `swole ran <name>` for each case in
  name order, without evaluating throughput, running setup, or calling a benchmark. The runner
  checks the version in the listing before it measures anything.
- `SWOLE_BENCH=<name>` selects a single case. For a count under SwoleSim the harness warms
  up with one call, then counts the second. The native passes below also use this selector.

With neither variable set, the harness runs every case once in name order, as for
`cargo bench` and `cargo test --benches`. After a normal run or a simulated count, it prints
`swole recorded <sum|max> <count|ns|bytes> <value> <counter> <name>` for each
[counter](#recorded-counts) the call updated, then `swole throughput <bytes|items> <n> <name>` if declared, then `swole ran <name>`.
`--quiet` suppresses the final `swole ran` record. A runner-driven count also reports
`swole timer own <name>` for a self-timed benchmark, since it counts the whole function,
including work outside the benchmark's timer.

On x86_64 and aarch64 the harness sends `SWOLE_BENCH_FN <address>` before the call
and `DUMP_STATS_AT <name>` after it. These requests do nothing natively. SwoleSim counts
all guest threads [from function entry through the outer return](#what-it-counts). A harness run as
`--program` can dump multiple named cases in one process. Other architectures issue no
requests. A job that measures nothing fails, as does a measured call that
[reads a file or environment variable](#what-a-benchmark-reads).

### Timing and profiling

With `SWOLE_TIME=1`, each line of stdin requests a sample with a positive `u64` iteration
count. The harness replies on stdout and exits at EOF. The first reply begins with an
optional throughput record followed by one timing window record. The window alone
identifies a self-timed benchmark. Only untimed counts emit `swole timer own <name>`.
The runner rejects this record during timing. When comparing Git builds, use the same
runner and harness revision on both sides, even within an unreleased protocol version.

| Record | What the clock covers |
| --- | --- |
| `swole window sample` | All calls in a sample together |
| `swole window call <reasons>` | Each call separately, with comma-separated reasons from `setup`, `before`, `after`, `input_drop`, `output_drop`, `input_clone`, `each` |
| `swole window own` | The duration the benchmark returns for its loop |

Linux reports the process's mapped libc identity once as `swole libc <record>`. After any
[thread record](#thread-detection), each reply ends with the following records in order.

1. On 64-bit Unix, `swole rusage` gives user and system CPU nanoseconds, peak resident bytes,
   minor and major page faults, and voluntary and involuntary context switches. A count
   that fell during the sample reads `-`. If the CPU split is unknown, the first two fields
   are `-` and total CPU nanoseconds. On 64-bit Windows, `swole rusage windows` gives user
   and kernel CPU nanoseconds, peak working set bytes, page faults, and process cycles.
2. Only for the `sample` window on these hosts, `swole wall <nanoseconds>` gives the wall
   time covered by the usage measurement.
3. A `swole recorded <sum|max> <count|ns|bytes> <value> <counter> <name>` line gives
   each counter's sum or maximum over the sample's calls. The harness omits untouched counters.
4. `swole sample <nanoseconds>` ends the reply with the total measured duration.

On Linux, `SWOLE_PROFILE=1` alongside `SWOLE_TIME=1` enables the runner's perf events with
`prctl` just inside each clock interval, or around the whole function for a self-timed case.
`swole inspect --native` reads the window and refuses `own` because those events could include
work the benchmark left out of its duration.

### Thread detection

Native passes print `swole threaded <name>` when another thread is present at a measured
call or sample boundary, or when the Linux preload or macOS interposer sees a thread
start during it. The heap pass also watches setup. Windows checks for threads absent at
process startup and leaves coverage unknown when it sees none, since a thread can start
and finish within one sample. Under SwoleSim the simulator detects other guest threads
itself, including for `--program`, so the runner can [sample threaded counts](#what-it-counts).

### Hardware counters and heap

For a [native counter pass](#bench), `SWOLE_COUNTERS` gives the number of Linux perf counters
the runner opened and `SWOLE_ITERATIONS` the number of calls in one sample. The harness
replays timing's warmup, one call followed by batches doubling from one up to the sample
size. It then measures one sample, using `prctl` as for profiling. A self-timed benchmark
gets one call with the requested iteration count. The runner supplies the privileges to
open the counters and preloads thread tracking.

The harness reads each counter once with `read()`, fails on multiplexing, and prints
`swole counted <value>... <name>` in opening order after `swole libc` and before `swole ran`.
If another thread ran beside a calling-thread-only pass, the harness skips the counter
reads and reports the thread. The runner counts again with `SWOLE_INHERIT=1` so each
thread inherits the counters and `read()` sums their work.

For a separate [allocation pass](#allocations), `SWOLE_HEAP=1` requires the allocation
interposer the runner preloads on Linux or inserts on macOS. The harness probes the global
allocator with one allocation. If it bypasses the interposer, the harness reports
`swole allocs bypassed <name>`. Otherwise it sets up the case and calls it twice, reporting
three records for the second call.

- `swole allocs <allocations> <bytes> <peak bytes> <name>` gives allocation count, requested
  bytes, and peak live bytes.
- `swole retained <bytes> <name>` gives bytes allocated less bytes freed during the call,
  which can be negative.
- `swole setup <bytes> <name>` gives the net change from before setup to just before the
  second call, including steps and the warmup call.

SwoleSim counts allocations through its own hooks on glibc's allocator during instruction
counting, without a separate pass.

## Output

With `--json`, a successful command prints one JSON object and a trailing newline on stdout.
Progress, warnings and hints stay on stderr. Pass the flag before the `--` that introduces Cargo arguments.

```bash
swole list --json | jq -r '.benchmarks[]'
swole sim --json | jq '.benchmarks | map_values(.head.instructions)'
swole bench main --json | jq '.benchmarks | map_values(.change.verdict)'
swole inspect --json encode main | jq '.functions[] | {function, delta}'
```

`sim` and `bench` print their complete [report](#report-json), including in comparisons.
See [schema versions](#schema-versions) for each mode. `--report <file>` alone keeps Markdown on stdout.
With both flags the file and stdout receive identical bytes. `--out <file>` still writes separate
metrics wherever supported.
`--all-details` controls Markdown only and fails with `--json`. [Doctor](#doctor) uses its own schema.

### List JSON

`swole list --json` lists the same names as the default one-per-line output, without timing or
counting any benchmark. The object has integer `schema_version` (1) and `protocol` (the verified
harness wire version), plus three sorted arrays. `benchmarks` contains the names as strings.
`targets` contains one object per harness target, sorted by Cargo `name` then by its sorted
`benchmarks` array, which can be empty. Different packages can have targets of the same name.
`skipped_targets` lists the names of targets that printed no harness protocol. A listing with
no benchmarks at all fails in either format.

```json
{"schema_version":1,"protocol":3,"benchmarks":["benches/codec.rs::encode"],
 "targets":[{"name":"codec","benchmarks":["benches/codec.rs::encode"]}],"skipped_targets":[]}
```

### Inspect JSON

`swole inspect --json` returns integer `schema_version` 3 for `sim` and 1 for `native`, the full `benchmark` name, `mode`
(`"sim"` or `"native"`), `head` totals and the ranked arrays `functions` (up to five), `lines`
(up to ten) and `disassembly` (up to three). These follow the same selection as [Inspect](#inspect).
Each disassembly has `function`, `object`, an `entries` array and a boolean `truncated` indicating
omitted entries. It lists up to 120 changes in diff order or the 120 hottest measured instructions
in address order. Each instruction has an `address` (hex string starting with `0x`), disassembled
`text`, and `file` and `line` (both null if no source file is known). Source rows have `file`,
`line` and trimmed `source` text as shown by inspect, empty when unavailable. Line numbers are
integers, with zero for an unknown line in a known file.

#### Simulated profiles

- A cost has integer `cycles` (estimated) and `instructions` (executed). Both `head` and `base`
  are costs with `text_bytes`, boolean `threaded` and an `unlocated` cost for code with no known
  file. A threaded profile includes other threads' work and can vary. `base` is null without a comparison.
  With `--base-dir`, the top-level `base_dir` string gives the path as supplied.
- Each function has `function`, `object`, `status` (`standalone`, `paired`, `new`, `gone` or
  `unpaired`) and `base` and `head` self costs with one-based `copy` and nullable `code_bytes`.
  A missing side is null. `unpaired` means the other side ran the function but no copy matched.
  `delta` holds signed head minus base `cycles`, `instructions` and `code_bytes` (null if either
  size is unknown). The whole delta is null unless paired.
- Source rows have `base` and `head` costs and a signed `delta` cost. A comparison ranks by
  absolute change in cycles at the same file and line, counting an absent line as zero.
  Without a comparison both `base` and `delta` are null.
- Each disassembly has `head` and nullable `base` as for functions, each adding the static
  `instruction_count`. Its `kind` is `listing` for a standalone run, `new` or `unpaired` for a
  head listing without a matching base symbol, or `diff` for matched symbols. With more than
  64,000 instructions on either side of a pair, `kind` is `too_large`, `truncated` is true and
  `entries` is empty. An empty `diff` means unchanged code. Each entry has nullable `base` and
  `head` instructions with costs (zero for unexecuted code). A listing or addition has only
  a head instruction, a deletion only a base instruction, and a retargeted branch has both.

#### Native profiles

`inspect --native --json` has no `base`. Its `head` contains the pinned `cpu` number, `pmu` name,
`event` (`cycles:pp`), `sampler` (`PEBS` or `AMD IBS op`), `period_cycles`, `samples`, `target_samples`,
`unweighed` (samples with no weight), `calls`, `timed_ns`, booleans `threaded` and `each_call`
(sampling bracketed each call individually), `measure`, total `weight` and `unlocated_weight`
(no source line). Counts, durations and weights are integers. For PEBS the measure is `cycles`,
weighted by the sampling period. For IBS it is `latency`, weighted by the sampled ops'
tag-to-complete latency in cycles. Overlapping waits can count multiple times.

Each function (`function`, `object`), source row, disassembly (with `code_bytes`) and instruction
in its `entries` has `weight` and `share`. Each share is a fraction of the whole profile's weight,
including unlocated samples and any kernel work hidden from the function table when `each_call`
is true. These are samples from one run and can move with host load.

### Markdown and metrics

By default, `sim` and `bench` lead stdout with the run's [fingerprint](#fingerprints), `fingerprint: <label>`, a paragraph
above the tables, on their own stream so a reader that merges stdout and stderr through two pipes
(PowerShell's `2>&1`) never splits it from them. It keeps a large suite's results short: each headline table prints every benchmark, sorted
by its change. The details table shows benchmarks that moved, were added or removed, changed
timer kind, or were unresolved. Of each, it prints only the rows that moved, with a note of what it
left out; a suite of at most ten benchmarks prints every one, and `--all-details` every row of
every one. A run without a base moves nothing, so a suite of more than ten prints no details,
and says so. A change from an exact zero shows the absolute change, as `+3`, rather than a
percentage of none.

A standalone `sim`'s headline table is `| benchmark | instructions | estimated cycles |`, a row a
benchmark in the order of their names, both counts of a [sampled](#what-it-counts) one as
`~<median> (<least> to <most>)`. A suite of more than 50 benchmarks prints only the 50 costliest by
estimated cycles, ties by instructions then name, in every table, the counts, caveats, hot
functions, and findings alike, so stdout stays a size an agent reads whole; one line under the
counts says how many it left out. `--all-details` prints every benchmark. `--report` holds them all.

`--out` writes each benchmark's headline measures, available heap allocation measures, and
recorded counts. It fails if the file would exceed Kixel Quest's 8 MiB inflated limit (which a
run attempt shares across all `metrics.json` and `junit.xml` files, beside its 1 MiB compressed
archive limit). `sim --out`
writes one sample of the run's commit: its instructions and estimated cycles, and for a
benchmark counted several times, each measure's median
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

### Report JSON

`--report <file>` and `--json` write every measure of every benchmark, by side, as JSON: its
`schema_version`, the mode, the
fingerprint and its inputs, the base's commit when there is one, and for each benchmark, each
side's measures by name, each a `value` and a `unit` (in `bench`, a call's share for sums and a
sample peak for maxima), and for one
counted several times, the `lower` and `upper` of its samples, for `sim` every
[simulated event](#simulated-cycles) and the estimated cycles, whether
another thread ran beside it, `"self_timed": true` for a benchmark that times itself on every measured side (whose
`sim` count spans the whole call, setup and teardown its own clock leaves out among
it, as a note under the table also says), the `text_bytes` of the executable it ran in by side, for a `sim`
run without `<base>` each benchmark's [hot functions](#hot-functions) as `functions`. In a `bench` report,
the top-level `clock_resolution_ns` and `clock_overhead_ns` give the host clock's tick and median
empty bracket in nanoseconds. Each side's `time` is the duration it measured. The benchmark's `windows` object records each measured
side's timing window (`{"window":"sample"}`, `{"window":"call","reasons":[...]}` with reasons from
`setup`, `before`, `after`, `input_drop`, `output_drop`, `input_clone`, and `each`, or `{"window":"own"}`) on every
standalone and paired row. Both `sample` and `call` use the wall clock. Only `own` uses the
duration returned by the benchmark. Only benchmarks present on both sides have a
`change` object. Its `verdict` follows [Verdicts](#verdicts). A timer switch gives exactly
`{"verdict":"unresolved","reason":"timer_changed"}`. Every other comparison includes
`value`, `lower`, `upper` and `unit` for the paired ratio and its 95% interval. Those fields
are diagnostic when the verdict is `unresolved` with `reason` set to `mixed_window`,
`short_per_call_window` or `throughput_changed`. A benchmark
that declares its [throughput](../crates/swole/README.md#throughput) has each count and its
allocations' per byte or item beside it, such as `estimated cycles/byte` or `instructions:u/byte`,
and under `bench` a `throughput` in `bytes/s` or `items/s`, except for a benchmark that times itself, whose returned time is not wall clock:

```json
{"schema_version":6,"mode":"bench","fingerprint":"x86_64-1a2b3c4d5e6f","host":["arch: x86_64","..."],"clock_resolution_ns":1,"clock_overhead_ns":18,"base":"<the base's full commit ID>",
 "benchmarks":{"benches/varint.rs::encode[300]":{
   "base":{"time":{"value":20.3,"unit":"ns"},"instructions:u":{"value":81.0,"unit":"events"},"user time":{"value":20.1,"unit":"ns"}},
   "head":{"time":{"value":19.2,"unit":"ns"},"instructions:u":{"value":77.0,"unit":"events"},"user time":{"value":19.0,"unit":"ns"}},
   "windows":{"base":{"window":"sample"},"head":{"window":"sample"}},
   "change":{"value":0.9458,"lower":0.9412,"upper":0.9501,"unit":"head/base","verdict":"faster"}}}}
```

On Unix, a `bench` report also records the full executable's BLAKE3 digest for each benchmark
built on both sides, under `executable_blake3.base` and `executable_blake3.head`. Matching digests
rule out a difference in those files. Libraries and runtime inputs can still differ. The digests
are diagnostic only and never affect a verdict.

In a paired `sim` or `bench` report, `fingerprint` and `host` describe the working tree's build.
When the base's build fingerprint differs, the report adds `base_fingerprint` and `base_host`.
If the working tree builds no selected benchmarks, `fingerprint` and `host` describe the base.
A `sim` or `bench` report holds the host checks the run depends on under
`capabilities`, as [Doctor](#doctor) says.
A `sim` report also holds `hidden_cpu_features`, the host's CPU features SwoleSim hides, and
`skipped_by_sim`, the benchmarks either side lists natively alone, as
[CPU features SwoleSim hides](#cpu-features-swolesim-hides) says.

In a `swole sim <base> --report <file>` comparison, each benchmark counted on both sides
also has the following fields, independent of which rows the Markdown tables show.
Added and removed benchmarks have only their measured side.

- `change` pairs every measure with the same name and unit on both sides. Each entry holds
  `delta` (head minus base), `unit`, and `ratio` (head divided by base, omitted for a zero base).
  A percentage's delta is in percentage points. For signed heap measures, use the delta to
  tell which way the count moved. Changes use the values before display rounding.
- A change with either side sampled has `"sampled": true`. For comparable measures, an exact
  value `v` counts as `[v, v]`. The verdict is `"within_spread"` if the intervals overlap or
  touch and `"beyond_spread"` if they are disjoint. Two comparable exact values omit the verdict.
  For example, `"instructions": {"delta": 20, "unit": "instructions", "ratio": 1.2,
  "sampled": true, "verdict": "within_spread"}` means the medians rose from 100 to 120
  but the samples overlap.
- With `"verdict": "unresolved"`, the delta and ratio are diagnostic only. Check `reason` in order.
  - `scope_changed` applies to every shared measure if only one side uses `self_timed`.
    The benchmark has a `scope_changed` object with `base_self_timed` and `head_self_timed`
    booleans. It reports `"self_timed": true` only when every present side times itself.
  - `throughput_changed` applies when both sides declare different work per call, except
    for normalized `/byte` or `/item` measures with the same unit.
  - `no_spread` applies to sampled `alloc_churn`, a ratio of medians without its own interval.
- Scope and throughput changes omit `cause`, `moved_functions` and `moved_sites`. Each side's
  raw `alloc_sites` remains available.
- `cause` appears when [diagnostics](#diagnostics) explain a regression in instructions or
  estimated cycles. Its `kind` names the first cause (`memory-bound`, `branch-mispredicts`,
  or `frontend-bound`), its `summary` matches the headline, and its `details` array gives
  each cause's `kind` and the `measure` to look up in `base` and `head`, in headline order.
- `moved_functions` lists the [top movers](#compare) for each simulated measure, largest
  first per measure. Each has its `measure`, raw function `name` and `object`, and self costs
  `base`, `head`, and `delta`. `moved_sites` lists the top [allocation sites](#sites) by
  `function` and `calling`, with the same three counts in allocations. A mover absent on
  one side counts as zero there. Each array is present when comparable sides both have that profile
  and empty when its totals held. With `"first_run": true` on the benchmark, the movers
  come from the first run on each side and may differ from the change of the medians.

#### Schema versions

| document | `schema_version` |
| --- | ---: |
| `sim` report (`--report` / `--json`) | 4 |
| `bench` report (`--report` / `--json`) | 6 |
| `doctor --json` and report `capabilities` | 4 |
| `list --json` | 1 |
| `inspect --json` (`sim`) | 3 |
| `inspect --json` (`native`) | 1 |

A schema version bumps only when an emitted field changes meaning or is removed; new fields
keep the version and may be ignored by older readers. Within a schema version, compare `sim`
counts only across matching [fingerprints](#fingerprints).

A benchmark's name is the one its hooks dump. The harness names its own by
[file, module, function, and argument](../crates/swole/README.md#names).
## Test

`swole test` runs a Cargo workspace's stock libtest tests with no config file: it builds them in
one Cargo build linted by Clippy, then runs each test binary's tests in parallel batches, one
test at a time in each, so each test is bounded and a crash or hang names its test. It needs
Unix process groups, so it runs on Linux and macOS and fails on Windows; [`swole check`](#check)
builds the same way, without running anything, on all three. Each argument that is not an
option is a filter, selecting the tests whose names contain one. Arguments after `--` go to
Cargo, such as `-p moq-net` or `--target aarch64-linux-android`, never to the test binaries:
swole refuses a second `--`, `--doc`, `--message-format`, and `--no-run`, which `swole check`
is for.

| option | default | what it does |
|---|---|---|
| `--timeout <dur>` | `60s` | how long each test, and each binary's start-up, may run, as `500ms`, `60s`, or `5m` |
| `--jobs <n>` | every core | how many batches run at once |
| `--no-fail-fast` | off | keep starting batches after a failure |
| `--no-clippy` | off | build without `clippy-driver`'s lints |
| `--allow-warnings` | off | let a build that warns run its tests |
| `--no-sandbox` | off | use the host network, filesystem, and environment on native Linux |
| `--real-time` | off | use the host clock and randomness, allowing sleeps and elapsed waits |
| `--shuffle <seed>` | off | shuffle batch membership and dispatch order |
| `--ignored` | off | run only the libtest tests marked `#[ignore]`, such as those needing hardware; a binary whose harness is not libtest's still runs whole |
| `--no-cache` | off | neither replay nor record passing batches |

`--timeout` bounds each test of a libtest binary, and each test of a libtest harness a test
runs on the same stdout; a binary whose harness is not libtest's (`harness = false`) runs whole,
as one test, under one bound. Listing a binary's tests gets at least 30 s, so a short
`--timeout` does not fail a slow runner before any test runs. Nothing retries a failure into a
pass, so a flaky test fails the run.

### Build

By default, `swole test` compiles tests, examples and benchmarks in one Cargo build and lints
them with Clippy (`clippy-driver` as Cargo's workspace wrapper), so no separate `cargo clippy`
compiles the workspace again. It observes Cargo's `required-features` and preserves library and
binary `test = false` settings. When selected packages opt out of tests but still opt into
benchmarks, benchmarks sharing a name are compiled only if every selected package defining that
name has its required features enabled, including features on selected dependencies under their
manifest aliases. The pre-build cache validates the workspace's target plan before replaying
package records from that plan. Explicit target selectors after `--` replace the defaults.
Benchmark targets run only with `--bench <name>` or `--benches`. The default runs an example
only if it declares `test = true`.

The default build denies warnings. It sets
`profile.dev.debug` and `profile.test.debug` to line tables for panic backtraces and sets
`profile.dev.build-override.debug` to false. On macOS, building for macOS, it also sets `profile.dev.split-debuginfo`
and `profile.test.split-debuginfo` to `packed`: the default `unpacked` leaves the line tables in
object files the binary names by path, which a build cache such as mbx remaps and does not
restore, so backtraces lose their lines. The test profile inherits that build override
unless it defines its own. Swole's defaults take precedence over `Cargo.toml` and Cargo config
files. Explicit Cargo `--config` and `CARGO_PROFILE_*` overrides take precedence over swole's
defaults, including `profile.dev.debug` and `profile.dev.split-debuginfo` inherited by the test profile. Release and custom
profiles keep their configured settings.

### Batches

Each binary lists its tests, then splits them into a batch for each of `--jobs`, or one a test
when it has fewer; a binary whose passes the [test cache](#test-cache) keys always splits into
32, so hosts of any core count key the same batches. Each batch takes every nth test, so a
module of slow tests spreads across batches rather than filling one, and the batches take turns
across binaries, so each binary starts early. A batch is one process running its tests by
exact name with `--test-threads=1`; when a test crashes the process or runs past `--timeout`,
that test fails and a new process runs the rest of the batch.

A test that fails after other tests in its process reruns alone. It still fails, and says
whether it passes alone, so a test before it left state that broke it, or fails alone too. A
failing test whose output a later crash or hang lost takes its output from that run alone. A
process that crashed or hung after each of its tests passed fails the batch, naming them.

Once a binary exits, swole kills what is left of its process group and reads the rest of its
output, however long a loaded host takes. A process that left the group, such as a daemon a test
started, and still holds the binary's stdout or stderr open a second later fails the batch, or the
listing, as output cut short: give such a process its own stdout and stderr.

Each failure prints as its batch finishes, as `FAIL [<time>] <test>: <why>` with what the test
printed, and the run ends with a line counting the tests that passed, failed, and were ignored.
Libtest's own `RUST_TEST_THREADS`, `RUST_TEST_NOCAPTURE`, `RUST_TEST_SHUFFLE`, and
`RUST_TEST_SHUFFLE_SEED` are removed from each batch's environment, since each would change what
libtest prints. `--shuffle <seed>` reshuffles batch membership and dispatch order; nightly
libtest also shuffles the tests within a batch, while stable libtest runs them by name.

Where mbx's scheduler paces tests (its `scheduler.enabled` and `scheduler.tests` settings are
both `true`), each batch first waits on `mbx reserve --cpus 1` for a core of its, so tests share
the host's cores with every other build and test mbx schedules. `sim`, `inspect`, and their
SwoleSim relisting and profile passes use the same reservation whenever `scheduler.enabled` is `true`, regardless of
`scheduler.tests`. All three commands skip the reservation when the caller already restricts its
CPU affinity. `MBX_SCHED_DISABLE` disables both forms while inside an existing reservation.

### Dispatch

By default, `swole test` starts batches from newly compiled or relinked binaries before
batches from untouched binaries. Within each group the most recently written binaries go
first. `--shuffle <seed>` randomizes dispatch order.

After a failed batch, swole stops starting new batches and reports how many it skipped.
Dispatched batches finish, including resuming after a crash or timeout, and their passing
results can still populate the test cache. Use `--no-fail-fast` to run every batch.

### Sandbox and clock

A native Linux batch, one built for the host and run with no configured runner, runs in a
sandbox unless `--no-sandbox`: new user, mount, network, and IPC namespaces, so it has a
loopback of its own; a fresh writable `TMPDIR`; Cargo's test environment with every other
variable removed but `RUST_BACKTRACE` and `RUST_LOG`; and private read-only mounts plus
Landlock, which leave `TMPDIR` the only place it writes. `swole doctor`'s `test_sandbox` and `test_io_uring` checks
say whether this host allows it, and how to grant it.

Unless `--real-time`, a dynamically linked GNU x86_64 or aarch64 Linux test, or a native macOS
test, and each program it launches that inherits the preload's variables and can load it (on
macOS, one SIP does not strip `DYLD_INSERT_LIBRARIES` from), loads swole's test preload, which gives it a deterministic virtual clock and random
source. A process that sleeps, arms a timer (on Linux), or waits on a timed wait until the
timeout expires, including a library's background wait, aborts, so its test fails naming the
call: a test paced by the host's clock passes or fails with the host's load. A wait that wakes
before its timeout passes, so `#[tokio::test(start_paused = true)]` and loopback I/O under a
safety `tokio::time::timeout` run cleanly. A native test the preload should load into but that
never loaded it, such as a statically linked one or a macOS one signed with the hardened
runtime, fails, naming the fix or `--real-time`.
A batch on macOS gets the preload alone. A configured runner or a test on another host runs with
its own environment, clock, and randomness.

### Target runners

Each binary runs as Cargo would run it: through the runner Cargo's configuration sets for its
target (`target.<triple>.runner`, a `cfg()` runner, or `CARGO_TARGET_<TRIPLE>_RUNNER`), such as
`xcrun simctl spawn`, Intel SDE, QEMU, `wasmtime`, or an `adb` wrapper, from its package's
directory, with the environment Cargo gives it. A runner may run the binary elsewhere or strip
the loader's variables, as `simctl spawn` does, so a binary a runner launches gets no sandbox or
preload and is never cached.


### Test cache

A batch whose every test passed natively on Linux, in the sandbox, under the preload's clock and
randomness, unshuffled, with no runner and no `--no-cache`, is
recorded with the workspace files its processes read, and replays while those files hold what
they held, and `RUST_LOG` what it held, from any checkout of the workspace. `RUST_BACKTRACE`,
which prints only on a failure, never misses. A batch is keyed by the test binary's loaded ELF
image, its exact tests, and how it runs, and its inputs are named relative to the
workspace and the target directory, so another checkout of the same commit, at another path,
finds the same passes; a binary that holds the checkout's path where it can read it at run
time, as one built with `env!("CARGO_MANIFEST_DIR")`, replays only in that checkout, and the run
names it. A batch whose processes read host files outside the workspace, its `TMPDIR`, and the
host's immutable system paths, enumerate a directory raw, or launch a program the preload cannot
follow fails, since the cache cannot key it. A cached build is recorded with the files and
variables it read, so a run of the same request whose every package still reads the same and
whose every batch replays skips Cargo too.

The loaded ELF image's digest covers the ELF class, endianness, architecture, entry point, loader
program headers, and `PT_LOAD` bytes, with the ELF header's section-table fields zeroed and
`.note.gnu.build-id` excluded, so changes confined to non-loaded debug, symbol, or comment
sections preserve the key. Content opens through `/proc/self/exe` and `/proc/thread-self/exe`
track the executable of the process that made the call. A content open of the batch executable,
including through its own path, records a `self:exe` dependency on that file's full contents. A
batch with this dependency always misses pre-build replay. A link probe such as
`std::env::current_exe()` adds no such dependency.

The cache lives under `~/.cache/swole/test` (or `$XDG_CACHE_HOME/swole/test`), which keeps about 1 GiB, evicting the least
recently used, and in mbx's remote cache when mbx's settings name one: `remote.url` (plain
HTTP, as mbx-cache's local forwarder serves it), `remote.namespace`, `remote.token` or
`remote.token_file`, and `remote.mode`, read through `mbx settings get` or, without mbx, its
`MBX_REMOTE_*` variables. A host publishes passes to the remote only once `remote.trust_writes`
is `true`. The remote is an optimization: once a request fails, swole says so once and runs on
without it. The run says how many batches replayed.

### Check

`swole check [--no-clippy] [--allow-warnings] [--no-cache] [-- <cargo test args>...]`
runs that same build, with `--no-run`, on Linux, macOS, and Windows: the same lints, targets,
profile defaults, and, on native Linux without `--no-cache`, the same remap of the
workspace's path. It runs no test, bench, or example, so a `swole test` after a check that ran Cargo,
with the same options, compiles nothing. `swole test` remaps only when it caches, so check before a `swole test`
with `--no-sandbox`, `--real-time`, `--shuffle`, or `--no-cache` with
`swole check --no-cache`. It refuses what `swole test` refuses (`--doc` and `--message-format`) and arguments after a second `--`; `--no-run`
is accepted and ignored. On native Linux it first looks up the pre-build cache read-only: when
a `swole test` of the same request recorded a build whose every package still holds, it says so
and exits without running Cargo, leaving `target/` as it is; `--no-cache` skips the lookup and
builds. It never records a
build itself, since a record names each binary's tests, which only `swole test` lists. The
build's record keys only what moves the build, so a `swole test` with any `--timeout`, preload,
or io_uring support records one `swole check` finds; a `swole test --ignored` records none.


## Design records

Historical spikes and measurements that settled major design choices:

- [sim-backends.md](sim-backends.md): SwoleSim vs. Valgrind Callgrind, QEMU TCG, and DynamoRIO, plus
  a reverted fork-server and the trace-walk spike.
- [sim-cycle-model.md](sim-cycle-model.md): an out-of-order core model vs. the `estimated cycles` formula on two hosts, and its no-go verdict.
- [sim-compare-worktree.md](sim-compare-worktree.md): warm-base comparison measurements and the exact-count no-go verdict.
- [native-inspect.md](native-inspect.md): Intel PEBS and AMD IBS op sampling and latency weighting for `swole inspect --native` (with fixture [amd-ibs-boundary.rs](amd-ibs-boundary.rs)).
- [native-inspect-arm.md](native-inspect-arm.md): Arm SPE for `swole inspect --native` on AArch64 Linux, and its no-go verdict while swole's hosts expose no SPE.
- [release-ledger.md](release-ledger.md): evaluation of release-range attribution and why a standalone ledger command was dropped.
- [bench-execution-spike.md](bench-execution-spike.md): measured launch and counter experiments for native `bench`.
- [sim-aarch64.md](sim-aarch64.md): same-ISA ARM64 translator measurements, Linux design, and Apple Silicon loader split.
- [sim-apple-silicon.md](sim-apple-silicon.md) records the macOS loader and JIT measurements and the production no-go verdict.
