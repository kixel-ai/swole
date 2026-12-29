//! SwoleSim, `sim`'s x86-64 Linux simulator, run in a fresh worker for each guest.

mod frame;
mod inputs;

/// The narrow helper surface used by `cargo-swole`.
#[doc(hidden)]
pub mod adapter {
	pub use super::frame::{crates, object, standard};
	pub use super::inputs::{Detail, Entry, Stamp, Trace, traced_hash};
	#[cfg(unix)]
	pub use super::inputs::{hash_contents, stamp};
}

#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
include!("implementation.rs");
