# [L] Heap allocation counts on Windows through an injected DLL

## Goal

On Windows, `swole bench` reports each harness benchmark's heap allocations (count, bytes, peak, the heap a call still holds when it returns, and the heap a case's setup holds: `setup_bytes`) and the threads the process started, as Linux and macOS do, with no privilege. A DLL that fails to load fails the pass. A benchmark whose global allocator bypasses the hook reports no allocation counts, with a notice, rather than zeros, as elsewhere.

## Plan

Settled in [the epic](/quest/m1/windows/README.md): an injected DLL that rewrites import entries, built by `cargo-swole` so the harness stays small. Updated 2026-12-01 per [kixel-ai/swole#102](https://github.com/kixel-ai/swole/issues/102) and [kixel-ai/swole#100](https://github.com/kixel-ai/swole/issues/100).

- First feasibility check: prove late-loaded DLL heap interception before building the rest of the pass. Because `LdrRegisterDllNotification` fires before dynamic linking, seeing the notification alone does not prove later allocations from that module reach the counter. Build a fixture where a DLL loaded after startup makes a known allocation inside the measured call and verify its count and bytes in the runner's output. Patch `HeapAlloc`, `HeapReAlloc`, and `HeapFree` across all import descriptors including API-set names (`api-ms-win-core-heap-l1-1-0.dll`) and delay-load imports (`IMAGE_DIRECTORY_ENTRY_DELAY_IMPORT`), doing zero heap allocations or `LoadLibrary` calls inside the loader-lock notification callback.
- `build.rs` builds a `no_std` cdylib for `x86_64-pc-windows-msvc` next to `preload.rs` and `interpose.rs`, sharing their counting code where it can, and embeds it as it embeds them. Link it with `-Clinker=rust-lld` in its `lld-link` flavor and `#[link(kind = "raw-dylib")]` imports, so it needs no MSVC linker or import libraries: Linux's `just ci` cross-clippies Windows and runs this `build.rs` with a Windows `TARGET`, so it must build there.
- The runner creates the benchmark with `CREATE_SUSPENDED`, loads the DLL (`VirtualAllocEx` with its path, then `CreateRemoteThread` on `LoadLibraryW`, waiting for it to return), and resumes the process. Fail the run if the load fails.
- The DLL exports `swole_threads_started` and the full heap control set (including `swole_heap_retained`, which `crates/cargo-swole/src/heap.rs` already requires for `swole setup` / `setup_bytes`). Note that `DLL_THREAD_ATTACH` also fires for OS threadpool threads and the injection remote thread, so filter or hook thread creation cleanly rather than mislabeling single-threaded benchmarks as threaded. The harness's Windows stubs to replace are in `crates/swole/src/lib.rs` (the non-Unix `hooks()`, `Hooks`, and `started()`), and `crates/swole/src/heap.rs`, `cfg(unix)` today, needs its `find` to use `GetModuleHandleW` and `GetProcAddress` on Windows in place of `dlsym`. Because `bench.rs` does not load the heap library into timing passes, either inject a lightweight threads-only DLL into Windows timing passes or keep timing passes reporting unknown thread coverage when only snapshots were observed.
- Second, independent check: a fixture benchmark of known allocations (fixed `Vec` and `Box` sizes) reads exactly those counts and bytes, a setup fixture allocating a known amount kept live into the call reports the expected `setup_bytes` distinct from measured allocations (matching `crates/swole/benches/allocs.rs`), and the late-loaded DLL fixture counts its allocations too. The existing `crates/swole/benches/bypass.rs` (a global allocator the hook can't see) reports no counts with its notice on Windows, as on Linux and macOS.
- Antivirus may flag remote-thread injection: if Defender blocks it on a stock Windows 11 host, stop and ask before reaching for another mechanism.

## Hosts

- windows - builds and injects the Windows DLL

## Required

- [Windows build](/quest/m1/windows/build.md) - a runner that builds and spawns benchmarks on Windows

## Closes

- [#102](https://github.com/kixel-ai/swole/issues/102)
