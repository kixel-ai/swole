# [M] Fingerprint the host paths a sim count's setup reads

## Goal

A `sim` count whose code path depends on what a host path holds or whether it exists, such as aws-lc enabling its snapshot-safety check when `/dev/sysgenid` exists, lands in its own series on a host where that path differs, instead of moving the count under the same fingerprint. Paths in the checkout, the Nix store, and the build's own output stay out, so series still match across hosts with the same dev shell.

## Plan

- The preload already records each path a counted process opened, stat'd, listed, or resolved, with the errno it found and a link's target (`crates/cargo-swole/trace.rs`, read by `crates/cargo-swole/src/inputs.rs`), and `--report` lists them as each benchmark's `files`. Only variables enter the per-benchmark `env` hash today; a measured call that reads a file already fails an exact run, so only setup and the uncounted first call can read one.
- Recommended: hash each host path's call, errno, and link target into the benchmark's `env` hash, not its contents, since contents such as `/proc/cpuinfo`'s clock speeds move run to run on one host. Leave out paths that describe the run rather than the host, such as the cgroup scope `std::thread::available_parallelism` reads `cpu.max` under (`/sys/fs/cgroup/.../quest-gate-<uuid>.scope`), and `/proc/<pid>`.
- Check with rind's bench shell, whose aws-lc stats `/dev/sysgenid`, that the hash is stable across desktop and nixos and that a host path a fixture benchmark stats in setup moves only its hash.

## Hosts

- linux - `sim` runs under Valgrind on Linux x86_64

## Related

- [Reuse verified local sim and quick results](/quest/m0/sim-result-reuse.md) - validates the same traced paths, with their contents, before reusing a result
