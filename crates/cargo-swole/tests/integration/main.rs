//! cargo-swole's integration tests, in one binary so the crate links one test harness, not one per
//! file. Each module is gated on the hosts its paths run on.

mod bench;
mod check;
mod common;
mod help;
// SwoleSim runs on x86_64 and aarch64 Linux with glibc alone. Gated here, not inside the files, so
// no other host opens them: see .github/native-scope.sh.
#[cfg(swole_sim)]
mod inspect;
#[cfg(swole_sim)]
mod run;
mod test;
mod windows;
