# [M] Report the heap a call still holds when it returns

## Goal

Beside `alloc_count`, `alloc_bytes`, and `peak_live_bytes`, the allocation pass reports `retained_bytes`: the heap a benchmark's call still holds when it returns, its returned value included, since that drops after the window closes. It flows through the tables, `--report`, `--out`'s `metrics.json`, and `<base>` compares as the other allocation measures do, in every mode and on every OS where the interposer runs (`sim`, `quick`, and `bench` on x86_64 Linux; `bench` on macOS), and repeats exactly under `sim` for a call no other thread ran beside.

The first consumer is moq: its move from Criterion to swole ([moq-dev/moq#9854](https://github.com/moq-dev/moq/pull/9854)) drops five measures of this kind, each kept today by a counting `#[global_allocator]` in the bench: moq-net `backing`'s retained heap after eviction against the cache's bill, `viewers`' heap per departed viewer, qmux `receive`'s live receive bytes, kio `task_capacity`'s retained bytes, and moq-quic `receive_bursts`' kept bytes.

## Plan

Decided 2026-11-28 (maintainer, `/quest-run`): ✅ plan this beside [counts a benchmark records itself](/quest/m0/recorded-counters.md) (rejected: a `swole::untimed` region inside a call, which only moq-json `window::push` wanted and which `sim` cannot exclude exactly).

Recommendations for the implementer:

- Add a symbol to the interposer (`crates/cargo-swole/allocs.rs`, shared by the Linux preload and the macOS interposer) for the retained bytes, and leave `swole_heap_read` writing three counts: the harness owns that buffer, so a newer interposer writing a fourth into a base-side harness that predates it would overrun it. The harness looks the new symbol up as it does the others and prints a line of its own, such as `swole retained <bytes> <name>`, rather than a fourth field on `swole allocs`, whose name may hold spaces and so could not tell the field from the name. A runner then reads a harness that predates it as having no `retained_bytes`, and a runner that predates it ignores the line.
- Exactness, sampling, and fingerprints follow the other three measures: one run for a call alone, five with median and spread (`~`) for one beside another thread, and the interposer's hash in the series name, which this change moves, restarting the allocation series once.
- Divide it by a declared `bytes` or `items` as `alloc_bytes` is, so `viewers` declaring its departed viewers as `items` reports heap per departed viewer directly.
- A benchmark that defers its frees, such as moq-net's group log through `crossbeam_epoch`, flushes them inside the call, as moq's `live()` did before reading; swole adds nothing for it.
- Keep `peak_live_bytes` as it is: redefining it would move every existing series for no consumer.
- Prove it with the allocation counters' differential test: a counting `#[global_allocator]` beside the interposer agrees on `retained_bytes` for a returned `Vec`, a freed `Box`, a setup `Vec` the call grows by `realloc`, a by-value input the call drops, and aligned allocations, and a threaded call comes back sampled.

Verify on the built `swole`:

- `swole sim`, `quick`, and `bench` on a fixture target report `retained_bytes` in the table, `--report`, and `--out`; `swole sim` run twice, from two checkouts at different paths, gives identical values; `swole sim <base>` shows a retained-bytes change the fixture introduces.
- Mixed versions: a `<base>` whose harness predates this reads as having no `retained_bytes`, not as a failure.
- On moq, with swole patched in: `backing`, which returns its cache, and `viewers` declaring `items`, run under `swole sim` and `swole bench` (Cargo's `-p` and `--bench` after `--`), report retained bytes matching `BACKING_ALLOCS=1` and `viewers`' printed table from moq's last Criterion revision for the same workloads, any difference explained by the definition the Waiting decision picks. The migrated `backing` keeps every group, so it compares only against Criterion's keep-all cases; retention after evicting groups stays unverified until moq restores those cases.
- `swole bench` on macOS (mini over SSH) reports it from the inserted interposer.

## Hosts

- linux - `sim`, `quick`, and `bench` interpose glibc's allocator only on x86_64 Linux
- macos - `bench` inserts an interposer of libSystem's allocator there

## Waiting

- Maintainer: Should `retained_bytes` be the call's net heap change, or only the bytes of blocks the call itself allocated that are still live at return? The interposer today tracks only blocks allocated inside the window, which `peak_live_bytes` uses; moq's five benches each measured the net change with a counting `#[global_allocator]`.
  - Net change (Recommended) - bytes the call allocated minus every byte it freed, blocks from setup included, as all five moq benches measured; a setup structure the call regrows counts only its growth; negative when a call frees more than it keeps, as one that consumes its input; the allocation pass's interposer tracks every block from load instead of only the window's, costing that pass's setup a table insert per allocation and no other pass anything
  - Own allocations only - the bytes of blocks the call allocated still live at return, a read of what the interposer already tracks; never negative, but a setup `Vec` or map the call regrows counts in full, so `viewers`' origin rehashing its map would read as the whole new table

## Related

- [Name where a benchmark's allocations come from](/quest/m0/alloc-attribution.md) - names the call sites behind the same allocation pass's counts
