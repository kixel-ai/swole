//! Host inputs observed by the translated process.

use std::collections::BTreeMap;
use std::ffi::CString;
use std::os::fd::FromRawFd;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use object::{Object, ObjectSymbol};

use super::trace::{self, Access, Event, Record};
use super::{jit, state};
use crate::inputs::{Detail, Entry, Stamp, Trace};

#[derive(Clone, Copy, Debug)]
pub enum EnvCall {
	Getenv,
	Change,
}

pub enum ObserveError {
	Fault,
	Refusal(String),
}

fn measured_read(name: &[u8]) -> String {
	format!(
		"its measured call read the environment variable {}",
		String::from_utf8_lossy(name)
	)
}

/// An environment lookup in flight, which one guest thread made.
pub struct Lookup {
	target: u64,
	pub rsp: u64,
	name: Vec<u8>,
}

#[derive(Default)]
pub struct Observations {
	pub hooks: BTreeMap<u64, EnvCall>,
	pub inputs: Trace,
	pub libc: Option<String>,
	pub enumerated: bool,
	aliases: Option<PathBuf>,
	/// The directory of the path SwoleSim shows the guest for the runner's staged executable,
	/// which exists nowhere.
	shown: Option<PathBuf>,
	launch: Vec<(Vec<u8>, String)>,
	environ: std::ops::Range<u64>,
	interpreter: std::ops::Range<u64>,
	/// The code whose syscalls are the dynamic loader's library search: glibc's interpreter, but
	/// none under musl, whose interpreter is libc itself and so makes the program's own calls.
	search: std::ops::Range<u64>,
	/// Whether the dynamic loader made the syscall in flight.
	loader: bool,
	/// The running guest thread's lookup in flight.
	pub lookup: Option<Lookup>,
}

pub fn fd_path(fd: i32) -> PathBuf {
	std::fs::read_link(format!("/proc/self/fd/{fd}")).unwrap_or_else(|_| format!("fd:{fd}").into())
}

/// The path behind `fd`, or `?` for a stream the worker launched with: the runner captures those
/// with pipes for a fresh worker and per-case files for a zygote child, and neither is an input.
pub fn launch_fd_path(d: &super::dispatch::Dbt, fd: i32) -> PathBuf {
	if d.owns_launch_stream(fd) {
		return PathBuf::from("?");
	}
	fd_path(fd)
}

pub fn pseudo(path: &Path) -> bool {
	["/proc", "/sys", "/dev"].iter().any(|root| path.starts_with(root))
}

/// glibc identifies itself independently of the filename its loader resolved.
pub fn is_glibc<'data>(elf: &impl Object<'data>) -> bool {
	elf.dynamic_symbols()
		.any(|s| !s.is_undefined() && matches!(s.name(), Ok("gnu_get_libc_version")))
}

impl Observations {
	pub fn new(env: &[CString], loaded: &super::loader::Loaded, started: &super::process::Launch) -> Self {
		let launch = env
			.iter()
			.map(|var| {
				let text = var.as_bytes();
				let eq = text.iter().position(|&b| b == b'=').expect("invalid guest environment");
				(text[..eq].to_vec(), crate::inputs::traced_hash(&text[eq + 1..]))
			})
			.collect();
		let mut observed = Self {
			launch,
			environ: loaded.environ.clone(),
			interpreter: loaded.interpreter.clone(),
			search: match &loaded.interpreter_path {
				Some(path) if !path.rsplit('/').next().unwrap_or(path).starts_with("ld-musl-") => {
					loaded.interpreter.clone()
				}
				_ => 0..0,
			},
			aliases: started.aliases.clone(),
			shown: started
				.pin
				.as_ref()
				.and_then(|pin| Path::new(&pin.shown).parent())
				.map(Path::to_owned),
			..Self::default()
		};
		// Resolver choices are observed at the actual paths they visit. The library path
		// contains per-launch aliases, which the runner labels by their series value.
		for (name, hash) in observed.launch.clone() {
			if name != b"LD_LIBRARY_PATH" && super::loader_variable(&name) {
				observed.env(&name, Some(hash));
			}
		}
		observed
	}

