# SwoleSim cycle-model spike, over the real trace

Throwaway code behind `docs/sim-cycle-model.md` on `main`. The model is `crates/swolesim/src/core.rs`,
described at translation in `jit.rs` and scheduled block by block from `Sim::process` in `sim.rs`.
`swole sim --report` gains `microarch cycles` beside the unchanged `estimated cycles`.

Recompute every table from the archived reports, without building anything:

```sh
mkdir -p /tmp/r577 && tar -xJf spikes/swolesim-cycle-model/reports.tar.xz -C /tmp/r577
cd spikes/swolesim-cycle-model
python3 correlate.py -q /tmp/r577/{syn,moq,rind}-{fedora,desktop}-{c2,v2w1,v2w8,v2n}
python3 pairs.py /tmp/r577/rind-{fedora,desktop}-{c2,v2w1,v2w8,v2n}
python3 diffs.py -v
python3 repeat.py
```

`c2`, `c2b`, `c2c`: cold, as `sim` runs today. `v2w1`, `v2w8`: one or eight uncounted calls replayed
through the model first. `v2n`: `v2w1` on the narrow core. `base`: `main` at `eedf55b4`.
In the scripts `kc` is `estimated cycles` and `cy` the prototype.

Measure again: `cargo build --release -p cargo-swole` in `nix develop` is the cold build,
`SWOLE_SPIKE_MODEL=warm` the warm one (`SWOLE_SPIKE_WARM` calls at run time), and
`SWOLE_SPIKE_CORE=narrow` the narrow core. The host scripts expect them at `/tmp/r577/v2-*`, this checkout at
`~/work/swole/.worktrees/pr-577-spike`, and scratch worktrees of moq `0566ebeb35` and rind `d37c9fcb33` at
`~/work/<repo>/.worktrees/swole-577`, whose harness `override.sh` points here. Copy `sel-*.txt` to `/tmp/r577` first.
