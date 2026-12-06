# [S] Audit AMD bench hot-function table for cross-function stall misattribution

## Goal

Empirically measure whether `swole bench`'s default unweighted AMD IBS hot-function table (`crates/cargo-swole/src/profile.rs`) misattributes stalls across function boundaries on AMD Zen 5, and either relabel AMD shares honestly (or adopt raw IBS weighting if justified) or document the verified bound and remove the uncertainty in `README.md`. Non-goal: rewriting `bench` profiling without empirical evidence of cross-function error.

## Plan

Decided 2026-12-05 (maintainer, `/quest-import`): ✅ run a focused empirical audit of `swole bench`'s shipped AMD hot-function table (now on by default after [kixel-ai/swole#188](https://github.com/kixel-ai/swole/pull/188), currently labeling unweighted IBS dispatch samples as `"cycles"` at `profile.rs:292-419`) rather than leaving the `README.md:889` caveat unverified (rejected: closing without measuring).

Implementation guidance:

- Build a two-function ground-truth benchmark with distinct `#[inline(never)]` symbols (verify the call survives optimization in disassembly): a stalling caller (DRAM miss or dependent `div`) followed by a cheap callee, plus the reverse orientation and a low-latency control.
- Compare function shares across unweighted AMD IBS (`profile.rs` today), AMD IBS weighted by tag-to-complete latency (`IbsOpData`), wall-time/counter controls, and Intel PEBS as a cross-check, plus a few real `rind`/`moq` rows.
- If unweighted AMD IBS reliably misattributes stalls across functions, first relabel AMD `bench` hot-function shares accurately (e.g. dispatch samples rather than `"cycles"`), and bring any choice between relabeling vs switching `bench` to raw IBS weighting (sharing machinery with [AMD IBS inspect](/quest/m1/native-inspect/amd-ibs.md)) to the maintainer.
- If cross-function error is negligible on both synthetic and real rows, record the measured results in `docs/native-inspect.md` and update `README.md:889`.

## Hosts

- linux - requires an AMD Zen host with `ibs_op` perf sampling

## Closes

- [#196](https://github.com/kixel-ai/swole/issues/196)

## Related

- [Ship latency-weighted swole inspect --native on AMD IBS](/quest/m1/native-inspect/amd-ibs.md) - shares raw `IbsOpData` decoding if weighting is adopted
