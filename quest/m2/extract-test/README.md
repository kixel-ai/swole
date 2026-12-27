# Extract `swole test` and `swole check`

## Goal

Move the deterministic, sandboxed, content-addressed Rust test runner (`swole test` and `swole check`) out of `cargo-swole` into its own standalone repository, then remove the test-runner code, preloads, `mbx` cache coupling, Unix-only test dependencies, and test-sandbox `doctor` checks from `swole`.

Non-goals: breaking `moq-dev/kodecs` before it migrates to the standalone repository; changing `swole`'s benchmarking modes (`sim`, `bench`, `inspect`); or delaying `v0.4.0`'s public announcement ([announce-swole](/quest/m2/announce-swole.md)).
