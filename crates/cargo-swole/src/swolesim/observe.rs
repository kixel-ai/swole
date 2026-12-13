//! Host inputs observed by the translated process, in the runner's existing trace format.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::{CStr, CString};
use std::os::fd::FromRawFd;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use object::{Object, ObjectSymbol};

use super::trace::{self, Access, Event, Record};
use super::{jit, state};

#[derive(Clone, Copy, Debug)]
pub enum EnvCall {
	Getenv,
	SecureGetenv,
	Change,
}

/// An environment lookup in flight, which one guest thread made.
pub struct Lookup {
	target: u64,
	pub rsp: u64,
	call: EnvCall,
	name: Vec<u8>,
}

#[derive(Default)]
pub struct Observations {
	pub hooks: BTreeMap<u64, EnvCall>,
	pub libraries: BTreeMap<PathBuf, String>,
	pub libc: Option<String>,
	pub enumerated: bool,
	/// Digests of host state setup saw, each by the path it came from.
	pub metadata: BTreeSet<(PathBuf, String)>,
	aliases: Option<PathBuf>,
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
	lines: Vec<String>,
	seen: BTreeSet<String>,
}

fn field(bytes: &[u8]) -> String {
	use std::fmt::Write as _;
	let mut out = String::new();
	for &b in bytes {
		if (b'!'..=b'~').contains(&b) && b != b'\\' {
			out.push(char::from(b));
		} else {
			write!(out, "\\x{b:02x}").unwrap();
		}
	}
	out
}

