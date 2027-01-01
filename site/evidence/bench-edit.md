fingerprint: x86_64-389a1e4a0fe7

| benchmark | base | head | change | 95% interval |
|---|---:|---:|---:|---:|
| benches/log.rs::errors | 9.879 µs | 21.66 µs | +116.41% | +80.46% to +476.72% |

| benchmark | measure | base | head | change |
|---|---|---:|---:|---:|
| benches/log.rs::errors | alloc_count | 0 allocations | 768 allocations | +768 |
| benches/log.rs::errors | alloc_bytes | 0 bytes | 3328 bytes | +3328 |
| benches/log.rs::errors | peak_live_bytes | 0 bytes | 5 bytes | +5 |
| benches/log.rs::errors | user time | ~8920.3 ns (2937.5 ns to 11171.9 ns) | ~21146.9 ns (17062.5 ns to 25296.9 ns) | +137.06% (beyond spread) |
| benches/log.rs::errors | max RSS | 3579904 bytes | 4648960 bytes | +29.86% |
| benches/log.rs::errors | throughput | 395.43 MiB/s | 180.37 MiB/s | -53.79% |
| benches/log.rs::errors | alloc_count/byte | 0 allocations/byte | 0.188 allocations/byte | +0.188 |
| benches/log.rs::errors | alloc_bytes/byte | 0 bytes/byte | 0.812 bytes/byte | +0.812 |

10 measures that held are left out: --all-details prints them, and --report writes them.
