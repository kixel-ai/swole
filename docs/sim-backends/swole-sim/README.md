# swole-sim (spike)

A throwaway prototype of a built-in x86_64-to-x86_64 dynamic binary translator that counts
swole's bracketed benchmarks without Valgrind. It runs one benchmark process the way `swole sim`
launches it, and for each Callgrind `DUMP_STATS_AT` request it writes one JSON line: the 13 events
`sim` reports, the call's heap allocations, and each function's costs. The measured verdict is in
[docs/sim-backends.md](../../sim-backends.md). This code is kept on the `spike/swole-sim` tag only.

```sh
cargo build --release
SWOLE_BENCH='crates/swole/benches/fixture.rs::sized[4000]' SWOLE_VERSION=0.1.3 \
  target/release/swole-sim --out counts.json -- target/release/deps/fixture-<hash>
target/release/swole-sim --dump-cpuid > host.cpuid   # the guest-visible CPUID
target/release/swole-sim --cpuid other.cpuid -- ...  # present another host's CPUID
```

`--instr-atstart` counts from the first instruction instead of the first `START_INSTRUMENTATION`,
and `SWOLESIM_STATS=1` prints dispatcher statistics to stderr when the guest exits.

## Layout

- `loader.rs`: maps the executable (PIE only) and `PT_INTERP` at fixed addresses, and builds the
  initial stack at a fixed pointer with `AT_RANDOM` pinned and no vDSO (`AT_SYSINFO_EHDR` absent).
- `mem.rs`: the guest's mappings. Every `mmap`, `mremap` and `brk` lands at a first-fit address in a
  fixed arena (file mappings within rel32 reach of the code cache, anonymous ones apart), and
  `/proc/self/maps` reads back only the guest's own mappings.
- `jit.rs`: copies each basic block into a code cache (two: uninstrumented and instrumented),
  re-encoding only RIP-relative instructions with `iced-x86`. Direct branches exit through stubs that
  the dispatcher links; `call` pushes the guest's own return address; `ret` and indirect branches go
  through a flag-free indirect branch lookup (negated tags, `lea` and `jrcxz`). Nothing translated
  touches the guest stack or flags: scratch state is at absolute addresses below 2 GiB. In the
  instrumented cache each block appends 8-byte trace entries (the block, each data address, each
  conditional outcome, each indirect target) and checks a flush budget with `jrcxz`.
- `state.rs`: the address map and the context switch (`xsave`/`xrstor`, `rdfsbase`/`wrfsbase`).
- `dispatch.rs`: translation and linking, pinned `cpuid` (host leaves without the core-specific
  ones, RDRAND and RDSEED hidden), `rdtsc` (a seeded counter, inline from a table), `rdrand`,
  syscalls (`getrandom`, clocks, pid, affinity, `rseq` refused, signals recorded but never installed,
  threads/fork/exec fail loud) and Callgrind's client requests.
- `sim.rs`: Cachegrind's LRU caches (I1 and D1 32 KiB 8-way, LL 8 MiB 16-way) and a gshare plus BTB
  branch model over the trace, with static per-block counts for Ir, Dr, Dw, Bc and Bi.
- `heap.rs`: libc's `malloc`, `calloc`, `realloc`, `free`, `posix_memalign` and `aligned_alloc`
  exit on entry and their returns miss the indirect branch lookup, so the dispatcher sees every
  argument and result without a second pass.
- `symbols.rs`: lazy ELF symbol lookup for the blocks a dump costs.

## Scripts

- `scripts/time.sh`: one benchmark process natively, under Nulgrind, under Callgrind as `sim` runs
  it, and under swole-sim, pinned to one CPU (needs `hyperfine` and `valgrind` on `PATH`).
- `scripts/xhost.sh`: every measured row with a fixed environment from binaries at the same paths,
  printing each dump's hash, for fresh-run, ASLR, and cross-host comparisons.

## Workloads

As measured on 2026-12-06, on an Intel Core Ultra 7 270K (Linux 7.0) and an AMD Ryzen 9 5900XT
(Linux 6.18), with swole's dev shell (Valgrind 3.27.1) and Rust 1.98.1.

- swole fixture: `cargo bench --no-run -p swole --bench fixture` in a swole checkout.
- moq `13e3ad8a2b`: `RUSTFLAGS=--cfg=codspeed cargo bench --no-run -p moq-json --bench codec
  --features bench`, run from `rs/moq-json` with `CODSPEED_CARGO_WORKSPACE_ROOT` set to the
  checkout and `CODSPEED_ISOLATED_BENCHMARK=rs/moq-json/benches/codec.rs::benches::<group>::<name>`.
  CodSpeed names a benchmark relative to the git root, so the checkout must be a git repository.
- rind `43d7717`: `nix develop --command bash -c 'unset AWS_LC_SYS_NO_JITTER_ENTROPY
  OPENSSL_ia32cap; cargo bench --no-run -p rind-bench --bench rustls'`, run from `rind-bench` with
  `SWOLE_BENCH=rind-bench/benches/rustls.rs::rustls_full_handshake_<row>`. Unsetting those two
  variables leaves aws-lc's jitter entropy and the host's `RDRAND` on, as outside `sim`.
- `bzip2 -9 -k -c -f` on 2 MB of input, from nixpkgs' `bzip2-1.0.8-bin`, with `--instr-atstart`.

`time.sh` takes the environment as `NAME=value` words before the program. For cross-host runs,
`xhost.sh` expects `<root>/xhost/bin/{swole-sim,fixture,codec,rustls-<hash>}` and the moq and rind
checkouts at `<root>/moq` and `<root>/rind`, at the same absolute `<root>` on both hosts, with the
Nix store paths the binaries name copied across (`nix copy --to ssh://<host>`).
`swole-sim --dump-cpuid` on one host and `--cpuid` on the other present one host's CPUID to both.
