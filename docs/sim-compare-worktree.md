# Can `swole sim <base>` keep the base warm?

**No-go. Keep [both builds in one directory](reference.md#compare).** A warm base saved
1.02 s on MoQ and 1.56 s on Rind on the second edit in these trials. The first
un-cached rebuild of the selected MoQ crate took 2m 07s, and the corresponding
Rind rebuild took about 5.4 s. Those two samples are not part of the medians below,
but a single-directory run repeats that rebuild after later edits when no compiler
cache can serve it. But two paths
of the same length still let a build script turn an unchanged source tree into an
apparent regression. The [prototype](https://github.com/kixel-ai/swole/tree/90614978740377294e258d5eb676b96addc28968)
uses `Checkout::new` and `Checkout::select` as `bench` does, keeping the base locked
and building the live head in `.`. It changes no resolver heuristics.

## Edit turnaround

Seconds per complete `sim HEAD` comparison, median (range) of five alternating
pairs on a shared Ryzen 9 9950X running x86_64 Fedora. The ratio divides the two
medians. The first MoQ edit has overlapping ranges and is inconclusive.

| Library edit | One directory | Warm base | Ratio |
|---|---:|---:|---:|
| MoQ first | 4.11 (3.75–4.47) | 3.68 (3.53–4.23) | 1.12× |
| MoQ second | 4.62 (4.31–5.71) | 3.60 (3.54–4.15) | 1.28× |
| Rind first | 2.44 (2.40–4.35) | 1.62 (1.52–2.25) | 1.51× |
| Rind second | 3.10 (3.03–5.31) | 1.54 (1.49–1.68) | 2.01× |

Each sequence started with a clean comparison, then appended a comment to
`rs/moq-net/src/coding/varint.rs` or `rind/src/lib.rs`, then appended a second comment
to the same file. Each layout kept its own compare cache and target directories.
We primed both sequences once before timing, then repeated the same edits, reversing
order each round. The warm-up included compiler cache misses for the first layout
that the other could reuse. The uncached samples above are direct observations,
while the table cannot measure a cold speedup. All timed edits hit
mbx 2.6.0. These results describe repeated builds with cached compiler actions.
A new edit still pays for compilation and linking on the head.

On edit one, neither layout recompiled the base. On edit two, switching back from
the previous snapshot made Cargo rebuild the base every time in the single worktree.
The logs show two mbx hits for MoQ and five for Rind on that side, versus no base
compilations with separate checkouts. Cargo's median base build went from 0.37 to
0.17 s and 0.34 to 0.08 s respectively. Head builds were 0.33 s in both MoQ
layouts and 0.35 vs 0.34 s in Rind. The end-to-end reductions of 22% and 50%
include work outside the build, such as snapshotting, checking out the head and
running both sets of benchmarks. The base build alone explains only part of each gap.

## Cross-directory controls

For each full target below, the prototype compared a clean checkout with the
same commit in a base path 39 bytes longer. We used separate empty targets
and the Nix toolchain's Cargo directly, bypassing mbx so one checkout could
not supply the other's executable. Both binaries in each pair had identical
SHA-256 digests. Two comparisons per target produced byte-identical JSON on
fingerprint `x86_64-92ee26aec2cf`.

| Target | Exact rows | Sampled rows | Allocation site entries per side | Rows with differences |
|---|---:|---:|---:|---:|
| `swole` fixture | 20 | 3 | 7 | 0 |
| `moq-net` varint | 24 | 0 | 40 | 0 |
| `rind-bench` sha2 | 148 | 0 | 2 | 0 |

We compared the complete `base` and `head` measure maps for every benchmark,
including all 13 events, estimated cycles and heap measures, and the complete
`alloc_sites` arrays. No rows were skipped. The three threaded fixture rows
matched including their spreads and remain sampled. These results cover the named
targets only. The [earlier backend study](sim-backends.md#repeatability) used
different workloads and harnesses.

## Where the paths still leak

The prototype’s `spike/sim-warm-worktree/paths.sh` creates a temporary Git checkout
with the six probes. A single-package probe copies each path into a new `String`
in a `#[bench]`. Runtime values are obtained in setup. A build script also
emits its working directory via `cargo:rustc-env`. With the same source on both
sides, the stock comparison matches on all six probes. With the prototype, the
base root is 135 bytes long and the head root 96. All six change under the same
fingerprint. Counts below run from base to head.

| Path source | Instructions | Bytes allocated |
|---|---:|---:|
| `env!("CARGO_MANIFEST_DIR")` | 102 → 75 | 135 → 96 |
| `env!("OUT_DIR")` | 102 → 102 | 183 → 144 |
| Literal emitted by `build.rs` | 102 → 75 | 135 → 96 |
| `std::env::current_dir()` in setup | 113 → 105 | 135 → 96 |
| Runtime `CARGO_MANIFEST_DIR` in setup | 113 → 105 | 135 → 96 |
| Directory name tested by `build.rs` | 91 → 86 | 64 → 8 |

- **Pinning the runtime variable** to `/workspace` in the launch command made
  the runtime copy agree at 10 bytes. The other five still differed. Setup's
  `getcwd` returns the real path even when the report normalizes it to
  `getcwd 0 .`. Virtualizing this syscall would still leave compile-time inputs.
  The pin only tested copying a string, not opening a fixture through that path.
- **Matching root lengths** at 96 bytes made all five string copies agree.
  Lengthening only the head's `--target-dir` by 39 bytes then changed the
  `OUT_DIR` copy from 144 to 183 bytes. In that binary even the manifest
  copy gained two I1 misses (8 to 10) with unchanged instructions and bytes.
  The [executable and loader aliases](reference.md#paths-and-the-environment)
  cannot stabilize layout inside a rebuilt binary.
- **Scanning for literal roots** misses the sixth probe. In a separate target,
  `build.rs` exported whether its directory ended in the component `probe`.
  The checkout did and Git's cached `probe-<hash>` did not. The benchmark
  returned a zeroed vector of length 8 if true or 64 otherwise. Neither executable
  contained its absolute root. Even with equal lengths the same source appeared
  to regress from 2,351 to 2,406 estimated cycles. No guest syscall can undo
  a decision made by the host build script.

The single worktree kept the source and target paths identical in these controls.
The warm-base timing prototype also omits the stock comparison's start-of-run snapshot, so the timing ratios are an upper bound for a real
implementation that must preserve that snapshot and its ignored-file rules.
Reconsider separate directories only with a common path visible to both builds
and both runs, including build scripts and fixture access. A live head would
also need to preserve comparison's start-of-run snapshot and ignored-file rules.

## Reproduce

Fetch the prototype by commit from a swole clone. The original
`spike/sim-warm-worktree` tag at `bbb01445` lacks the runner changes
and reproduction scripts.

```sh
git fetch --no-tags origin 90614978740377294e258d5eb676b96addc28968
git worktree add --detach .worktrees/swole-warm 90614978740377294e258d5eb676b96addc28968
```

Build the [stock runner](https://github.com/kixel-ai/swole/commit/4feb2a142ec23641204afff869b2ab6cfa38be01)
and the prototype in separate checkouts with
`cargo build --locked --release --bin swole`. In scratch copies of [MoQ](https://github.com/moq-dev/moq/commit/8e6a77294ba23be17664392b95ca9566d6204759)
and [Rind](https://github.com/kixel-ai/rind/commit/27bc3d0ce5063344cece2753670a0ae78a2d794e),
pin the workspace's `swole` dependency to that stock revision and commit the
manifest and updated lockfile locally before comparing. Both originally pinned
protocol 2 and the runner requires 3.

Run inside each checkout's Nix shell (Rust 1.98.1), under `quest gate`. Set
`XDG_CACHE_HOME` outside the checkout for each layout. Time the command inside
the gate and shell, from invocation through report output. The timed runs checked
12 MoQ rows and 6 Rind rows per side, with no failures, skips or differences in
measures or allocation sites. For the path audit omit the filters and `--jobs 1`.

To reproduce the deciding synthetic probe, run
`spike/sim-warm-worktree/paths.sh STOCK WARM TMP` from the prototype checkout’s
Nix shell, using absolute paths for the two runners and a new scratch directory
`TMP`. The script creates and commits the temporary Git checkout,
runs `sim HEAD` for the stock and prototype runners,
and writes `stock.json`, `long.json`, `equal.json`, `target.json`, and `pin.json`
under `TMP`. Apply `spike/sim-warm-worktree/pin-runner.diff` to the prototype
checkout and rebuild the warm runner before running the script if you want
the `pin.json` runtime-variable control. Without that patch, `pin.json` repeats the
unpinned warm run. `spike/sim-warm-worktree/trials.py` is the alternating edit
driver used for the turnaround table.

```sh
swole sim HEAD -p moq-net --bench varint --features _fuzz --filter encode --jobs 1 --json -- --locked
swole sim HEAD -p rind-bench --bench sha2 --filter sha256::rind --jobs 1 --json -- --locked
swole sim HEAD -p swole --bench fixture --json -- --locked
```
