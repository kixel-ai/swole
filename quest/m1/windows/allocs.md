# [L] Heap allocation counts on Windows through an injected DLL

## Goal

On Windows, `swole bench` reports each harness benchmark's heap allocations (count, bytes, peak, and the heap a call still holds when it returns) and the threads the process started, as Linux and macOS do, with no privilege. A benchmark whose allocations bypass the hook fails as it does elsewhere.

## Plan

Settled in [the epic](/quest/m1/windows/README.md): an injected DLL that rewrites import entries, built by `cargo-swole` so the harness stays small.

- `build.rs` builds a `no_std` cdylib for `x86_64-pc-windows-msvc` next to `preload.rs` and `interpose.rs`, sharing their counting code where it can, and embeds it as it embeds them.
- The runner creates the benchmark with `CREATE_SUSPENDED`, loads the DLL (`VirtualAllocEx` with its path, then `CreateRemoteThread` on `LoadLibraryW`, waiting for it to return), and resumes the process. Fail the run if the load fails.
- The DLL rewrites the `HeapAlloc`, `HeapReAlloc`, and `HeapFree` import entries of every module loaded so far, and of each later module through `LdrRegisterDllNotification`. Rust's `System` allocator imports them into the executable, and the C runtime into `ucrtbase.dll`.
- It counts threads started in `DllMain`'s `DLL_THREAD_ATTACH` and exports `swole_threads_started` and the heap controls under the names the harness already looks up. On Windows the harness looks them up with `GetModuleHandleW` and `GetProcAddress`, in place of `dlsym`, so `crates/swole/src/heap.rs`'s non-Unix stubs give way to real lookups.
- Second, independent check: a fixture benchmark of known allocations (fixed `Vec` and `Box` sizes) reads exactly those counts and bytes, and one that allocates through a DLL loaded after startup counts too. Test the bypass failure with a fixture that calls `RtlAllocateHeap` directly.
- Antivirus may flag remote-thread injection: if Defender blocks it on a stock Windows 11 host, stop and ask before reaching for another mechanism.

## Hosts

- windows - builds and injects the Windows DLL

## Required

- [Windows build](/quest/m1/windows/build.md) - a runner that builds and spawns benchmarks on Windows
