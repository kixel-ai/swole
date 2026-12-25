# [S] Make docs.rs self-contained and re-export swole::black_box

## Goal

`docs.rs/swole` and `docs.rs/cargo-swole` render complete, copyable user documentation instead of two-sentence stubs, `crates/swole/README.md` focuses strictly on benchmark authoring (with internal `SWOLE_*` wire-protocol details moved to `docs/reference.md`), `swole` re-exports `core::hint::black_box`, and the `async fn` `#[bench]` compile error recommends `tokio::runtime::Builder::new_current_thread()` for exact `sim` counts.

Non-goals: changing `SWOLE_PROTOCOL` or runtime behavior; duplicating harness API changes tracked in [lazy-throughput-setup](/quest/m2/lazy-throughput-setup.md), [each-handoff-self-timed](/quest/m2/each-handoff-self-timed.md), or [counter-max-units-const](/quest/m2/counter-max-units-const.md).

## Plan

Decided 2026-12-25 (maintainer, `/quest-plan`): ✅ move internal `SWOLE_*` wire-protocol docs from `crates/swole/README.md` into `docs/reference.md`, embed `crates/swole/README.md` in `crates/swole/src/lib.rs` via `#![doc = include_str!("../README.md")]`, replace `crates/cargo-swole/src/lib.rs`'s stub crate doc with a concise inline `//!` CLI overview linking to the README and `docs.rs/swole` (hiding internal `pub fn main()`), re-export `pub use core::hint::black_box;` from `swole`, guide async benchmarks toward `new_current_thread()`, and gate [announce-swole](/quest/m2/announce-swole.md) on this quest (rejected: setting `[lib] doc = false` on `cargo-swole`, which risks failing `docs.rs` builds; `include_str!` of the workspace root `README.md` from `crates/cargo-swole/src/lib.rs`, which breaks packaged `.crate` builds since Cargo copies `readme` to the package root; keeping `#[cfg(doctest)]`-only README docs; leaving `swole::black_box` unexported).

Implementation guidance:

- **Move wire-protocol internals out of `crates/swole/README.md`:**
  - Relocate the runner/harness env-var and stdout wire specification (`SWOLE_BENCH`, `SWOLE_LIST`, `SWOLE_PROTOCOL`, `SWOLE_TIME`, `SWOLE_PROFILE`, `SWOLE_COUNTERS`, `SWOLE_INHERIT`, `SWOLE_HEAP`, `swole rusage`, `swole wall`, `swole counted`, etc.) from `crates/swole/README.md` (`## How it runs`) into a dedicated `## Wire protocol` section in `docs/reference.md`, keeping a short user-facing summary of `cargo bench` vs `swole sim` / `swole bench` in `crates/swole/README.md` with a link to `docs/reference.md#wire-protocol`.
  - Document the `Window::Sample` vs `Window::Call` (`Drop` return type, `before`/`after`, by-value `setup`) tradeoff concisely in `crates/swole/README.md` so authors know why returning `Vec<u8>` vs `usize` affects paired `bench` verdicts on fast benchmarks.
- **Complete rustdoc (`crates/swole/src/lib.rs`, `crates/swole-macros/src/lib.rs`, `crates/swole/src/recorded.rs`, `crates/cargo-swole/src/lib.rs`):**
  - Replace the `#[cfg(doctest)] mod readme {}` stub in `crates/swole/src/lib.rs` with `#![doc = include_str!("../README.md")]` so `docs.rs/swole` renders the full guide and runs all doctests automatically.
  - Fix `#[bench]`'s concatenated duplicate doc sentence across `crates/swole/src/lib.rs` and `crates/swole-macros/src/lib.rs`, giving `#[bench]`, `Iterations`, `Counter` (explicitly noting the 28-byte limit), and `swole::main` clear user-facing docs with concise runnable examples (removing internal `SWOLE_*` env vars from `swole::main`'s doc comment).
  - Write a concise inline `//!` CLI overview in `crates/cargo-swole/src/lib.rs` (install command, core subcommands `sim`, `bench`, `inspect`, `list`, `doctor`, and links to the repository `README.md` and `docs.rs/swole`) and mark `#[doc(hidden)] pub fn main()` so `docs.rs/cargo-swole` renders helpful CLI documentation identically in workspace builds and packaged `.crate` installs without referencing paths outside `crates/cargo-swole/`.
- **Harness DX ergonomics (`crates/swole/src/lib.rs`, `crates/swole-macros/src/lib.rs`):**
  - Add `pub use core::hint::black_box;` to `crates/swole/src/lib.rs` with a one-line doc comment so Criterion/Divan users and coding agents writing `use swole::black_box;` succeed with zero added dependencies.
  - Update the `async fn` compile error in `crates/swole-macros/src/lib.rs` to recommend a current-thread runtime (`tokio::runtime::Builder::new_current_thread()`) in `setup` so async benchmarks stay single-threaded and produce exact (non-`~`) `sim` counts unless multithreading is intentional.
- **Verification:**
  - Run `RUSTDOCFLAGS="-D warnings" cargo doc --locked --no-deps --workspace` and `just ci` (including `just doc` doctests) to confirm zero broken intra-doc links, zero doc warnings, and passing `swole::black_box` and macro compile-error tests.

## Related

- [announce-swole](/quest/m2/announce-swole.md) - gated on this quest
- [registry-release-metadata](/quest/m2/registry-release-metadata.md) - updates crates.io `documentation` links
- [lazy-throughput-setup](/quest/m2/lazy-throughput-setup.md) - updates `crates/swole/README.md` throughput docs
- [each-handoff-self-timed](/quest/m2/each-handoff-self-timed.md) - updates `crates/swole/README.md` `each`/`self_timed` docs
- [counter-max-units-const](/quest/m2/counter-max-units-const.md) - updates `Counter` docs