	/// The path as requested, so a link setup reached is named, not only its target.
	pub fn path(&self, d: &super::dispatch::Dbt, dir: i32, name: &[u8]) -> PathBuf {
		let name = Path::new(std::ffi::OsStr::from_bytes(name));
		let base = if name.is_absolute() {
			PathBuf::new()
		} else if dir == libc::AT_FDCWD {
			std::env::current_dir().expect("cannot resolve the guest working directory")
		} else {
			// A descriptor with no path, such as a pipe, is `?`.
			Some(launch_fd_path(d, dir))
				.filter(|path| path.is_absolute())
				.unwrap_or_else(|| PathBuf::from("?"))
		};
		if name.as_os_str().is_empty() {
			return base;
		}
		let joined = base.join(name);
		// The guest's reads under its shown image's directory reach the real one before they get here.
		if let Some(shown) = &self.shown
			&& joined.starts_with(shown)
		{
			d.unsupported(format_args!(
				"unsupported guest use of {}, under SwoleSim's pinned directory for its own executable",
				joined.display()
			));
		}
		// Expand only the launch's temporary link. Leave subsequent components as
		// the caller passed them, including symlinks that can be retargeted.
		if let Some(aliases) = &self.aliases
			&& let Ok(suffix) = joined.strip_prefix(aliases)
			&& let Some(std::path::Component::Normal(name)) = suffix.components().next()
			&& let Ok(target) = std::fs::read_link(aliases.join(name))
			&& target.is_absolute()
		{
			let rest = suffix.strip_prefix(name).expect("the first path component");
			return if rest.as_os_str().is_empty() {
				target
			} else {
				target.join(rest)
			};
		}
		joined
	}

	/// Hashes the actual loaded object through its descriptor, independently of a pathname lookup.
	pub fn library(&mut self, name: &Path, descriptor: &Path) {
		let mut file = std::fs::File::open(descriptor)
			.unwrap_or_else(|e| panic!("cannot identify loaded object {}: {e}", name.display()));
		let digest = crate::inputs::hash_contents(&mut file)
			.unwrap_or_else(|e| panic!("cannot hash loaded object {}: {e}", name.display()));
		if let Some(previous) = self.inputs.libraries.insert(name.to_owned(), digest.clone()) {
			assert_eq!(
				previous,
				digest,
				"loaded object {} changed while running",
				name.display()
			);
		}
		let cache = object::read::ReadCache::new(file);
		if let Ok(elf) = object::File::parse(&cache)
			&& (is_glibc(&elf)
				|| name
					.file_name()
					.is_some_and(|file| file.as_bytes().starts_with(b"ld-musl-")))
		{
			let id = elf.build_id().ok().flatten().unwrap_or_else(|| {
				super::refuse(
					&format!("loaded libc {} has no ELF build ID", name.display()),
					None,
					super::NATIVE,
				)
			});
			let mut identity = String::from("build-id ");
			use std::fmt::Write as _;
			for byte in id {
				write!(identity, "{byte:02x}").unwrap();
			}
			if let Some(previous) = self.libc.replace(identity.clone())
				&& previous != identity
			{
				super::refuse(
					&format!("multiple guest libc identities: {previous} and {identity}"),
					None,
					super::NATIVE,
				);
			}
		}
	}

	/// Registers the environment functions that this mapping of an image holds.
	pub fn note_map(&mut self, mapping: &super::symbols::Mapping<'_>) {
		for s in mapping.file.dynamic_symbols().filter(|s| !s.is_undefined()) {
			let kind = match s.name() {
				Ok("getenv" | "secure_getenv" | "__secure_getenv") => EnvCall::Getenv,
				Ok("setenv" | "unsetenv" | "putenv" | "clearenv") => EnvCall::Change,
				_ => continue,
			};
			let Some(addr) = mapping.address(s.address()) else {
				continue;
			};
			self.hooks.insert(addr, kind);
		}
	}

	fn env(&mut self, name: &[u8], hash: Option<String>) {
		let Ok(name) = std::str::from_utf8(name) else {
			// Pin the complete raw launch environment rather than merging lossy names.
			self.enumerated = true;
			return;
		};
		self.inputs.variable(name, hash);
	}

	pub fn enter(
		&mut self,
		call: EnvCall,
		gpr: &[u64; 16],
		measured: bool,
		mem: &super::mem::Mem,
	) -> Result<Option<u64>, ObserveError> {
		if matches!(call, EnvCall::Change) {
			if measured {
				return Err(ObserveError::Refusal(
					"its measured call changed the environment".to_owned(),
				));
			}
			// What the guest then reads of its environment may come from a variable the launch
			// passed but no lookup named, so every variable becomes an input.
			self.enumerated = true;
			return Ok(None);
		}
		if self.lookup.is_some() {
			return Ok(None);
		}
		let [arg, rsp] = [gpr[state::reg::RDI], gpr[state::reg::RSP]];
		// Only read the guest name through its terminating NUL.
		let name = mem
			.string(arg, isize::MAX as u64, libc::E2BIG)
			.map_err(|_| ObserveError::Fault)?
			.to_bytes();
		// SAFETY: the dispatcher checked the return address.
		let target = unsafe { (rsp as *const u64).read_unaligned() };
		if measured {
			return Err(ObserveError::Refusal(measured_read(name)));
		}
		self.lookup = Some(Lookup {
			target,
			rsp: rsp + 8,
			name: name.to_vec(),
		});
		Ok(Some(target))
	}

