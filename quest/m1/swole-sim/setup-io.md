# [M] SwoleSim lets setup write files and make sockets

## Goal

SwoleSim counts a benchmark whose setup, or whose code after the meter stops, writes a file or creates a socket, and one whose measured call creates a socket it reads nothing from, as Valgrind did, instead of failing the run:

- `unsupported writable guest open of ... (0x80241)`: swole's own `allocs` fixture writes each body's counts once the meter stops (`counts_allocations_as_a_global_allocator_does`), as a setup writing a temporary fixture would.
- `unsupported syscall 41` (`socket`): `counts_setup_allocations_and_fails_an_untrusted_allocation_pass`'s `socketed` benchmark makes a `UnixDatagram` in its measured call.
- `unsupported syscall 203` (`sched_setaffinity`): `rind`'s `rustls` threaded handshake rows pin their threads (rind's bench workflow does not count them today).

All found by cutover parity ([kixel-ai/swole#343](https://github.com/kixel-ai/swole/pull/343)).

## Plan

- Outside a measured call, pass a writable `open`/`openat`, `write`/`pwrite64`/`writev` to its descriptor, `ftruncate`, `unlink`, `mkdir`, and `rename` to the host, recording each as a setup input as a read is; inside one, fail loudly as a read of the host does.
- `socket`, `bind`, and `connect` on `AF_UNIX` pass to the host outside a measured call and, inside one, only `socket` and `close` do, so `socketed` counts; a read or write on a host socket inside a measured call fails loudly.
- `sched_setaffinity` on a guest thread naming one CPU succeeds and changes nothing, since SwoleSim runs one guest thread at a time on one presented CPU; a mask naming more fails the run, as the preload refuses it under Valgrind ([docs/reference.md](/docs/reference.md)).

## Hosts

- linux - x86_64 Linux syscalls

## Related

- [Switch swole sim default to SwoleSim](/quest/m1/swole-sim/cutover.md) - blocked by this
