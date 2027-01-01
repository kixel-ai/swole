//! SwoleSim is the internal Linux simulator for [`cargo-swole`](https://docs.rs/cargo-swole).
//! Write benchmarks with [`swole`](https://docs.rs/swole) and run them with `swole sim`.
//! The runner and simulator share a private worker protocol and are released together.

mod frame;
mod inputs;
pub mod sim;
pub mod trace;

/// A block's function and entry metadata shared by every simulator backend.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Place {
	pub function: u32,
	pub entry: bool,
	pub skip: bool,
}

/// The OS-independent AArch64 SwoleSim translator core.
#[doc(hidden)]
pub mod aarch64;

/// The narrow helper surface used by `cargo-swole`.
#[doc(hidden)]
pub mod adapter {
	pub use super::frame::{crates, object, standard};
	pub use super::inputs::{Detail, Entry, Stamp, Trace, traced_hash};
	#[cfg(unix)]
	pub use super::inputs::{hash_contents, stamp};
}

#[cfg(all(
	target_os = "linux",
	any(target_arch = "x86_64", target_arch = "aarch64"),
	target_env = "gnu"
))]
include!("implementation.rs");
