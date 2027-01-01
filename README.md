# swole

**Rust benchmarks your coding agent can trust.**

**[swole.kixel.me](https://swole.kixel.me)**

[![crates.io](https://img.shields.io/crates/v/cargo-swole.svg)](https://crates.io/crates/cargo-swole)
[![docs.rs](https://img.shields.io/docsrs/swole)](https://docs.rs/swole)
[![license](https://img.shields.io/crates/l/cargo-swole.svg)](#license)

Wall-clock times vary with CI load, so a coding agent can mistake a quieter runner for a faster edit.
swole [replaced Valgrind](https://github.com/kixel-ai/swole/blob/main/docs/sim-backends.md)
with SwoleSim to speed up repeatable measurements by counting instructions and heap allocations
in one pass.

- 🎯 **Repeatable counts.** `swole sim` counts instructions and simulates cycles. For the same
  build, exact counts repeat bit for bit on Linux hosts that share a fingerprint. If other threads run
  alongside the benchmark, swole marks the sampled result `~` and shows its spread.
- 🔬 **Real hardware.** `swole bench` times the same compiled `#[bench]` functions.
  Give it a base commit to pair its samples with those of your working tree.
- 🧭 **Find the cause.** See which functions and allocation sites account for a regression.
  `swole inspect` diffs the hot assembly or samples it on hardware with `--native`.
- 🧩 **No configuration.** Run locally or in CI without a config file, account, or service.

**Coding agents** can read [the skill](https://github.com/kixel-ai/swole/blob/main/skills/swole/SKILL.md) (`swole skill`) and the [agent workflow](https://github.com/kixel-ai/swole/blob/main/docs/agent-workflow.md).

## See it

Both versions of the [Quickstart](#quickstart) benchmark find 256 errors in a 4 KiB log.
One small edit more than doubles the instruction count.

```diff
-    log.lines().filter(|line| line.eq_ignore_ascii_case(target)).count()
+    log.lines().filter(|line| line.to_ascii_lowercase() == target).count()
```

`swole sim HEAD` compares the working tree with the last commit. In this run on x86_64 Linux,
SwoleSim v7 counted from entry to `errors` through its return. Here are the key rows.

| benchmark | measure | base | head | change |
|---|---|---:|---:|---:|
| benches/log.rs::errors | instructions | 108029 | 225019 | +108.29% |
| benches/log.rs::errors | estimated cycles | 138959 | 248649 | +78.94% |
| benches/log.rs::errors | alloc_count | 0 allocations | 768 allocations | +768 |
| benches/log.rs::errors | alloc_bytes | 0 bytes | 3328 bytes | +3328 |
| benches/log.rs::errors | instructions/byte | 26.374 instructions/byte | 54.936 instructions/byte | +108.29% |

| benchmark | site | base | head | change (of benchmark) |
|---|---|---:|---:|---:|
| benches/log.rs::errors | `log::errors` → `__rustc::__rust_alloc` (not in base) | 0 | 768 | +768 |

`to_ascii_lowercase()` creates a new string for every line, even the 512 that don't match.
`swole inspect errors HEAD` shows the extra work down to the jump to `malloc`.

```console
$ swole inspect errors HEAD
benches/log.rs::errors: 138,959 → 248,649 (+78.9%) cycles, 108,029 → 225,019 (+108.3%) instructions, simulated by one run under SwoleSim
…
__rustc::__rdl_alloc (93 code bytes, new):

 address   executed     cycles  instruction  (source)
   …
   47154        768        768  mov %rdx,%rdi  (library/std/src/sys/alloc/unix.rs:14)
   47157        768        898  jmpq *malloc(%rip)  (library/std/src/sys/alloc/unix.rs:14)
…
```

## Quickstart

Install the prebuilt runner with [cargo-binstall](https://github.com/cargo-bins/cargo-binstall).

```bash
cargo binstall cargo-swole
```

Or build it with `cargo install --locked cargo-swole`. For Nix, run `nix run github:kixel-ai/swole --`
in place of the `swole` command and append `--git https://github.com/kixel-ai/swole` to
`cargo add` below to get the [matching harness](https://github.com/kixel-ai/swole/blob/main/docs/reference.md#wire-protocol).

In the crate you want to benchmark, add the harness and declare a benchmark target.

```bash
cargo add --dev swole
```

```toml
# Cargo.toml
[[bench]]
name = "log"
harness = false
```

```rust
// benches/log.rs
use std::hint::black_box; // also re-exported as swole::black_box
use swole::bench;

const LEVELS: &str = "INFO\nwarn\nError\n";
const REPEATS: usize = 256;

fn make_log() -> String {
    LEVELS.repeat(REPEATS)
}

#[bench(setup = make_log, bytes = LEVELS.len() * REPEATS)]
fn errors(log: &str) -> usize {
    let target = black_box("error");
    log.lines().filter(|line| line.eq_ignore_ascii_case(target)).count()
}

fn main() {
    swole::main();
}
```

`setup` builds the log once outside the measurement. `bytes` tells swole how much each call
processes so it can report instructions per byte in `sim` and bytes per second in `bench`.

For [custom measurements](https://github.com/kixel-ai/swole/blob/main/crates/swole/README.md#recorded-counts), use `swole::Counter`
with `.add(n)` for totals or `swole::Peak` with `.record(n)` for maxima. Keep each name's
unit and aggregation consistent across the suite and across revisions of a benchmark.

| Platform | First run | Compare an edit with the last commit |
|---|---|---|
| x86_64 or aarch64 Linux (glibc) | `swole sim` | `swole sim HEAD` |
| macOS, x86_64 Windows (MSVC) | `swole bench` | `swole bench HEAD` |

To reproduce [the comparison above](#see-it), commit the benchmark and manifest first,
then apply the one-line edit. You can also run `swole bench` on Linux to check timing and hardware counters where the host exposes a PMU.

## Commands

| command | what it does | where |
|---|---|---|
| `swole sim [<base>]` | exact simulated instruction and cycle counts, for merge gates | x86_64 or aarch64 Linux with glibc |
| `swole bench [<base>]` | paired wall-clock timing, with basic hardware counters on x86_64 or aarch64 Linux with glibc when available, for releases | Linux, macOS, Windows |
| `swole inspect <bench> [<base>]` | hot functions, source lines, and annotated disassembly | x86_64 or aarch64 Linux with glibc |
| `swole inspect --native <bench>` | the same from Intel PEBS or AMD IBS samples on real hardware, for code `sim` cannot run, such as AMX | x86_64 Linux, `perf_event_paranoid` ≤ 0 or `CAP_PERFMON` |
| `swole list` | sorted benchmark names, one per line | Linux, macOS, Windows |
| `swole doctor` | what this host lets swole measure, and how to grant the rest | Linux, macOS, Windows |
| `swole skill` | the [agent skill](https://github.com/kixel-ai/swole/blob/main/skills/swole/SKILL.md), which teaches a coding agent all of this | Linux, macOS, Windows |

Use `--json` with `sim`, `bench`, `inspect`, `list`, or `doctor` to pipe a [JSON document](https://github.com/kixel-ai/swole/blob/main/docs/reference.md#output) directly to tools like `jq`.
`sim` and `bench` count heap allocations on x86_64 and aarch64 Linux with glibc, and `bench` on macOS too. Both write `--report` JSON and `--out` metrics (with a base, `bench` alone takes `--out`).

## Compared

| | swole | Criterion | Divan | CodSpeed | Gungraun (iai-callgrind) | cargo-flamegraph |
|---|:-:|:-:|:-:|:-:|:-:|:-:|
| Deterministic CPU simulation | ✅ | ❌ | ❌ | ✅ | ✅ | ❌ |
| Wall-clock timing | ✅ paired | ✅ | ✅ | ✅ | ❌ | ❌ |
| Compare a commit locally in one command | ✅ | ❌ | ❌ | ❌ | ❌ | ❌ |
| Likely cause of a regression | ✅ local | ❌ | ❌ | ✅ hosted agent | ❌ | ❌ |
| Hot functions | ✅ | ❌ | ❌ | ✅ flamegraphs | ✅ Callgrind profiles | ✅ flamegraphs |
| Built-in heap allocations + allocation sites | ✅ [`sim`](https://github.com/kixel-ai/swole/blob/main/docs/reference.md#sites) | ❌ | [Totals, no sites](https://docs.rs/divan/latest/divan/struct.AllocProfiler.html) | ✅ [memory flamegraphs](https://codspeed.io/docs/instruments/memory) | [Valgrind DHAT](https://valgrind.org/docs/manual/dh-manual.html) | ❌ |
| Assembly diff against a base | ✅ | ❌ | ❌ | ❌ | ❌ | ❌ |
| Full reports without an external service | ✅ | ✅ | ✅ | ❌ | ✅ | ✅ |

## Learn more

- [Agent workflow](https://github.com/kixel-ai/swole/blob/main/docs/agent-workflow.md): how to give the skill to your agent, and why its loop runs in that order.
- [Reference](https://github.com/kixel-ai/swole/blob/main/docs/reference.md): everything swole measures, guarantees, and writes.
- [Harness](https://github.com/kixel-ai/swole/blob/main/crates/swole/README.md): writing benchmarks with `#[bench]`.

## License

MIT or Apache-2.0, at your option.
