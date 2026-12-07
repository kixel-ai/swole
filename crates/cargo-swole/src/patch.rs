//! The instructions that read the CPU's time stamp counter and random number generator,
//! `rdtsc`, `rdtscp`, `rdrand` and `rdseed`, which stock Valgrind runs on the host, so what
//! they read moves a count and no preload can intercept them: aws-lc's jitter entropy, for one,
//! loops by what `rdtsc` reads as a benchmark's setup builds its keys, and leaves the heap the
//! count starts from different every run. `sim` launches a copy of each harness benchmark's
//! executable with each one replaced by `ud2` and `nop`s to its length, which the preload's
//! `SIGILL` handler emulates from a fixed seed during setup and refuses inside a measured call.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};

use iced_x86::{Decoder, DecoderOptions, Mnemonic};
use object::{Object, ObjectSection, ObjectSymbol, SectionKind, SymbolKind};

/// The variable that names each patched site to the preload, as [`Patch::table`] writes it.
pub(crate) const PATCHES: &str = "SWOLE_PATCHES";

/// The most sites the preload holds, as its table is sized.
const MAX_SITES: usize = 4096;

/// What a site's instruction reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
	Rdtsc,
	Rdtscp,
	Rdrand,
	Rdseed,
}

impl Kind {
	fn name(self) -> &'static str {
		match self {
			Self::Rdtsc => "rdtsc",
			Self::Rdtscp => "rdtscp",
			Self::Rdrand => "rdrand",
			Self::Rdseed => "rdseed",
		}
	}
}

/// One instruction to replace.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Site {
	/// Its address as the file links it, which the preload offsets by where the executable loaded.
	pub vaddr: u64,
	/// Where its bytes are in the file.
	pub offset: u64,
	/// Its length in bytes, prefixes included, which [`Site::replacement`] fills.
	pub len: usize,
	pub kind: Kind,
	/// The register `rdrand` and `rdseed` write, numbered as the instruction encodes it (0 for
	/// `rax` to 15 for `r15`), and its width in bytes; zero for the others.
	pub register: u8,
	pub width: u8,
	/// The name of each symbol whose range covers it, none in a stripped file's internal code.
	pub functions: Vec<String>,
}

impl Site {
	/// What the launch writes over it: `ud2` and `nop`s to its length. `rdrand` and `rdseed` follow
	/// `ud2` with `stc`, which the preload resumes at, since a handler's change to the flags
	/// does not survive Valgrind's return from a signal, and those instructions set the carry
	/// flag on success.
	pub(crate) fn replacement(&self) -> Vec<u8> {
		let mut bytes = vec![0x90; self.len];
		bytes[..2].copy_from_slice(&[0x0f, 0x0b]);
		if matches!(self.kind, Kind::Rdrand | Kind::Rdseed) {
			bytes[2] = 0xf9;
		}
		bytes
	}
}

/// The sites of one executable, whose libraries hold none but the exempt ones.
pub(crate) struct Patch {
	pub sites: Vec<Site>,
}

impl Patch {
	/// Each site's file offset and the bytes the launch writes over it.
	pub(crate) fn writes(&self) -> Vec<(u64, Vec<u8>)> {
		self.sites
			.iter()
			.map(|site| (site.offset, site.replacement()))
			.collect()
	}

	/// The value of [`PATCHES`]: `<vaddr>:<kind>:<len>:<register>:<width>` for each site, in hex,
	/// comma-separated, sorted by address, where kind is 0 to 3 for `rdtsc`, `rdtscp`, `rdrand`, and
	/// `rdseed`.
	pub(crate) fn table(&self) -> String {
		let mut table = String::new();
		for site in &self.sites {
			if !table.is_empty() {
				table.push(',');
			}
			let kind = match site.kind {
				Kind::Rdtsc => 0,
				Kind::Rdtscp => 1,
				Kind::Rdrand => 2,
				Kind::Rdseed => 3,
			};
			table.push_str(&format!(
				"{:x}:{kind:x}:{:x}:{:x}:{:x}",
				site.vaddr, site.len, site.register, site.width
			));
		}
		table
	}
}

/// Where a site is, for an error: its function, or its address alone where no symbol covers it.
fn place(site: &Site) -> String {
	match site.functions.first() {
		Some(name) => format!("{name} at {:#x}", site.vaddr),
		None => format!("{:#x}", site.vaddr),
	}
}