	pub fn watching(&self, target: u64) -> bool {
		self.lookup.as_ref().is_some_and(|lookup| lookup.target == target)
	}

	/// Replaces an environment value in the launch snapshot after a zygote child selects its case.
	pub(crate) fn launch_value(&mut self, slot: usize, value: &[u8]) {
		assert_eq!(self.launch[slot].0, b"SWOLE_BENCH");
		self.launch[slot].1 = crate::inputs::traced_hash(value);
	}

	pub fn returns_at(&self, target: u64, rsp: u64) -> bool {
		self.lookup
			.as_ref()
			.is_some_and(|lookup| lookup.target == target && lookup.rsp == rsp)
	}

	pub fn returned(&mut self, gpr: &[u64; 16], mem: &super::mem::Mem) {
		let lookup = self.lookup.take().expect("matched getenv return");
		let value = gpr[state::reg::RAX];
		let hash = if value == 0 {
			None
		} else {
			let Ok(value) = mem.string(value, isize::MAX as u64, libc::E2BIG) else {
				self.enumerated = true;
				return;
			};
			Some(crate::inputs::traced_hash(value.to_bytes()))
		};
		self.env(&lookup.name, hash);
	}

	/// Records direct accesses to the original strings, including pointers saved during setup.
	/// On refusal, return the trace length through the offending block and the exact guest PC.
	pub fn accesses(
		&mut self,
		trace: &[u64],
		events: &[Event],
		infos: &[jit::BlockInfo],
		measured: bool,
	) -> Result<(), (usize, u64, String)> {
		if self.lookup.is_some() {
			return Ok(());
		}
		struct Check<'a> {
			obs: &'a mut Observations,
			infos: &'a [jit::BlockInfo],
			measured: bool,
			skip: bool,
			refusal: Option<(u32, String)>,
		}
		impl Check<'_> {
			fn span(&mut self, event: u32, span: std::ops::Range<u64>) {
				if !self.skip
					&& let Err(message) = self.obs.access(span, self.measured)
				{
					self.refusal = Some((event, message));
					self.skip = true;
				}
			}
		}
		impl trace::Visit for Check<'_> {
			fn done(&self) -> bool {
				self.refusal.is_some()
			}
			fn block(&mut self, block: u32) {
				self.skip = self.obs.interpreter.contains(&self.infos[block as usize].addr);
			}
			fn access(&mut self, event: u32, a: Access) {
				self.span(event, a.addr..a.addr.saturating_add(a.size));
			}
			fn cond(&mut self, _: u32, _: bool) {}
			fn indirect(&mut self, _: u32, _: u64) {}
			fn stack(&mut self, _: u64) {}
			fn stack_link(&mut self, _: u64, _: u64) {}
			fn record(&mut self, event: u32, record: Record) {
				match record {
					Record::Access(a) => self.access(event, a),
					Record::NoAccess => {}
					Record::Rep {
						count, first, second, ..
					} => {
						if count > 0 {
							for op in std::iter::once(first).chain(second) {
								self.span(event, op.span(count));
							}
						}
					}
					Record::Gather { size, addrs, active, .. } => {
						for &addr in &addrs[..active] {
							self.span(event, addr..addr.saturating_add(size));
						}
					}
					Record::Masked { base, size, mask, .. } => {
						for lane in trace::lanes(mask) {
							let addr = base.wrapping_add(lane * size);
							self.span(event, addr..addr.saturating_add(size));
						}
					}
				}
			}
		}
		let mut v = Check {
			obs: self,
			infos,
			measured,
			skip: false,
			refusal: None,
		};
		let end = trace::walk(trace, events, infos, &mut v);
		if let Some((event, message)) = v.refusal {
			let event = events[event as usize];
			let pc = infos[event.block as usize].pcs[event.instr as usize];
			return Err((end, pc, message));
		}
		Ok(())
	}

	fn access(&mut self, span: std::ops::Range<u64>, measured: bool) -> Result<(), String> {
		let (addr, end) = (span.start, span.end);
		if addr >= end {
			return Ok(());
		}
		if addr < self.environ.end && end > self.environ.start {
			if measured {
				return Err("its measured call read the environment array".to_owned());
			}
			self.enumerated = true;
		}
		let start = addr.saturating_sub(state::ENV) / state::ENV_STRIDE;
		let end = end.saturating_sub(state::ENV).div_ceil(state::ENV_STRIDE);
		if start < end && start < self.launch.len() as u64 {
			for i in start as usize..(end as usize).min(self.launch.len()) {
				if measured {
					return Err(measured_read(&self.launch[i].0));
				}
				let (name, hash) = self.launch[i].clone();
				self.env(&name, Some(hash));
			}
		}
		Ok(())
	}

	/// Notes where the syscall about to be observed was made. The dynamic loader's library search
	/// is tagged `loader`: an input like setup's, which the runner keeps out of the reported `files`.
	pub fn syscall(&mut self, pc: u64) {
		self.loader = self.search.contains(&pc);
	}

	/// Records a setup call once the dispatcher has ruled out a measured read.
	pub fn file(&mut self, call: &str, result: i64, flags: i32, path: &Path, detail: Detail) {
		self.inputs.file(Entry {
			call: call.to_owned(),
			errno: (-result).max(0) as i32,
			flags,
			path: path.as_os_str().to_owned(),
			detail,
			loader: self.loader,
		});
	}

	/// Process and socket markers appear in the report but name no host input.
	pub fn started(&mut self, call: &str) {
		self.inputs.file(Entry {
			call: call.to_owned(),
			errno: 0,
			flags: 0,
			path: "/".into(),
			detail: Detail::None,
			loader: false,
		});
	}

	pub fn open(&mut self, call: &str, result: i64, flags: i32, path: &Path, resolved: &Path) {
		if result < 0 {
			self.file(call, result, flags, path, Detail::None);
			return;
		}
		// SAFETY: the guest still owns fd. This File borrows it without closing it.
		let file = std::mem::ManuallyDrop::new(unsafe { std::fs::File::from_raw_fd(result as i32) });
		let stamp = match file.metadata() {
			Ok(_) if pseudo(resolved) => Stamp::Path,
			// Setup's own unnamed file, or a fixture unlinked since the open found it.
			Ok(meta) if meta.is_file() && std::os::unix::fs::MetadataExt::nlink(&meta) == 0 => Stamp::Unlinked,
			Ok(meta) if meta.is_file() => Stamp::Regular(crate::inputs::stamp(&meta)),
			Ok(_) => Stamp::Path,
			Err(_) => Stamp::Unknown,
		};
		self.file(
			call,
			result,
			flags,
			path,
			Detail::Open {
				resolved: resolved.as_os_str().to_owned(),
				stamp,
			},
		);
	}

	/// The dynamic loader uses stat for file identity and lookup. Of what other callers see,
	/// only the file's type, permissions and a regular file's size enter the series: its device,
	/// inode, owner, link count and timestamps move with each checkout and run, as a directory's
	/// size does with its entries, which `getdents64` observes instead, and a pipe's with what
	/// its writer wrote so far.
	pub fn stat_value(&mut self, pc: u64, path: &Path, extended: bool, output: u64) {
		if self.interpreter.contains(&pc) {
			return;
		}
		// SAFETY: the kernel succeeded, so `output` holds the call's whole structure.
		let (mask, mode, size) = unsafe {
			if extended {
				let stat = (output as *const libc::statx).read_unaligned();
				let mask = stat.stx_mask & (libc::STATX_TYPE | libc::STATX_MODE | libc::STATX_SIZE);
				(mask, u32::from(stat.stx_mode), stat.stx_size)
			} else {
				let stat = (output as *const libc::stat).read_unaligned();
				(0, stat.st_mode, stat.st_size as u64)
			}
		};
		let size = if mode & libc::S_IFMT == libc::S_IFREG { size } else { 0 };
		let mut hash = blake3::Hasher::new();
		hash.update(&mask.to_le_bytes());
		hash.update(&mode.to_le_bytes());
		hash.update(&size.to_le_bytes());
		self.metadata(path, hash.finalize());
	}

	/// Of a filesystem setup statted, only its type enters the series: its free space and inode
	/// counts move run to run.
	pub fn statfs_value(&mut self, pc: u64, path: &Path, output: u64) {
		if self.interpreter.contains(&pc) {
			return;
		}
		// SAFETY: the kernel succeeded, so `output` holds the whole structure.
		let kind = unsafe { (output as *const libc::statfs).read_unaligned() }.f_type;
		self.metadata(path, blake3::hash(&kind.to_le_bytes()));
	}

	/// Host state setup saw at `path`, which enters the series by its digest unless the run or
	/// its checkout owns the path.
	pub fn metadata(&mut self, path: &Path, digest: blake3::Hash) {
		self.inputs
			.metadata
			.insert((path.as_os_str().to_owned(), digest.to_hex().to_string()));
	}
}
