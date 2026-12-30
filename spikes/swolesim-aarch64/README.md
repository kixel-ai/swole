# Same-ISA AArch64 translator spike

This directory is the throwaway prototype for
[`quest/m3/swolesim-aarch64-spike.md`](../../quest/m3/swolesim-aarch64-spike.md). It is
archived at the `spike/swolesim-aarch64` tag and is intentionally removed from the
production branch. The prototype is a measured feasibility probe, not a supported
runner or a replacement for `crates/swolesim`.

It copies two AArch64 functions into a fixed RX code cache, rewrites the PC-relative
branches in those functions, and inserts a flag-free instruction counter using `x16`.
The assembly kernels do not use `x16`; the translator rejects a block that does. The
wrapper records the counter after the translated function returns and compares its
result with a direct native call.

Build and run on an AArch64 GNU/Linux host:

```sh
cc -O3 -fno-pie -no-pie prototype.c kernel.S wrapper.S -o prototype
./prototype
```

The executable validates its own ELF class, endianness, and `EM_AARCH64` machine
number. It does not load a second ELF, emulate syscalls, or claim production support.
Those boundaries are recorded in `docs/sim-aarch64.md`.