/// What one ELF file holds: its sites, and whether it keeps a full symbol table, `.symtab`, which a
/// stripped distribution library drops, leaving only the symbols it exports.
struct Scan {
	sites: Vec<Site>,
	symtab: bool,
}

/// The scan of the file at `path`, read once a run for each contents it has, so a binary rebuilt
/// at the same path, as each step of `swole bisect` builds one, is scanned again.
fn scanned(path: &Path) -> Result<(blake3::Hash, Arc<Scan>), String> {
	static SCANS: Mutex<BTreeMap<[u8; 32], Arc<Scan>>> = Mutex::new(BTreeMap::new());
	let bytes = std::fs::read(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
	let hash = blake3::hash(&bytes);
	if let Some(scan) = SCANS.lock().expect("never poisoned").get(hash.as_bytes()) {
		return Ok((hash, scan.clone()));
	}
	let scan = Arc::new(scan(&bytes).map_err(|e| format!("{}: {e}", path.display()))?);
	SCANS
		.lock()
		.expect("never poisoned")
		.insert(*hash.as_bytes(), scan.clone());
	Ok((hash, scan))
}

/// The patch for `program`, which `command` runs: its sites, after checking that no library it
/// loads reads the counter or the generator where swole cannot leave it. Each check is made once a
/// run for the executable's contents, its directory, and the library path it loads by.
pub(crate) fn prepare(command: &Command) -> Result<Arc<Patch>, String> {
	type Key = ([u8; 32], PathBuf, Option<OsString>);
	static PATCHES: Mutex<BTreeMap<Key, Arc<Patch>>> = Mutex::new(BTreeMap::new());
	let program = crate::executable(command)?;
	let program = program
		.canonicalize()
		.map_err(|e| format!("cannot resolve {}: {e}", program.display()))?;
	let (hash, scan) = scanned(&program)?;
	let cwd = match command.get_current_dir() {
		Some(dir) => dir.to_owned(),
		None => std::env::current_dir().map_err(|e| format!("cannot read the working directory: {e}"))?,
	};
	let env: BTreeMap<OsString, OsString> = crate::launched(command).into_iter().collect();
	let key = (
		*hash.as_bytes(),
		cwd.clone(),
		env.get(OsStr::new("LD_LIBRARY_PATH")).cloned(),
	);
	if let Some(patch) = PATCHES.lock().expect("never poisoned").get(&key) {
		return Ok(patch.clone());
	}
	let sites = scan.sites.clone();
	if sites.len() > MAX_SITES {
		return Err(format!(
			"{} has {} rdtsc, rdtscp, rdrand and rdseed instructions, more than the {MAX_SITES} swole's preload can emulate",
			program.display(),
			sites.len()
		));
	}
	libraries(&program, &cwd, &env)?;
	let patch = Arc::new(Patch { sites });
	PATCHES.lock().expect("never poisoned").insert(key, patch.clone());
	Ok(patch)
}

/// Fails unless each site in a library `program` loads is one swole knows leaves a count as it
/// was: a copy of a system library would move `/proc/self/maps` and the libc the fingerprint names.
fn libraries(program: &Path, cwd: &Path, env: &BTreeMap<OsString, OsString>) -> Result<(), String> {
	let Some(loader) = crate::reuse::glibc_loader(program)? else {
		return Ok(());
	};
	let loader = std::fs::canonicalize(&loader).map_err(|e| format!("cannot resolve {loader}: {e}"))?;
	let mut list = crate::reuse::library_command(program, cwd, env);
	list.env_remove("LD_PRELOAD").env("LD_TRACE_LOADED_OBJECTS", "1");
	let mut refused = Vec::new();
	for path in crate::reuse::library_paths(&mut list, cwd)?
		.into_iter()
		.collect::<BTreeSet<_>>()
	{
		let path = PathBuf::from(path);
		let resolved = std::fs::canonicalize(&path).map_err(|e| format!("cannot resolve {}: {e}", path.display()))?;
		let library = if resolved == loader {
			Library::Loader
		} else if path.file_name().is_some_and(|name| name == "libc.so.6") {
			Library::Libc
		} else {
			Library::Other
		};
		let (_, scan) = scanned(&resolved)?;
		for site in &scan.sites {
			if !exempt(library, scan.symtab, site) {
				refused.push(format!("{} in {}", site.kind.name(), place(site)));
			}
		}
		if !refused.is_empty() {
			return Err(format!(
				"{} loads {}, which reads the CPU's time stamp counter or random number generator where swole \
				 cannot pin it ({}), so a count it reaches would not repeat",
				program.display(),
				path.display(),
				refused.join(", ")
			));
		}
	}
	Ok(())
}

/// Which system library a site is in, as [`exempt`] judges it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Library {
	/// The loader the executable names (`PT_INTERP`).
	Loader,
	/// glibc's `libc.so.6`.
	Libc,
	Other,
}

