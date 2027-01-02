fingerprint: x86_64-f50fbb1c08b2

| benchmark | base | head | change | 95% interval |
|---|---:|---:|---:|---:|
| benches/log.rs::errors | 11.37 µs | 22.03 µs | +92.06% | +75.64% to +123.24% |

| benchmark | measure | base | head | change |
|---|---|---:|---:|---:|
| benches/log.rs::errors | alloc_count | 0 allocations | 768 allocations | +768 |
| benches/log.rs::errors | alloc_bytes | 0 bytes | 3328 bytes | +3328 |
| benches/log.rs::errors | peak_live_bytes | 0 bytes | 5 bytes | +5 |
| benches/log.rs::errors | throughput | 343.64 MiB/s | 177.34 MiB/s | -47.93% |
| benches/log.rs::errors | alloc_count/byte | 0 allocations/byte | 0.188 allocations/byte | +0.188 |
| benches/log.rs::errors | alloc_bytes/byte | 0 bytes/byte | 0.812 bytes/byte | +0.812 |

12 measures that held are left out: --all-details prints them, and --report writes them.
