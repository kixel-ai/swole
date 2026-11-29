# [S] Start a benchmark on more than one CPU while other runs lease the rest

## Goal

`swole bench` starts every benchmark on its spread, the reserved core plus every core no other swole run leases (`crates/cargo-swole/src/cores.rs` `Reservation::spread`), so a benchmark that checks at setup that it may use the host's CPUs can. While concurrent runs lease every other core, the spread is the reserved core alone, a single CPU where it has no SMT sibling. A benchmark sized to the host then fails at setup instead of being timed. The fixture's `handed` hit this in `cargo test --test bench` (`times_each_harness_benchmark`: `this process may use 1 CPU`) while other sessions' swole runs held the host's other cores, and passed on a rerun. The spread a benchmark starts on never shrinks to one CPU on a host that has more.

## Plan

Recommendations for the implementer:

- Reproduce deterministically by holding every other core's lease from the test (a lease is a lock file under the run's lease directory) before `swole bench` starts, rather than relying on host load.
- Prefer waiting, bounded by how long the leases' holders run, for at least one other core's lease before spawning a spread narrower than two CPUs, so a threaded benchmark never times beside another run. A spread over unleased CPUs only for setup is the alternative: it lets setup pass, but a threaded benchmark times on that spread, which would then share cores with another run's timing.
- Report a host whose run may use one CPU in all as the setup failure it is, since no wait helps there.

## Related

- [Host-isolated cores for bench](/quest/m1/isolated-bench-cores.md) - the other half of where bench's cores come from