pub fn fd_path(fd: i32) -> PathBuf {
	std::fs::read_link(format!("/proc/self/fd/{fd}")).unwrap_or_else(|_| format!("fd:{fd}").into())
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
	pub fn new(env: &[CString], loaded: &super::loader::Loaded, aliases: Option<PathBuf>) -> Self {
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
			aliases,
			..Self::default()
		};
		// Resolver choices are observed at the actual paths they visit. The library path
		// contains per-launch aliases, which the runner labels by their series value.
		for (name, hash) in observed.launch.clone() {
			if name != b"LD_LIBRARY_PATH" && super::loader_variable(&name) {
				observed.env(false, EnvCall::Getenv, &name, Some(&hash));
			}
		}
		observed
	}

	/// The path as requested, so a link setup reached is named, not only its target.
	pub fn path(&self, dir: i32, name: &[u8]) -> PathBuf {
		let name = Path::new(std::ffi::OsStr::from_bytes(name));
		let base = if name.is_absolute() {
			PathBuf::new()
		} else if dir == libc::AT_FDCWD {
			std::env::current_dir().expect("cannot resolve the guest working directory")
		} else {
			// As swole's preload does, a descriptor whose target names no path, such as a pipe's
			// `pipe:[<inode>]`, is `?`.
			Some(fd_path(dir))
				.filter(|path| path.is_absolute())
				.unwrap_or_else(|| PathBuf::from("?"))
		};
		if name.as_os_str().is_empty() {
			return base;
		}
		let joined = base.join(name);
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
		if let Some(previous) = self.libraries.insert(name.to_owned(), digest.clone()) {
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
			let id = elf
				.build_id()
				.ok()
				.flatten()
				.unwrap_or_else(|| panic!("loaded libc {} has no ELF build ID", name.display()));
			let mut identity = String::from("build-id ");
			use std::fmt::Write as _;
			for byte in id {
				write!(identity, "{byte:02x}").unwrap();
			}
			if let Some(previous) = self.libc.replace(identity.clone()) {
				assert_eq!(previous, identity, "multiple guest libc identities");
			}
		}
	}

	pub fn note_map(&mut self, path: &str, base: u64) {
		let Some(data) = super::symbols::map(path) else { return };
		let Ok(file) = object::File::parse(data) else { return };
		for s in file.dynamic_symbols().filter(|s| !s.is_undefined()) {
			let kind = match s.name() {
				Ok("getenv") => EnvCall::Getenv,
				Ok("secure_getenv" | "__secure_getenv") => EnvCall::SecureGetenv,
				Ok("setenv" | "unsetenv" | "putenv" | "clearenv") => EnvCall::Change,
				_ => continue,
			};
			self.hooks.insert(base + s.address(), kind);
		}
	}

	fn record(&mut self, line: String) {
		if self.seen.insert(line.clone()) {
			self.lines.push(line);
		}
	}

	fn env(&mut self, measured: bool, call: EnvCall, name: &[u8], hash: Option<&str>) {
		let name_str = std::str::from_utf8(name).expect("non-UTF-8 guest environment name");
		if measured {
			panic!("its measured call read the environment variable {name_str}");
		}
		let call = match call {
			EnvCall::Getenv => "getenv",
			EnvCall::SecureGetenv => "secure_getenv",
			EnvCall::Change => unreachable!("an environment change looks nothing up"),
		};
		self.record(format!(
			"setup {call} {} 0 {} {}",
			u8::from(hash.is_some()),
			field(name),
			hash.unwrap_or_default()
		));
	}

	pub fn enter(&mut self, call: EnvCall, gpr: &[u64; 16], measured: bool) -> Option<u64> {
		if matches!(call, EnvCall::Change) {
			assert!(!measured, "its measured call changed the environment");
			// What the guest then reads of its environment may come from a variable the launch
			// passed but no lookup named, so every variable becomes an input.
			self.enumerated = true;
			return None;
		}
		if self.lookup.is_some() {
			return None;
		}
		let [arg, rsp] = [gpr[state::reg::RDI], gpr[state::reg::RSP]];
		// SAFETY: getenv receives a C string, and the call pushed its return address.
		let (name, target) = unsafe { (CStr::from_ptr(arg as *const _).to_bytes(), *(rsp as *const u64)) };
		if measured {
			panic!(
				"its measured call read the environment variable {}",
				String::from_utf8_lossy(name)
			);
		}
		self.lookup = Some(Lookup {
			target,
			rsp: rsp + 8,
			call,
			name: name.to_vec(),
		});
		Some(target)
	}

	pub fn watching(&self, target: u64) -> bool {
		self.lookup.as_ref().is_some_and(|lookup| lookup.target == target)
	}

	pub fn returns_at(&self, target: u64, rsp: u64) -> bool {
		self.lookup
			.as_ref()
			.is_some_and(|lookup| lookup.target == target && lookup.rsp == rsp)
	}

	pub fn returned(&mut self, gpr: &[u64; 16]) {
		let lookup = self.lookup.take().expect("matched getenv return");
		let value = gpr[state::reg::RAX];
		// SAFETY: a non-null getenv result points to a NUL-terminated value.
		let hash =
			(value != 0).then(|| crate::inputs::traced_hash(unsafe { CStr::from_ptr(value as *const _) }.to_bytes()));
		self.env(false, lookup.call, &lookup.name, hash.as_deref());
	}

	/// Records direct accesses to the original strings, including pointers saved during setup.
	pub fn accesses(&mut self, trace: &[u64], events: &[Event], infos: &[jit::BlockInfo], measured: bool) {
		if self.lookup.is_some() {
			return;
		}
		struct Check<'a> {
			obs: &'a mut Observations,
			infos: &'a [jit::BlockInfo],
			measured: bool,
			skip: bool,
		}
		impl Check<'_> {
			fn span(&mut self, span: std::ops::Range<u64>) {
				if !self.skip {
					self.obs.access(span, self.measured);
				}
			}
		}
		impl trace::Visit for Check<'_> {
			fn block(&mut self, block: u32) {
				self.skip = self.obs.interpreter.contains(&self.infos[block as usize].addr);
			}
			fn access(&mut self, _: u32, a: Access) {
				self.span(a.addr..a.addr.saturating_add(a.size));
			}
			fn cond(&mut self, _: u32, _: bool) {}
			fn indirect(&mut self, _: u32, _: u64) {}
			fn stack(&mut self, _: u64) {}
			fn record(&mut self, event: u32, record: Record) {
				match record {
					Record::Access(a) => self.access(event, a),
					Record::NoAccess => {}
					Record::Rep {
						count, first, second, ..
					} => {
						if count > 0 {
							for op in std::iter::once(first).chain(second) {
								self.span(op.span(count));
							}
						}
					}
					Record::Gather { size, addrs, active } => {
						for &addr in &addrs[..active] {
							self.span(addr..addr.saturating_add(size));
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
		};
		trace::walk(trace, events, infos, &mut v);
	}

	fn access(&mut self, span: std::ops::Range<u64>, measured: bool) {
		let (addr, end) = (span.start, span.end);
		if addr >= end {
			return;
		}
		if addr < self.environ.end && end > self.environ.start {
			assert!(!measured, "its measured call read the environment array");
			self.enumerated = true;
		}
		let start = addr.saturating_sub(state::ENV) / state::ENV_STRIDE;
		let end = end.saturating_sub(state::ENV).div_ceil(state::ENV_STRIDE);
		if start < end && start < self.launch.len() as u64 {
			for i in start as usize..(end as usize).min(self.launch.len()) {
				let (name, hash) = self.launch[i].clone();
				self.env(measured, EnvCall::Getenv, &name, Some(&hash));
			}
		}
	}

	/// Notes where the syscall about to be observed was made. The dynamic loader's library search
	/// is tagged `loader`: an input like setup's, which the runner keeps out of the reported `files`.
	pub fn syscall(&mut self, pc: u64) {
		self.loader = self.search.contains(&pc);
	}

	fn phase(&self) -> &'static str {
		if self.loader { "loader" } else { "setup" }
	}

	/// Records the result and rejects a host input taken during a measured call.
	pub fn file(&mut self, measured: bool, call: &str, result: i64, flags: i32, path: &Path, detail: &[u8]) {
		assert!(!measured, "its measured call called {call} on {}", path.display());
		self.record(format!(
			"{} {call} {} {flags} {} {}",
			self.phase(),
			(-result).max(0),
			field(path.as_os_str().as_bytes()),
			field(detail)
		))
	}

	/// Notes a process start, as swole's preload does, which no reuse replays.
	pub fn started(&mut self, call: &str) {
		self.record(format!("setup {call} 0 0 / "));
	}

	pub fn open(&mut self, measured: bool, call: &str, result: i64, flags: i32, path: &Path) {
		if result < 0 {
			self.file(measured, call, result, flags, path, b"");
			return;
		}
		assert!(!measured, "its measured call called {call} on {}", path.display());
		let resolved = fd_path(result as i32);
		// SAFETY: the guest still owns fd. This File borrows it without closing it.
		let file = std::mem::ManuallyDrop::new(unsafe { std::fs::File::from_raw_fd(result as i32) });
		let stamp = match file.metadata() {
			Ok(_) if pseudo(&resolved) => "pseudo".to_owned(),
			// Setup's own unnamed file, or a fixture unlinked since the open found it.
			Ok(meta) if meta.is_file() && std::os::unix::fs::MetadataExt::nlink(&meta) == 0 => "unlinked".to_owned(),
			Ok(meta) if meta.is_file() => crate::inputs::stamp(&meta),
			Ok(_) => "path".to_owned(),
			Err(_) => "unknown".to_owned(),
		};
		self.record(format!(
			"{} {call} 0 {flags} {}  {} {stamp}",
			self.phase(),
			field(path.as_os_str().as_bytes()),
			field(resolved.as_os_str().as_bytes()),
		));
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
		self.metadata.insert((path.to_owned(), digest.to_hex().to_string()));
	}

	pub fn output(&self) -> String {
		format!(
			"window\n{}end\n",
			self.lines.iter().map(|line| format!("{line}\n")).collect::<String>()
		)
	}
}
