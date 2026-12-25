# [S] Eliminate duplicate object 0.40 (addr2line/loader) and gate Linux-only DWARF deps

## Goal

`cargo-swole` builds only one version of `object` (`0.41.1`), parses each ELF once instead of twice in `sampling` and `swolesim::symbols`, compiles `addr2line` and `rustc-demangle` on Linux alone, and limits `object` on each OS to its native binary format (`elf` on Linux, `macho` on macOS, `pe` on Windows) while keeping `swole bench --report`'s `text_bytes` working on every host.

Non-goals: dropping `text_bytes` (`inspect::Texts`) from macOS or Windows `swole bench --report`; dropping compressed DWARF support if distro `libc` debuginfo uses compressed sections; removing `swole test` dependencies (owned by [retire-swole-test](/quest/m2/retire-swole-test.md)).

## Plan

Decided 2026-12-25 (maintainer, `/quest-plan`, delegated): ✅ replace `addr2line/loader` with `addr2line::Context` over the already-parsed `object 0.41.1`, move `addr2line` and `rustc-demangle` under `[target.'cfg(target_os = "linux")'.dependencies]`, and scope `object 0.41.1` format features per OS (`elf` on Linux, `macho` on macOS, `pe` on Windows) so `bench.rs`'s `inspect::Texts` continues reporting `text_bytes` on macOS and Windows while dropping unused format parsers and the entire DWARF stack off Linux (rejected: gating `object` entirely to Linux, which would break `inspect::Texts` / `text_bytes` on macOS and Windows; waiting indefinitely for upstream `addr2line` to upgrade `object` to `0.41`).

Implementation guidance:

- **Drop `addr2line/loader` and duplicate `object 0.40.0` (`crates/cargo-swole/Cargo.toml`, `src/sampling.rs`, `src/swolesim/symbols.rs`):**
  - Change `addr2line` from `features = ["loader"]` to `default-features = false, features = ["std"]` (`Cargo.toml:37`).
  - Construct `addr2line::Context::from_sections` using `addr2line::gimli` directly from the `object 0.41.1` file already mapped/parsed in `sampling.rs:271-295` and `swolesim/symbols.rs:50-156` (no second file open/mmap/parse, no `object 0.40.0`, no `typed-arena`, no `archive`/`xcoff`, and no transitive `memmap2` from `addr2line`).
  - Check whether compressed DWARF sections (`.zdebug_*` / `SHF_COMPRESSED` in Nix/distro `libc` or Rust binaries) are needed for `inspect` and `sim` line tables: if so, enable `compression` on Linux's `object 0.41.1` and load sections via `section.uncompressed_data()`; if not needed, omit `compression` to drop `flate2`/`miniz_oxide`/`ruzstd` as well (prove with a test against the host's `libc` and a debuginfo fixture).
- **Gate Linux-only DWARF deps and scope `object` format features per OS (`crates/cargo-swole/Cargo.toml`, `src/sampling.rs`, `src/inspect.rs`, `src/test.rs`):**
  - Move `addr2line` and `rustc-demangle` under `[target.'cfg(target_os = "linux")'.dependencies]`.
  - Keep `object 0.41.1` available on Linux, macOS, and Windows (so `inspect::Texts` at `inspect.rs:413-431` continues computing `text_bytes` for `bench.rs:232,394`), but scope format features per target: `["elf", "read_core", "std"]` (+ `"compression"` if retained above) on Linux, `["macho", "read_core", "std"]` on macOS, and `["pe", "read_core", "std"]` on Windows (verifying `cargo shear` stays clean with target-specific tables).
  - Gate the Linux-only `sampling::Object` and its `current_exe()` unit tests (`sampling.rs:254-295,465,565`), `inspect::Elf` (`inspect.rs:386-411`, leaving `inspect::Texts` cross-platform), and `test.rs`'s ELF digest implementation and tests (`test.rs:1891-2080,3064-3170`, returning `Ok(None)` off Linux where `binary.native_linux()` is always `false`) behind `#[cfg(target_os = "linux")]`.
- **Verification:**
  - Confirm `cargo tree --locked --duplicates` reports zero `object` duplicates.
  - Confirm `cargo tree --locked --target x86_64-pc-windows-msvc` and `--target aarch64-apple-darwin` contain none of `addr2line`, `gimli`, or `rustc-demangle`, and include only `pe` (Windows) / `macho` (macOS) on `object 0.41.1`.
  - Run `just ci` (including Windows cross-clippy and `cargo shear`) and verify macOS compiles cleanly, `swole bench --report` keeps `text_bytes`, and `swole inspect` / `swole sim` line and inline-frame resolution pass every test.

## Related

- [audit-deps](/quest/m3/audit-deps.md) - tracks the `object 0.40`/`0.41` duplicate
- [audit-cost](/quest/m3/audit-cost.md) - measures cold build and cross-clippy impact
- [swolesim-syscall-mem-safety](/quest/m2/swolesim-syscall-mem-safety.md) - shares `swolesim/symbols.rs`
