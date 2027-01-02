# [M] Rewrite swole test, swole check, sandbox, and mbx-cache client in native Rattle

## Goal

Move the remaining Linux/Unix OS-facing `swole test` and `swole check` subsystems (`crates/cargo-swole/src/{check.rs, test.rs, test/process.rs, test/preload.rs, test/sandbox.rs, test/cache.rs, test/packages.rs, mbx.rs}`) into `rattle/swole_cli` — replacing the `landlock`, `ureq`, `memchr`, `memmap2`, and `mbx-cache-protocol` Rust crate dependencies with native Rattle `std::os::linux` Landlock/namespace calls and a minimal proven plain HTTP/1.1 loopback cache client.

Non-goals: growing `swole test` or `swole check` beyond their shipped behavior (per [VISION.md](/VISION.md)); adding TLS to the loopback `mbx-cache` client; changing cache-key hashes, sandbox isolation guarantees, or `--json`/stdout formatting.

## Plan

1. **Linux sandbox & process runner in `rattle/swole_cli`:**
   - Port `test/sandbox.rs` using Rattle `std::os::linux` `landlock_*` (already in `linux.rt`) plus `unshare`, `mount`, `mount_setattr`, `ioctl(SIOCGIFFLAGS/SIOCSIFFLAGS)`, `prctl(PR_SET_SECUREBITS)`, and `close_range_cloexec` ([kixel-ai/rattle#242](https://github.com/kixel-ai/rattle/issues/242)), eliminating the `landlock` Rust crate.
   - Port `test/process.rs`, `test/preload.rs`, `test.rs`, and `check.rs` composing `rattle/swole_planner` (`libtest` stream parser, cache-key classification, depinfo/target planning), `rattle/swole_protocol` (JSON parser for `mbx-cache` replies), and the Rattle-backed `test-preload.so` / `test-interpose.dylib` from [rattle-preload-cdylibs](/quest/m4/rattle-preload-cdylibs.md).
2. **Loopback `mbx-cache` HTTP/1.1 client in Rattle:**
   - Implement the minimal plain HTTP/1.1 over `127.0.0.1` TCP client + `mbx` cache protocol framing (`mbx.rs`, `test/cache.rs` I/O) directly over Rattle `std::net::TcpStream`, deleting `ureq`, `mbx-cache-protocol`, `memchr`, and `memmap2`.
3. **Verify:**
   - Run `tests/integration/{test,check}.rs` (including namespace/Landlock isolation, `io_uring` cache-probe, `test-preload` RNG/clock/timeout/sorted-`readdir`, and `mbx-cache` round-trip tests) against the native Rattle `swole` binary on x86-64 and ARM64 Linux; pass `snek prove --check` and `nix develop --command quest gate just ci`.

## Hosts

- linux
- x86_64 - Linux namespace/Landlock sandbox and `swole test`/`check` integration suite
- aarch64 - ARM64 Linux `swole test`/`check` parity

## Waiting

- kixel-ai/rattle: Linux namespace/sandbox syscalls (`unshare`, `mount`, `mount_setattr`, `ioctl(SIOCSIFFLAGS)`) and `Command` extra-fd inheritance ([kixel-ai/rattle#242](https://github.com/kixel-ai/rattle/issues/242)) landed and pinned
- kixel-ai/snek: Linux hosted syscall table parity for `landlock_*`, `unshare`, `mount*`, and `close_range_cloexec` ([kixel-ai/snek#940](https://github.com/kixel-ai/snek/issues/940)) landed and pinned

## Required

- [rattle-native-cli-bench-sim-inspect](/quest/m4/rattle-native-cli-bench-sim-inspect.md) - establishes `rattle/swole_cli` binary and shared process/lifecycle plumbing
- [rattle-test-planner-and-cargo-logic](/quest/m4/rattle-test-planner-and-cargo-logic.md) - pure `libtest`, cache-key, and package planning core
- [rattle-preload-cdylibs](/quest/m4/rattle-preload-cdylibs.md) - Rattle-backed `test-preload.so` / `test-interpose.dylib`
