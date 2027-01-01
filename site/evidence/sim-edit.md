fingerprint: x86_64-334c4c570f8e

| benchmark | base | head | change |
|---|---:|---:|---:|
| benches/log.rs::errors | 108029 | 225019 | +108.29%, cycles +78.94% |

| benchmark | measure | base | head | change |
|---|---|---:|---:|---:|
| benches/log.rs::errors | instructions | 108029 | 225019 | +108.29% |
| benches/log.rs::errors | estimated cycles | 138959 | 248649 | +78.94% |
| benches/log.rs::errors | data reads | 14592 | 39424 | +170.18% |
| benches/log.rs::errors | data writes | 3077 | 17414 | +465.94% |
| benches/log.rs::errors | I1 misses | 16 | 31 | +93.75% |
| benches/log.rs::errors | D1 read misses | 66 | 76 | +15.15% |
| benches/log.rs::errors | D1 write misses | 3 | 4 | +33.33% |
| benches/log.rs::errors | LL instruction misses | 16 | 31 | +93.75% |
| benches/log.rs::errors | LL read misses | 66 | 76 | +15.15% |
| benches/log.rs::errors | LL write misses | 3 | 4 | +33.33% |
| benches/log.rs::errors | conditional branches | 21504 | 38400 | +78.57% |
| benches/log.rs::errors | conditional mispredicts | 1078 | 563 | -47.77% |
| benches/log.rs::errors | indirect branches | 766 | 5630 | +634.99% |
| benches/log.rs::errors | indirect mispredicts | 1 | 8 | +700.00% |
| benches/log.rs::errors | alloc_count | 0 allocations | 768 allocations | +768 |
| benches/log.rs::errors | alloc_bytes | 0 bytes | 3328 bytes | +3328 |
| benches/log.rs::errors | peak_live_bytes | 0 bytes | 5 bytes | +5 |
| benches/log.rs::errors | instructions/byte | 26.374 instructions/byte | 54.936 instructions/byte | +108.29% |
| benches/log.rs::errors | estimated cycles/byte | 33.926 cycles/byte | 60.705 cycles/byte | +78.94% |
| benches/log.rs::errors | data reads/byte | 3.562 events/byte | 9.625 events/byte | +170.18% |
| benches/log.rs::errors | data writes/byte | 0.751 events/byte | 4.251 events/byte | +465.94% |
| benches/log.rs::errors | I1 misses/byte | 0.004 events/byte | 0.008 events/byte | +93.75% |
| benches/log.rs::errors | D1 read misses/byte | 0.016 events/byte | 0.019 events/byte | +15.15% |
| benches/log.rs::errors | D1 write misses/byte | 7.32e-4 events/byte | 9.77e-4 events/byte | +33.33% |
| benches/log.rs::errors | LL instruction misses/byte | 0.004 events/byte | 0.008 events/byte | +93.75% |
| benches/log.rs::errors | LL read misses/byte | 0.016 events/byte | 0.019 events/byte | +15.15% |
| benches/log.rs::errors | LL write misses/byte | 7.32e-4 events/byte | 9.77e-4 events/byte | +33.33% |
| benches/log.rs::errors | conditional branches/byte | 5.250 events/byte | 9.375 events/byte | +78.57% |
| benches/log.rs::errors | conditional mispredicts/byte | 0.263 events/byte | 0.137 events/byte | -47.77% |
| benches/log.rs::errors | indirect branches/byte | 0.187 events/byte | 1.375 events/byte | +634.99% |
| benches/log.rs::errors | indirect mispredicts/byte | 2.44e-4 events/byte | 0.002 events/byte | +700.00% |
| benches/log.rs::errors | alloc_count/byte | 0 allocations/byte | 0.188 allocations/byte | +0.188 |
| benches/log.rs::errors | alloc_bytes/byte | 0 bytes/byte | 0.812 bytes/byte | +0.812 |
| benches/log.rs::errors | L1i MPKI | 0.148 | 0.138 | -6.98% |
| benches/log.rs::errors | L1d MPKI | 0.639 | 0.356 | -44.34% |
| benches/log.rs::errors | LL MPKI | 0.787 | 0.493 | -37.31% |
| benches/log.rs::errors | branch MPKI | 9.988 | 2.538 | -74.59% |
| benches/log.rs::errors | branch miss rate | 4.85% | 1.30% | -3.55 pp |

3 measures that held are left out: --all-details prints them, and --report writes them.

Functions behind each change, by self cost, up to five for each measure:

| benchmark | measure | function | base | head | change (of benchmark) |
|---|---|---|---:|---:|---:|
| benches/log.rs::errors | instructions | `log::errors` | 64364 | 96874 | +32510 (+30.09%) |
| benches/log.rs::errors | instructions | `free` (not in base) | 0 | 32256 | +32256 (+29.86%) |
| benches/log.rs::errors | instructions | `malloc` (not in base) | 0 | 26112 | +26112 (+24.17%) |
| benches/log.rs::errors | estimated cycles | `free` (not in base) | 0 | 32916 | +32916 (+23.69%) |
| benches/log.rs::errors | estimated cycles | `malloc` (not in base) | 0 | 27292 | +27292 (+19.64%) |
| benches/log.rs::errors | estimated cycles | `log::errors` | 82334 | 104584 | +22250 (+16.01%) |
| benches/log.rs::errors | data reads | `free` (not in base) | 0 | 6912 | +6912 (+47.37%) |
| benches/log.rs::errors | data reads | `log::errors` | 7187 | 13075 | +5888 (+40.35%) |
| benches/log.rs::errors | data reads | `malloc` (not in base) | 0 | 4608 | +4608 (+31.58%) |
| benches/log.rs::errors | data writes | `log::errors` | 1545 | 8970 | +7425 (+241.31%) |
| benches/log.rs::errors | data writes | `free` (not in base) | 0 | 3072 | +3072 (+99.84%) |
| benches/log.rs::errors | data writes | `malloc` (not in base) | 0 | 2304 | +2304 (+74.88%) |
| benches/log.rs::errors | I1 misses | `free` (not in base) | 0 | 4 | +4 (+25.00%) |
| benches/log.rs::errors | I1 misses | `malloc` (not in base) | 0 | 4 | +4 (+25.00%) |
| benches/log.rs::errors | I1 misses | `__memcpy_avx512_unaligned_erms` (not in base) | 0 | 2 | +2 (+12.50%) |
| benches/log.rs::errors | D1 read misses | `malloc` (not in base) | 0 | 5 | +5 (+7.58%) |
| benches/log.rs::errors | D1 read misses | `free` (not in base) | 0 | 2 | +2 (+3.03%) |
| benches/log.rs::errors | D1 read misses | `__memcmp_evex_movbe` (not in base) | 0 | 1 | +1 (+1.52%) |
| benches/log.rs::errors | D1 write misses | `malloc` (not in base) | 0 | 1 | +1 (+33.33%) |
| benches/log.rs::errors | LL instruction misses | `free` (not in base) | 0 | 4 | +4 (+25.00%) |
| benches/log.rs::errors | LL instruction misses | `malloc` (not in base) | 0 | 4 | +4 (+25.00%) |
| benches/log.rs::errors | LL instruction misses | `__memcpy_avx512_unaligned_erms` (not in base) | 0 | 2 | +2 (+12.50%) |
| benches/log.rs::errors | LL read misses | `malloc` (not in base) | 0 | 5 | +5 (+7.58%) |
| benches/log.rs::errors | LL read misses | `free` (not in base) | 0 | 2 | +2 (+3.03%) |
| benches/log.rs::errors | LL read misses | `__memcmp_evex_movbe` (not in base) | 0 | 1 | +1 (+1.52%) |
| benches/log.rs::errors | LL write misses | `malloc` (not in base) | 0 | 1 | +1 (+33.33%) |
| benches/log.rs::errors | conditional branches | `free` (not in base) | 0 | 4608 | +4608 (+21.43%) |
| benches/log.rs::errors | conditional branches | `__memcpy_avx512_unaligned_erms` (not in base) | 0 | 3840 | +3840 (+17.86%) |
| benches/log.rs::errors | conditional branches | `malloc` (not in base) | 0 | 3840 | +3840 (+17.86%) |
| benches/log.rs::errors | conditional mispredicts | `log::errors` | 804 | 286 | -518 (-48.05%) |
| benches/log.rs::errors | conditional mispredicts | `core::slice::memchr::memchr_aligned` | 274 | 271 | -3 (-0.28%) |
| benches/log.rs::errors | indirect branches | `log::errors` | 766 | 4094 | +3328 (+434.46%) |
| benches/log.rs::errors | indirect branches | `__rustc::__rdl_alloc` (not in base) | 0 | 768 | +768 (+100.26%) |
| benches/log.rs::errors | indirect branches | `__rustc::__rdl_dealloc` (not in base) | 0 | 768 | +768 (+100.26%) |
| benches/log.rs::errors | indirect mispredicts | `log::errors` | 1 | 6 | +5 (+500.00%) |
| benches/log.rs::errors | indirect mispredicts | `__rustc::__rdl_alloc` (not in base) | 0 | 1 | +1 (+100.00%) |
| benches/log.rs::errors | indirect mispredicts | `__rustc::__rdl_dealloc` (not in base) | 0 | 1 | +1 (+100.00%) |

Sites behind each allocation change, each the first function on the allocation's stack in the workspace's own crates, else outside the allocator and Rust's standard library, and what it called, up to five for each benchmark:

| benchmark | site | base | head | change (of benchmark) |
|---|---|---:|---:|---:|
| benches/log.rs::errors | `log::errors` → `__rustc::__rust_alloc` (not in base) | 0 | 768 | +768 |