/// Whether a site leaves every count as it was. Only `rdtsc` ever does; `rdtscp`, `rdrand` and
/// `rdseed` never. The loader times its own start-up before any preload's constructor can install
/// a handler, but only `LD_DEBUG=statistics` prints what it read, and the arithmetic is the same
/// whatever it read. glibc's adaptive mutexes read the counter only to back off a lock another
/// thread holds, which a count other threads ran beside already samples: a site those functions
/// cover, under any of their aliases, and in a stripped libc, which names only what it exports and
/// so not its internal `__pthread_mutex_cond_lock`, also a site no exported symbol covers, while
/// one inside another exported function, such as `random`, still fails.
fn exempt(library: Library, symtab: bool, site: &Site) -> bool {
	if site.kind != Kind::Rdtsc {
		return false;
	}
	match library {
		Library::Loader => true,
		Library::Libc => {
			site.functions.iter().any(|function| {
				matches!(
					function.trim_start_matches('_'),
					"pthread_mutex_lock" | "pthread_mutex_cond_lock"
				)
			}) || !symtab && site.functions.is_empty()
		}
		Library::Other => false,
	}
}

/// Every `rdtsc`, `rdtscp`, `rdrand` and `rdseed` in the code of the ELF file `bytes`, found by
/// decoding each function from where its symbol or its unwind entry says it starts, never by
/// searching the bytes, so a constant that happens to hold one is left alone. A site counts only
/// when every function covering it decodes the same instruction there.
fn scan(bytes: &[u8]) -> Result<Scan, String> {
	let file = object::File::parse(bytes).map_err(|e| format!("cannot parse it as ELF: {e}"))?;
	let symtab = file.symbol_table().is_some();
	// Each executable section's address range and file offset.
	let code: Vec<(u64, u64, u64)> = file
		.sections()
		.filter(|section| section.kind() == SectionKind::Text)
		.filter_map(|section| {
			let (offset, size) = section.file_range()?;
			Some((section.address(), size.min(section.size()), offset))
		})
		.collect();
	// Each function's start and end, and each symbol's name with its range.
	let mut named: Vec<(u64, u64, String)> = Vec::new();
	let mut ranges = BTreeSet::new();
	for symbol in file.symbols().chain(file.dynamic_symbols()) {
		if symbol.kind() != SymbolKind::Text || symbol.size() == 0 {
			continue;
		}
		let (start, end) = (symbol.address(), symbol.address() + symbol.size());
		ranges.insert((start, end));
		if let Ok(name) = symbol.name() {
			named.push((start, end, name.split('@').next().unwrap_or(name).to_owned()));
		}
	}
	named.sort();
	named.dedup();
	ranges.extend(unwound(&file)?);
	// Only a symbol whose range holds the address names it: an unwind entry for unnamed code
	// after an exported function is not that function.
	let names = |address: u64| -> Vec<String> {
		let mut names: Vec<String> = named
			.iter()
			.take_while(|(start, _, _)| *start <= address)
			.filter(|(_, end, _)| address < *end)
			.map(|(_, _, name)| name.clone())
			.collect();
		names.dedup();
		names
	};
	// Each site's decoding by every range covering it, which must agree.
	let mut found: BTreeMap<u64, Site> = BTreeMap::new();
	let mut disputed = BTreeSet::new();
	let mut decoded: BTreeMap<u64, BTreeSet<u64>> = BTreeMap::new();
	for &(start, end) in &ranges {
		let Some(&(base, _, offset)) = code.iter().find(|(base, size, _)| start >= *base && end <= base + size) else {
			continue;
		};
		let from = (offset + (start - base)) as usize;
		let to = (offset + (end - base)) as usize;
		let Some(window) = bytes.get(from..to) else {
			continue;
		};
		let boundaries = decoded.entry(start).or_default();
		let mut decoder = Decoder::with_ip(64, window, start, DecoderOptions::NONE);
		for instruction in &mut decoder {
			let ip = instruction.ip();
			boundaries.insert(ip);
			let kind = match instruction.mnemonic() {
				Mnemonic::Rdtsc => Kind::Rdtsc,
				Mnemonic::Rdtscp => Kind::Rdtscp,
				Mnemonic::Rdrand => Kind::Rdrand,
				Mnemonic::Rdseed => Kind::Rdseed,
				_ => continue,
			};
			let (register, width) = match kind {
				Kind::Rdrand | Kind::Rdseed => {
					use iced_x86::Register;
					// Each width's sixteen registers are contiguous in iced's numbering.
					let register = instruction.op0_register();
					let at = register as u32;
					let (first, width) = [(Register::AX, 2), (Register::EAX, 4), (Register::RAX, 8)]
						.into_iter()
						.find(|&(first, _)| (first as u32..first as u32 + 16).contains(&at))
						.ok_or_else(|| format!("{} at {ip:#x} writes {register:?}", kind.name()))?;
					((at - first as u32) as u8, width)
				}
				_ => (0, 0),
			};
			let site = Site {
				vaddr: ip,
				offset: offset + (ip - base),
				len: instruction.len(),
				kind,
				register,
				width,
				functions: names(ip),
			};
			match found.get(&ip) {
				Some(seen) if *seen != site => {
					disputed.insert(ip);
				}
				Some(_) => {}
				None => {
					found.insert(ip, site);
				}
			}
		}
	}
	// A range that covers a site without an instruction starting there decodes something else.
	for (&start, boundaries) in &decoded {
		let end = ranges
			.range((start, 0)..)
			.take_while(|(s, _)| *s == start)
			.map(|(_, e)| *e)
			.max()
			.unwrap_or(start);
		for &ip in found.range(start..end).map(|(ip, _)| ip) {
			if !boundaries.contains(&ip) {
				disputed.insert(ip);
			}
		}
	}
	if let Some(ip) = disputed.first() {
		return Err(format!(
			"the functions covering {ip:#x} decode it differently, so swole cannot tell whether it holds {}",
			found[ip].kind.name()
		));
	}
	Ok(Scan {
		sites: found.into_values().collect(),
		symtab,
	})
}

