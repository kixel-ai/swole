# swole

**Rust benchmarks your coding agent can trust.**

[![crates.io](https://img.shields.io/crates/v/cargo-swole.svg)](https://crates.io/crates/cargo-swole)
[![docs.rs](https://img.shields.io/docsrs/swole)](https://docs.rs/swole)
[![license](https://img.shields.io/crates/l/cargo-swole.svg)](#license)

swole measures plain `#[bench]` functions three ways from one build, compares any commit with
your working tree, and says *why* a benchmark got slower, in output an agent can act on.

- 🎯 **Deterministic.** `sim` counts instructions and simulated cycles under Valgrind: the same
  count on every x86_64 Linux host that shares a fingerprint, so even a tiny change is real.
  A benchmark other threads ran beside is sampled instead, marked `~` with its spread.
- ⚡ **Fast.** `quick` counts natively with perf counters, 20 to 50 times faster, for the inner
  edit loop.
- 🔬 **Real silicon.** `bench` times the working tree paired with a base commit, beside every
  hardware counter the host allows.
- 🧭 **Explains itself.** A regression names its likely cause and the functions and allocation
  sites behind it, and `inspect` diffs the hot assembly, or samples it on real hardware with `--native`.
- 🧩 **Zero config, zero SaaS.** No config file, no account, no service: one binary, local or
  in CI.

## See it

A change made `fields` allocate a `String` per field and `checksum` walk its table with a
stride. One command finds both, against `main`:

```console
$ swole sim main
| benchmark | base | head | change | likely cause |
|---|---:|---:|---:|---|
| benches/parse.rs::fields[256] | 25534 | 137484 | +438.44%, cycles +242.18% |  |
| benches/parse.rs::checksum | 77865 | 86058 | +10.52%, cycles +413.24% | memory-bound (LL MPKI 13.369 → 95.366) |
| benches/parse.rs::fields[16] | 1355 | 5435 | +301.11%, cycles +206.48% |  |
…
Sites behind each allocation change, …

| benchmark | site | base | head | change (of benchmark) |
|---|---|---:|---:|---:|
| benches/parse.rs::fields[256] | `demo::fields` → `Map<Split<char>, to_owned>::next` (not in base) | 0 | 256 | +256 (+5120.00%) |
| benches/parse.rs::fields[256] | `demo::fields` → `RawVecInner::reserve::do_reserve_and_handle` | 4 | 6 | +2 (+40.00%) |
```

Then down to the line and the instruction:

```console
$ swole inspect checksum main
benches/parse.rs::checksum: 192,725 → 989,138 (+413.2%) cycles, 77,865 → 86,058 (+10.5%) instructions, simulated by one run under Valgrind

| function | cycles | instructions | code bytes |
|---|---:|---:|---:|
| demo::checksum | 191,240 → 987,763 (+416.5%) | 77,840 → 86,033 (+10.5%) | 213 → 215 (+0.9%) |

| line | source | cycles | instructions |
|---|---|---:|---:|
| library/core/src/iter/traits/accum.rs:55 | `\|a, b\| a + b,` | 120,942 → 909,312 (+651.9%) | 8,192 → 8,192 (+0.0%) |
| src/lib.rs:9 | `(0..n).map(\|i\| table[i * STRIDE % table.len()]).sum()` | 0 → 61,761 | 0 → 61,441 |

+ mov    $0x407,%r9d  ; 1 cycles, library/core/src/iter/range.rs:900
+ add    $0x80e,%r9  ; 4,096 cycles, library/core/src/iter/range.rs:900
…
```

Real output, trimmed: `…` marks cut rows, and long symbols are shortened.

## Quickstart

```bash
cargo install --locked cargo-swole   # the runner, as `swole` and `cargo swole`
cargo add --dev swole                # the harness, in the crate with benchmarks
```

Or `cargo binstall cargo-swole`, or skip installing the runner and replace `swole` below with
`nix run github:kixel-ai/swole --`. Keep the runner and harness on one release; outside Nix, `sim` and `inspect` need Valgrind 3.20+ and `objdump` on `PATH` (`inspect --native` needs only `objdump`).

```toml
# Cargo.toml
[[bench]]
name = "example"
harness = false
```

```rust
// benches/example.rs
use swole::bench;

#[bench(args = [1, 300, 70000])]
fn encode(n: u64) -> [u8; 8] {
	n.to_le_bytes()
}

fn main() {
	swole::main();
}
```

```bash
swole sim           # count every benchmark in the working tree
swole sim main      # once main has them: each one's change from main
```

## Commands

| command | what it does | where |
|---|---|---|
| `swole quick [<base>]` | native instruction counts, judged against learned noise floors | Linux with perf counters |
| `swole sim [<base>]` | exact Valgrind instruction and simulated cycle counts, for merge gates | x86_64 Linux |
| `swole bench [<base>]` | paired wall-clock timing with every hardware counter the host allows (none on Windows), for releases | Linux, macOS, Windows |
| `swole inspect <bench> [<base>]` | hot functions, source lines, and annotated disassembly | x86_64 Linux |
| `swole inspect --native <bench>` | the same from Intel PEBS or AMD IBS samples on real hardware, for code Valgrind cannot run, such as AVX-512 | x86_64 Linux, `perf_event_paranoid` ≤ 0 or `CAP_PERFMON` |
| `swole test` | the workspace's tests in parallel, sandboxed batches on a deterministic clock, caching passes | Linux, macOS |
| `swole check` | builds and lints the tests as `swole test` does, running none | Linux, macOS, Windows |
| `swole doctor` | what this host lets swole measure and test, and how to grant the rest | anywhere |

`quick`, `sim`, and `bench` also count heap allocations (where swole has an interposer: not on Windows or aarch64 Linux) and write
`--report` JSON and `--out` metrics (with a base, `bench` alone takes `--out`).

## Compared

| | swole | Criterion | CodSpeed | gungraun (iai-callgrind) | cargo-flamegraph |
|---|:-:|:-:|:-:|:-:|:-:|
| Deterministic CPU simulation | ✅ | ❌ | ✅ | ✅ | ❌ |
| Wall-clock timing | ✅ paired | ✅ | ✅ | ❌ | ❌ |
| Compare a commit locally, in one command | ✅ | ❌ | ❌ | ❌ | ❌ |
| Likely cause of a regression | ✅ local, in each compare | ❌ | ✅ hosted AI agent, on request | ❌ | ❌ |
| Hot functions | ✅ | ❌ | ✅ flamegraphs | ✅ Callgrind profiles | ✅ flamegraphs |
| Assembly diff against a base | ✅ | ❌ | ❌ | ❌ | ❌ |
| No external service | ✅ | ✅ | ❌ | ✅ | ✅ |

## Learn more

- [Agent workflow](https://github.com/kixel-ai/swole/blob/main/docs/agent-workflow.md): the optimization loop to paste into your `AGENTS.md`.
- [Reference](https://github.com/kixel-ai/swole/blob/main/docs/reference.md): everything swole measures, guarantees, and writes.
- [Harness](https://github.com/kixel-ai/swole/blob/main/crates/swole/README.md): writing benchmarks with `#[bench]`.

## License

MIT or Apache-2.0, at your option.
