# SwoleSim cycle-model spike prototype

This tag contains the throwaway prototype used for the 2026-12-30 cycle-model spike.
`model.py` is a deterministic fixed-parameter out-of-order reference core. It consumes the
compact uop descriptors emitted by the temporary `swolesim` block metadata patch. The model
has a four-uop issue width, two ALU ports, separate vector, load, and divide ports, and
register-ready timestamps for RAW dependencies. Port selection and uop order are stable by
decoded instruction order.

The temporary Rust patch adds instruction metadata at translation time with `iced-x86`
`InstructionInfo`. It classifies ALU, load, store, branch, vector, multiply, divide, and
crypto instructions and records source and destination registers. The trace walker invokes
the model once per executed block. Existing I1/D1/LL and branch penalties remain additive so
the prototype can be compared directly with the current KCachegrind formula.

This is an evaluation artifact. It does not change `EVENTS`, `BACKEND`, the report schema, or
the production `Sim`. The model intentionally omits a full ROB, speculative branch window,
store-to-load forwarding, prefetchers, SMT, DVFS, and host-specific cache geometry.

Run the synthetic model with

```sh
python3 spikes/swolesim-cycle-model/model.py
```

The benchmark source in `crates/swole/benches/cycle_spike.rs` supplies dependency-chain,
independent-ILP, divide, pointer-chase, and AVX2 kernels for `swole bench` and `swole sim`.