/// Each function range the `.eh_frame` unwind entries cover.
fn unwound(file: &object::File) -> Result<Vec<(u64, u64)>, String> {
	use gimli::UnwindSection;
	let Some(section) = file.section_by_name(".eh_frame") else {
		return Ok(Vec::new());
	};
	let data = section
		.uncompressed_data()
		.map_err(|e| format!("cannot read .eh_frame: {e}"))?;
	let eh_frame = gimli::EhFrame::new(&data, gimli::LittleEndian);
	let mut bases = gimli::BaseAddresses::default().set_eh_frame(section.address());
	if let Some(text) = file.section_by_name(".text") {
		bases = bases.set_text(text.address());
	}
	if let Some(hdr) = file.section_by_name(".eh_frame_hdr") {
		bases = bases.set_eh_frame_hdr(hdr.address());
	}
	let mut ranges = Vec::new();
	let mut entries = eh_frame.entries(&bases);
	while let Some(entry) = entries.next().map_err(|e| format!("cannot read .eh_frame: {e}"))? {
		if let gimli::CieOrFde::Fde(partial) = entry {
			let fde = partial
				.parse(|section, bases, offset| section.cie_from_offset(bases, offset))
				.map_err(|e| format!("cannot read .eh_frame: {e}"))?;
			if fde.len() > 0 {
				ranges.push((fde.initial_address(), fde.initial_address() + fde.len()));
			}
		}
	}
	Ok(ranges)
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn finds_each_instruction_with_its_length_and_register() {
		let bytes = std::fs::read(std::env::current_exe().unwrap()).unwrap();
		// This test binary links no rdrand of its own, but its rdtsc reads must decode.
		let found = scan(&bytes).unwrap();
		assert!(found.symtab);
		for site in &found.sites {
			let at = site.offset as usize;
			let code = &bytes[at..at + site.len];
			match site.kind {
				Kind::Rdtsc => assert_eq!(&code[code.len() - 2..], [0x0f, 0x31]),
				Kind::Rdtscp => assert_eq!(&code[code.len() - 3..], [0x0f, 0x01, 0xf9]),
				Kind::Rdrand | Kind::Rdseed => assert!(code.windows(2).any(|w| w == [0x0f, 0xc7])),
			}
		}
		// Inlined into it, or in core's `_rdtsc` where a debug build calls it.
		assert!(
			found
				.sites
				.iter()
				.any(|site| site.kind == Kind::Rdtsc && site.functions.iter().any(|name| name.contains("rdtsc"))),
			"{:?}",
			found.sites
		);
	}

	#[inline(never)]
	#[unsafe(no_mangle)]
	extern "C" fn rdtsc_for_test() -> u64 {
		// SAFETY: rdtsc reads a counter and has no other effect.
		unsafe { std::arch::x86_64::_rdtsc() }
	}

	/// A copy of this test binary at one path, scanned, then stripped in place and scanned again:
	/// the second scan sees the new contents, a stripped file, whose internal code no symbol names.
	#[test]
	fn rescans_a_file_rewritten_at_its_path_and_names_no_code_a_stripped_file_hides() {
		let dir = std::env::temp_dir().join(format!("swole-patch-{}", std::process::id()));
		std::fs::create_dir_all(&dir).unwrap();
		let path = dir.join("bench");
		std::fs::copy(std::env::current_exe().unwrap(), &path).unwrap();
		let (before, full) = scanned(&path).unwrap();
		assert!(full.symtab);
		let status = Command::new("strip").arg(&path).status().unwrap();
		assert!(status.success());
		let (after, stripped) = scanned(&path).unwrap();
		assert_ne!(before, after);
		assert!(!stripped.symtab);
		let site = |scan: &Scan| {
			scan.sites
				.iter()
				.find(|site| site.kind == Kind::Rdtsc)
				.map(|site| (site.vaddr, site.functions.clone()))
				.unwrap()
		};
		let (at, named) = site(&full);
		assert!(!named.is_empty());
		assert_eq!(site(&stripped), (at, Vec::new()));
		std::fs::remove_dir_all(&dir).unwrap();
		std::hint::black_box(rdtsc_for_test());
	}

	fn at(kind: Kind, functions: &[&str]) -> Site {
		Site {
			vaddr: 0x1000,
			offset: 0,
			len: 2,
			kind,
			register: 0,
			width: 0,
			functions: functions.iter().map(|name| (*name).to_owned()).collect(),
		}
	}

	#[test]
	fn exempts_only_the_loaders_and_glibcs_mutex_rdtsc() {
		use Library::*;
		// The loader's rdtsc anywhere, named or stripped, but no other instruction.
		assert!(exempt(Loader, false, &at(Kind::Rdtsc, &[])));
		assert!(exempt(Loader, true, &at(Kind::Rdtsc, &["_dl_relocate_object"])));
		for kind in [Kind::Rdtscp, Kind::Rdrand, Kind::Rdseed] {
			assert!(!exempt(Loader, false, &at(kind, &[])));
			assert!(!exempt(Libc, false, &at(kind, &[])));
			assert!(!exempt(Libc, true, &at(kind, &["__pthread_mutex_lock"])));
		}
		// A libc with its symbols: the mutexes alone, under any alias.
		assert!(exempt(Libc, true, &at(Kind::Rdtsc, &["___pthread_mutex_lock"])));
		assert!(exempt(
			Libc,
			true,
			&at(Kind::Rdtsc, &["pthread_mutex_lock", "__pthread_mutex_lock"])
		));
		assert!(exempt(Libc, true, &at(Kind::Rdtsc, &["__pthread_mutex_cond_lock"])));
		assert!(!exempt(Libc, true, &at(Kind::Rdtsc, &["pthread_mutex_unlock"])));
		assert!(!exempt(Libc, true, &at(Kind::Rdtsc, &[])));
		// A stripped libc: the exported mutexes, and internal code no export covers, but no other
		// exported function.
		assert!(exempt(Libc, false, &at(Kind::Rdtsc, &[])));
		assert!(exempt(Libc, false, &at(Kind::Rdtsc, &["pthread_mutex_lock"])));
		assert!(!exempt(Libc, false, &at(Kind::Rdtsc, &["random"])));
		// Any other library, never.
		assert!(!exempt(Other, false, &at(Kind::Rdtsc, &[])));
		assert!(!exempt(Other, true, &at(Kind::Rdtsc, &["pthread_mutex_lock"])));
	}

	#[test]
	fn writes_the_table_the_preload_reads() {
		let site = |vaddr, kind, len, register, width| Site {
			vaddr,
			offset: 0,
			len,
			kind,
			register,
			width,
			functions: Vec::new(),
		};
		let patch = Patch {
			sites: vec![site(0x1a2b, Kind::Rdtsc, 2, 0, 0), site(0x30, Kind::Rdrand, 5, 9, 2)],
		};
		assert_eq!(patch.table(), "1a2b:0:2:0:0,30:2:5:9:2");
	}
}
