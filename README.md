# swole

**Rust benchmarks your coding agent can trust.**

[![crates.io](https://img.shields.io/crates/v/cargo-swole.svg)](https://crates.io/crates/cargo-swole)
[![docs.rs](https://img.shields.io/docsrs/swole)](https://docs.rs/swole)
[![license](https://img.shields.io/crates/l/cargo-swole.svg)](#license)

swole measures plain `#[bench]` functions two ways from one build, compares any commit with
your working tree, and says *why* a benchmark got slower, in output an agent can act on.

- 🎯 **Deterministic.** `sim` counts instructions and simulated cycles under SwoleSim, swole's own x86_64 translator: the same
  count on every x86_64 Linux host that shares a fingerprint, so even a tiny change is real.
  A benchmark other threads ran beside is sampled instead, marked `~` with its spread.
- 🔬 **Real silicon.** `bench` times the working tree paired with a base commit, beside the
  basic hardware counters the host allows.
- 🧭 **Explains itself.** A regression names its likely cause and the functions and allocation
  sites behind it, and `inspect` diffs the hot assembly, or samples it on real hardware with `--native`.
- 🧩 **Zero config, zero SaaS.** No config file, no account, no service: one binary, local or
  in CI.

**Coding agents:** run `swole skill`, or install it with `npx skills add kixel-ai/swole --skill swole`.

## See it

A change made `fields` allocate a `String` per field and `checksum` walk its table with a
stride. One command finds both, against `main`:

```console
$ swole sim main
| benchmark | base | head | change | likely cause |
|---|---:|---:|---:|---|
| benches/parse.rs::checksum | 77871 | 86064 | +10.52%, cycles +414.05% | memory-bound (LL MPKI 13.330 → 95.348) |
| benches/parse.rs::fields[256] | 43637 | 140574 | +222.14%, cycles +157.55% |  |
| benches/parse.rs::fields[16] | 3707 | 6046 | +63.10%, cycles +28.22% |  |
…
Sites behind each allocation change, …

| benchmark | site | base | head | change (of benchmark) |
|---|---|---:|---:|---:|
| benches/parse.rs::fields[256] | `demo::fields` → `Map<Split<char>, to_owned>::next` (not in base) | 0 | 256 | +256 (+3657.14%) |
| benches/parse.rs::fields[16] | `demo::fields` → `Map<Split<char>, to_owned>::next` (not in base) | 0 | 16 | +16 (+533.33%) |
```

Then down to the line and the instruction:

```console
$ swole inspect checksum main
benches/parse.rs::checksum: 192,391 → 988,984 (+414.0%) cycles, 77,871 → 86,064 (+10.5%) instructions, simulated by one run under SwoleSim

| function | cycles | instructions | code bytes |
|---|---:|---:|---:|
| demo::checksum | 191,280 → 987,763 (+416.4%) | 77,840 → 86,033 (+10.5%) | 213 → 215 (+0.9%) |

| line | source | cycles | instructions |
|---|---|---:|---:|
| library/core/src/iter/traits/accum.rs:55 | `\|a, b\| a + b,` | 120,942 → 909,312 (+651.9%) | 8,192 → 8,192 (+0.0%) |
| src/lib.rs:12 | `(0..n).map(\|i\| table[i * STRIDE % table.len()]).sum()` | 0 → 61,761 | 0 → 61,441 |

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
`nix run github:kixel-ai/swole --`. Keep the runner and harness on one wire protocol (the runner names the side to upgrade on a mismatch).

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
swole sim -p my-crate --bench parse   # only these, by Cargo's own flags
```

## Commands

| command | what it does | where |
|---|---|---|
| `swole sim [<base>]` | exact simulated instruction and cycle counts, for merge gates | x86_64 Linux |
| `swole bench [<base>]` | paired wall-clock timing, with basic hardware counters on x86_64 Linux, for releases | Linux, macOS, Windows |
| `swole inspect <bench> [<base>]` | hot functions, source lines, and annotated disassembly | x86_64 Linux |
| `swole inspect --native <bench>` | the same from Intel PEBS or AMD IBS samples on real hardware, for code `sim` cannot run, such as AVX-512 | x86_64 Linux, `perf_event_paranoid` ≤ 0 or `CAP_PERFMON` |
| `swole list` | sorted benchmark names, one per line | Linux, macOS, Windows |
| `swole doctor` | what this host lets swole measure, and how to grant the rest | Linux, macOS, Windows |
| `swole skill` | the [agent skill](https://github.com/kixel-ai/swole/blob/main/skills/swole/SKILL.md), which teaches a coding agent all of this | Linux, macOS, Windows |

Use `--json` with `sim`, `bench`, `inspect`, `list`, or `doctor` to pipe a [JSON document](docs/reference.md#output) directly to tools like `jq`.
`sim` and `bench` also count heap allocations (where swole has an interposer: not on Windows or aarch64 Linux) and write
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

- [Agent workflow](https://github.com/kixel-ai/swole/blob/main/docs/agent-workflow.md): how to give the skill to your agent, and why its loop runs in that order.
- [Reference](https://github.com/kixel-ai/swole/blob/main/docs/reference.md): everything swole measures, guarantees, and writes.
- [Harness](https://github.com/kixel-ai/swole/blob/main/crates/swole/README.md): writing benchmarks with `#[bench]`.

## License

MIT or Apache-2.0, at your option.
