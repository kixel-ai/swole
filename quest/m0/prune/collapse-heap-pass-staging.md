# [S] Collapse heap::Pass's staging knobs now that only bench runs a native heap pass

## Goal

`heap::Pass` takes one mode for its two launches, a `sim` Valgrind guest (padded) and a native `bench` pass (unpadded, from a staged copy of the executable), in place of its `padded`, `valgrind`, and `staged` fields, whose only combinations since [kixel-ai/swole#331](https://github.com/kixel-ai/swole/pull/331) are `(true, true, unused)` and `(false, false, used)`. `crates/cargo-swole/src/lib.rs`'s `sim` path stops building a `Staged` and threading it through `measure_jobs_with` and `run`, and `Staged` keeps only what `bench`'s native heap pass needs. That pass still launches a copy of the executable, so a concurrent relink of a shared target directory neither fails the exec with `ETXTBSY` nor swaps the binary measured, and a test proves it, replacing the deleted `quick_runs_a_copy_of_a_target_relinked_mid_run`.

## Plan

- Found by `/quest-review` of [kixel-ai/swole#331](https://github.com/kixel-ai/swole/pull/331) (reviewer recommendation): about 80 lines of `Staged`'s `Mutex<BTreeMap>` serve no parallel caller once `quick` is gone.
- Touches `bench.rs`'s heap pass, so land it after [windows-etw-and-injection](/quest/m0/prune/windows-etw-and-injection.md) or merge carefully.
