//! cargo-swole's integration tests, in one binary so the crate links one test harness, not one per
//! file. Each module gates itself on the hosts its paths run on.

mod bench;
mod check;
mod common;
mod help;
mod inspect;
mod run;
mod test;
mod windows;
