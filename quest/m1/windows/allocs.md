# [L] Heap allocation counts on Windows through an injected DLL

## Goal

On Windows, `swole bench` reports each harness benchmark's heap allocations (count, bytes, peak, and the heap a call still holds when it returns) and the threads the process started, as Linux and macOS do, with no privilege. A DLL that fails to load fails the pass. A benchmark whose global allocator bypasses the hook reports no allocation counts, with a notice, rather than zeros, as elsewhere.

## Plan

Settled in [the epic](/quest/m1/windows/README.md): an injected DLL that rewrites import entries, built by `cargo-swole` so the harness stays small.

- `build.rs` builds a `no_std` cdylib for `x86_64-pc-windows-msvc` next to `preload.rs` and `interpose.rs`, sharing their counting code where it can, and embeds it as it embeds them. Link it with `-Clinker=rust-lld` in its `lld-link` flavor and `#[link(kind = "raw-dylib")]` imports, so it needs no MSVC linker or import libraries: Linux's `just ci` cross-clippies Windows and runs this `build.rs` with a Windows `TARGET`, so it must build there.
- The runner creates the benchmark with `CREATE_SUSPENDED`, loads the DLL (`VirtualAllocEx` with its path, then `CreateRemoteThread` on `LoadLibraryW`, waiting for it to return), and resumes the process. Fail the run if the load fails.
- The DLL rewrites the `HeapAlloc`, `HeapReAlloc`, and `HeapFree` import entries of every module loaded so far, and of each later module through `LdrRegisterDllNotification`. Rust's `System` allocator imports them into the executable, and the C runtime into `ucrtbase.dll`.
- It counts threads started in `DllMain`'s `DLL_THREAD_ATTACH` and exports `swole_threads_started` and the heap controls under the names the harness already looks up. The harness's Windows stubs to replace are in `crates/swole/src/lib.rs` (the non-Unix `hooks()`, `Hooks`, and `started()`), and `crates/swole/src/heap.rs`, `cfg(unix)` today, needs its `find` to use `GetModuleHandleW` and `GetProcAddress` on Windows in place of `dlsym`. The timing pass then labels threads from `swole_threads_started` too.
- Second, independent check: a fixture benchmark of known allocations (fixed `Vec` and `Box` sizes) reads exactly those counts and bytes, and one that allocates through a DLL loaded after startup counts too. The existing `crates/swole/benches/bypass.rs` (a global allocator the hook can't see) reports no counts with its notice on Windows, as on Linux and macOS.
- Antivirus may flag remote-thread injection: if Defender blocks it on a stock Windows 11 host, stop and ask before reaching for another mechanism.

## Hosts

- windows - builds and injects the Windows DLL

## Required

- [Windows build](/quest/m1/windows/build.md) - a runner that builds and spawns benchmarks on Windows
