//! Host input observations returned by a SwoleSim worker.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

/// The host inputs observed by one guest image.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Trace {
	/// Every value hash observed for each variable, or `None` when unset.
	pub env: BTreeMap<String, BTreeSet<Option<String>>>,
	/// The first value each measuring image saw, before merging helper reads.
	pub first: BTreeMap<String, BTreeSet<Option<String>>>,
	/// File and process observations made by the guest.
	pub files: BTreeSet<Entry>,
	/// Loaded object bytes, including the ELF interpreter.
	pub libraries: BTreeMap<PathBuf, String>,
	/// Digests of setup metadata returned to benchmark code.
	pub metadata: BTreeSet<(OsString, String)>,
}

/// One syscall observation.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Entry {
	pub call: String,
	pub errno: i32,
	pub path: OsString,
	pub flags: i32,
	pub detail: Detail,
	/// Whether the dynamic loader made this call.
	pub loader: bool,
}

/// The result or argument specific to a file operation.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Detail {
	None,
	Target(String),
	Mode(u64),
	Mask(i32),
	Open { resolved: OsString, stamp: Stamp },
}

/// What setup's open found through its descriptor.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Stamp {
	Regular(String),
	Path,
	Unlinked,
	Unknown,
}

impl Trace {
	/// Records a variable lookup, keeping both all values and the first value.
	pub fn variable(&mut self, name: &str, value: Option<String>) {
		if name.starts_with("SWOLE_") || name.starts_with("CARGO_") || name == "OUT_DIR" || name == "LD_PRELOAD" {
			return;
		}
		self.first
			.entry(name.to_owned())
			.or_insert_with(|| BTreeSet::from([value.clone()]));
		self.env.entry(name.to_owned()).or_default().insert(value);
	}

	/// Records a file observation, ignoring the process's own proc entries.
	pub fn file(&mut self, entry: Entry) {
		let path = entry.path.to_string_lossy();
		if !path.starts_with("/proc/self/") && !path.starts_with("/proc/thread-self/") {
			self.files.insert(entry);
		}
	}
}

/// The stable hash SwoleSim uses for an environment value.
pub fn traced_hash(value: &[u8]) -> String {
	let hash = value.iter().fold(0xcbf2_9ce4_8422_2325_u64, |hash, &byte| {
		(hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
	});
	format!("{hash:016x}")
}

/// Hashes file contents for a loaded object or setup file.
#[cfg(unix)]
pub fn hash_contents(file: &mut std::fs::File) -> std::io::Result<String> {
	Ok(blake3::Hasher::new()
		.update_reader(file)?
		.finalize()
		.to_hex()
		.to_string())
}

/// The stable metadata stamp used for setup file identity.
#[cfg(unix)]
pub fn stamp(meta: &std::fs::Metadata) -> String {
	use std::os::unix::fs::MetadataExt;
	format!(
		"{:016x}{:016x}{:016x}{:016x}{:016x}{:016x}{:016x}",
		meta.dev(),
		meta.ino(),
		meta.size(),
		meta.mtime(),
		meta.mtime_nsec(),
		meta.ctime(),
		meta.ctime_nsec()
	)
}

#[cfg(test)]
mod test;
