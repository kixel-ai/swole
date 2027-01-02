# [S] Rewrite CLI parsing, SWOLE_PROTOCOL v3, recorded counters, fingerprint tables, and JSON codec in Rattle

## Goal

Move the pure CLI argument parsing, wire protocol, recorded counter aggregation, host-fingerprint hashing/feature-diff logic of `crates/cargo-swole` (`src/args.rs`, `src/usage.rs`, `src/protocol.rs`, `src/recorded.rs`, pure halves of `src/fingerprint.rs`, and `Options::parse`/`read` in `src/lib.rs`), plus a shared proven RFC 8259 JSON parser/emitter (replacing `serde_json` across `cargo.rs`, `mbx.rs`, `swolesim/mod.rs`, and reports) into a proven native Rattle crate `rattle/swole_protocol`, materialized into `cargo-swole` via `snek rs materialize` with the superseded Rust implementations deleted.

Non-goals: porting OS CPUID/`getauxval`/`rustc` subprocess probes in `fingerprint.rs` (kept as thin callers feeding raw bitmasks into `rattle/swole_protocol` until [rattle-native-cli-bench-sim-inspect](/quest/m4/rattle-native-cli-bench-sim-inspect.md)); changing any CLI flag, help text, `SWOLE_PROTOCOL` v3 wire line, or fingerprint hash output.

## Plan

1. **Create `rattle/swole_protocol` (`#![never_panics]`, `#![total]`, `specs/Allows.antt`):**
   - Port `args::take`/`attached`/`value`, `Options::parse`/`read`, `Benchmarks` (`Exact`/`Filters`), Cargo flag forwarding/hint tables (`VALUED`, `BARE`, `AFTER`), and subcommand help formatting from `args.rs`, `usage.rs`, and `lib.rs`.
   - Port `SWOLE_PROTOCOL = 3` line parser/formatter (`parse_line`, `records`, `Simulated::parse`, `HARNESS_ENV`) from `protocol.rs`, proving panic-freedom and strict fail-closed rejection on malformed known records while continuing to ignore unknown `swole ...` lines (`Ok(None)`, matching `protocol/test.rs:106`).
   - Port `recorded.rs` (`Reading`, `Aggregation::{Sum,Max}`, suite agreement checks, paired log-ratio CIs) and `fingerprint.rs` pure core (`Fnv` 64-bit FNV-1a, 48 x86-64 `FEATURES` bits, 54 aarch64 `HWCAPS` bits, `hidden_cpu_features`, `validate_libc_record`, `require_single_libc`, label/describe formatting).
   - Provide a shared proven RFC 8259 JSON parser & streaming emitter (reusing shared `[external]` `moq_json` / `moq_json_doc` from `kixel-ai/snek` if clean, or a minimal proved parser/writer with bounded nesting/memory) covering `cargo metadata` / Cargo build messages, `mbx-cache` replies, SwoleSim `Request`/`Report` DTOs, and report emission.
2. **Materialize & cut over:**
   - Export clean safe `[rs]` boundaries via `mir2rs`, replace the Rust bodies in `crates/cargo-swole/src/{args,usage,protocol,recorded,fingerprint}.rs` with thin wrappers calling `swole_protocol`, and delete the duplicated Rust logic.
3. **Verify:**
   - All existing unit tests (`args/test.rs`, `protocol/test.rs`, `recorded/test.rs`, `fingerprint/test.rs`) and integration tests (`tests/integration/help.rs`, `run.rs`, `bench.rs`), plus JSON parser conformance tests on `cargo metadata`/`mbx`/`swolesim` fixtures, pass byte-identically; `snek prove --check` and `snek tv` pass on `swole_protocol`; `nix develop --command quest gate just ci` passes.

## Required

- [snek-workspace-bootstrap](/quest/m4/snek-workspace-bootstrap.md) - establishes `snek.toml`, `rattle/`, and CI proving gates
- [split-swolesim-arch-and-monoliths](/quest/m3/split-swolesim-arch-and-monoliths.md) - extracts `Options::parse` from `cargo-swole/src/lib.rs` into `cli.rs` first (and transitively lands `aarch64-monitor-and-lse2-soundness`'s `fingerprint.rs` `HWCAP2` updates)
