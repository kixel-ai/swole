# SwoleSim zygote experiment

Use this snapshot on x86_64 Linux for the trusted targets in the driver only. The experimental runner
assumes one binary and one set of build inputs per invocation. Do not install it. The stock code at
the root is the v5 control. The fork and phase probe live in fork.patch including the new spike.rs.
The three trace patches are independent, and v4.patch changes both ends of the wire for the fixture.
The rind patch adapts the iteration accessor and unregisters the two self-timed threaded benchmarks.

Run `python3 docs/sim-backends/zygote/summarize.py` for the archived data. The results directory
holds wall and batch times in ns, RSS in KiB and SHA-256 digests of canonical JSON. The fingerprint
column is a digest of the reported fingerprint. Each raw digest covers a whole first-round dump,
including the heap, stacks, functions and calls. The api digest covers all public benchmark rows.
For a subset the verifier joins per_case and raw by name. The initial codec.phase and rind.phase
are the smaller first pass. The phase table uses phases.jsonl. The four-job rustls run in dataset2
was interrupted, so parallel.jsonl supplies a separate complete six-pair run for that cell.
The threaded runs are samples and are intentionally excluded from the equality check.

Start from a clean checkout of this snapshot with a fresh .tmp. Set MOQ and RIND to checkouts
containing the commits in setup.sh (defaults under ~/work). The host used CPUs 4–11 via taskset.
Check affinity before changing the CPU lists in the drivers. From the checkout root run

```sh
quest gate nix develop --command nix shell nixpkgs#cmake nixpkgs#pkg-config nixpkgs#openssl.dev nixpkgs#perl --command bash -euc '
  export PATH="$(dirname "$(command -v rustc)"):$PATH"
  export PKG_CONFIG_PATH="$(nix eval --raw nixpkgs#openssl.dev.outPath)/lib/pkgconfig"
  bash docs/sim-backends/zygote/setup.sh
  bash docs/sim-backends/zygote/measure.sh
'
```

The scripts use a local path in the temporary downstream manifests, including for v5, and leave the
v4 fixture under .tmp/experiment. Archive and fresh results need only agree within each run under
identical launch inputs. Different hosts, toolchains and environment layouts can move series labels.
