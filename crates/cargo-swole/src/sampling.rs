//! `swole inspect --native`'s `cycles:pp` sampling, resolving each sample's instruction pointer
//! against the executable or library mapped there, inlined frames included. Intel PEBS contributes
//! its period in cycles and AMD IBS its op's tag-to-complete latency, decoded from the raw
//! `IbsOpData`.
//!
//! swole opens a sampling event for each CPU the benchmark runs on in its process, just before it
//! `exec`s, as it opens counters, and hands each to itself over a socket, so it reads their ring
//! buffers while the target holds none. The harness starts and stops every event its process owns
//! around exactly what its clock brackets, so setup, steps, and inputs built between calls stay out
//! of a profile as they stay out of a time.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;

use addr2line::LookupContinuation as _;

use crate::elf::{PagedFile, PagedSection};
use crate::perf::Sampler;
use crate::profile::{Function, object};

/// The address and size of an ELF symbol entry.
pub(crate) trait SymbolInterval {
	fn interval(&self) -> (u64, u64);
}

impl SymbolInterval for (u64, u64) {
	fn interval(&self) -> (u64, u64) {
		*self
	}
}

impl<T> SymbolInterval for (u64, u64, T) {
	fn interval(&self) -> (u64, u64) {
		(self.0, self.1)
	}
}

impl SymbolInterval for (u64, u64, u32, u32) {
	fn interval(&self) -> (u64, u64) {
		(self.0, self.1)
	}
}

/// A disjoint address index, preferring the innermost symbol when ELF intervals overlap.
#[derive(Clone, Debug, Default)]
pub(crate) struct SymbolIndex {
	segments: Vec<(u64, u64, usize)>,
	points: BTreeMap<u64, (u64, usize)>,
}

impl SymbolIndex {
	pub(crate) fn is_empty(&self) -> bool {
		self.segments.is_empty() && self.points.is_empty()
	}

	pub(crate) fn lookup(&self, address: u64) -> Option<usize> {
		let i = self.segments.partition_point(|&(start, _, _)| start <= address);
		let segment = i
			.checked_sub(1)
			.and_then(|i| self.segments.get(i))
			.filter(|&&(_, end, _)| address < end);
		match (segment, self.points.get(&address)) {
			(Some(&(start, _, _)), Some(&(point_start, point))) if point_start > start => Some(point),
			(Some(&(_, _, index)), _) => Some(index),
			(None, Some(&(_, point))) => Some(point),
			(None, None) => None,
		}
	}
}

pub(crate) fn symbol_index<T: SymbolInterval>(symbols: &[T]) -> SymbolIndex {
	let mut events: Vec<(u64, bool, usize)> = Vec::with_capacity(symbols.len() * 2);
	let mut points = BTreeMap::new();
	for (index, symbol) in symbols.iter().enumerate() {
		let (start, size) = symbol.interval();
		let Some(end) = start.checked_add(size).filter(|&end| end > start) else {
			if size == 0 {
				points.insert(start, (start, index));
			}
			continue;
		};
		events.push((start, true, index));
		events.push((end, false, index));
	}
	// Process ends (false) before starts (true) at each coordinate boundary.
	events.sort_unstable_by_key(|&(pos, added, _)| (pos, added));
	let mut active = BTreeSet::new();
	let mut segments: Vec<(u64, u64, usize)> = Vec::new();
	let mut i = 0;
	while i < events.len() {
		let start = events[i].0;
		while i < events.len() && events[i].0 == start {
			let (_, added, index) = events[i];
			let sym_start = symbols[index].interval().0;
			if added {
				active.insert((sym_start, index));
			} else {
				active.remove(&(sym_start, index));
			}
			i += 1;
		}
		let Some(&(end, _, _)) = events.get(i) else { break };
		if let Some(&(_, index)) = active.iter().next_back() {
			if segments
				.last()
				.is_some_and(|&(_, prior_end, prior)| prior == index && prior_end == start)
			{
				segments.last_mut().expect("segment exists").1 = end;
			} else {
				segments.push((start, end, index));
			}
		}
	}
	SymbolIndex { segments, points }
}

pub(crate) fn symbol<'a, T>(symbols: &'a [T], index: &SymbolIndex, address: u64) -> Option<&'a T> {
	index.lookup(address).and_then(|index| symbols.get(index))
}

/// What a profile's ring buffers held: user and kernel sample totals, and what was missed.
#[derive(Debug)]
pub struct Samples {
	sampler: Sampler,
	user: HashMap<u64, u64>,
	kernel: u64,
	count: u64,
	/// Samples the PMU could not record, which the kernel reports as lost.
	pub lost: u64,
	/// How often the kernel stopped sampling for a while, since interrupts came too fast.
	pub throttled: u64,
	/// How often swole's reading fell behind: a drain found a ring buffer full, which may have
	/// dropped samples unsaid, or the kernel reported samples dropped for want of room in one.
	pub filled: u64,
	/// The latency-weighted IBS samples that weigh nothing, since the hardware recorded no address or
	/// no consistent latency for their op.
	pub unweighed: u64,
}

impl Samples {
	/// Starts an empty collection for this sampler.
	pub fn new(sampler: Sampler) -> Self {
		Self {
			sampler,
			user: HashMap::new(),
			kernel: 0,
			count: 0,
			lost: 0,
			throttled: 0,
			filled: 0,
			unweighed: 0,
		}
	}

	/// Adds a sample at `ip`, in user space when `user`, standing for `period` cycles, with the
	/// PMU's `raw` data (past its size) when the sampler asked for it.
	#[cfg(target_os = "linux")]
	fn record(&mut self, ip: u64, user: bool, period: u64, raw: Option<&[u8]>) -> Result<(), String> {
		let weight = match self.sampler {
			Sampler::Pebs => period,
			Sampler::IbsLatency => {
				let raw = raw.ok_or("an IBS op sample carries no raw data, though asked to")?;
				ibs_latency(raw, ip)?.unwrap_or_else(|| {
					self.unweighed += 1;
					0
				})
			}
		};
		self.count += 1;
		if weight == 0 {
			return Ok(());
		}
		if user {
			*self.user.entry(ip).or_default() += weight;
		} else {
			self.kernel += weight;
		}
		Ok(())
	}

	/// How many samples it holds.
	pub fn count(&self) -> u64 {
		self.count
	}

	/// What took its samples, and so what each weighs.
	pub fn sampler(&self) -> Sampler {
		self.sampler
	}

	/// `sampler`'s samples of `user`'s instruction pointers and their weights, a sample each, and the
	/// kernel's.
	#[cfg(all(test, target_os = "linux", target_arch = "x86_64"))]
	pub(crate) fn of(sampler: Sampler, user: &[(u64, u64)], kernel: u64) -> Self {
		Self {
			user: user.iter().copied().collect(),
			kernel,
			count: user.len() as u64 + u64::from(kernel > 0),
			..Self::new(sampler)
		}
	}

	/// Where each of its samples lies, given the process's `/proc/<pid>/maps`: a site for each
	/// instruction pointer, and one for the kernel's.
	#[cfg(test)]
	pub fn locate(&self, maps: &str) -> Result<Vec<Site>, String> {
		self.locate_with_objects(maps).map(|(sites, _)| sites)
	}

	/// Resolves samples against `/proc/<pid>/maps` and returns the loaded ELF [`Object`]s so
	/// disassembly reuses the exact same open descriptors and parsed symbol tables.
	pub(crate) fn locate_with_objects(&self, maps: &str) -> Result<(Vec<Site>, HashMap<String, Object>), String> {
		let mappings = mappings(maps)?;
		let mut objects: HashMap<String, Option<Object>> = HashMap::new();
		let mut sites = Vec::new();
		if self.kernel > 0 {
			sites.push(Site::bare(function(KERNEL, "kernel"), self.kernel));
		}
		let mut user: Vec<_> = self.user.iter().collect();
		user.sort_unstable_by_key(|&(ip, _)| *ip);
		for (&ip, &weight) in user {
			let Some(mapping) = mapped(&mappings, ip) else {
				sites.push(Site::bare(function("[unmapped]", ""), weight));
				continue;
			};
			let shown = object(&mapping.path);
			if !objects.contains_key(&mapping.path) {
				let loaded = if mapping.path.starts_with('/') {
					Object::load(&mapping.path)?
				} else {
					None
				};
				objects.insert(mapping.path.clone(), loaded);
			}
			// A mapping of no file, such as `[vdso]`, names its samples itself.
			let Some(object) = objects.get(&mapping.path).and_then(Option::as_ref) else {
				let name = if mapping.path.starts_with('/') {
					"[unknown]"
				} else {
					&mapping.path
				};
				sites.push(Site {
					path: Some(mapping.path.clone()),
					..Site::bare(function(name, &shown), weight)
				});
				continue;
			};
			let found = object.locate(ip - mapping.start + mapping.offset)?;
			sites.push(Site {
				function: function(found.function.as_deref().unwrap_or("[unknown]"), &shown),
				path: Some(mapping.path.clone()),
				address: found.address,
				line: found.line,
				symbol: found.symbol,
				cycles: weight,
			});
		}
		let loaded = objects
			.into_iter()
			.filter_map(|(path, obj)| obj.map(|obj| (path, obj)))
			.collect();
		Ok((sites, loaded))
	}
}

/// One sampled instruction pointer, or the kernel's samples, and what its samples stand for.
#[derive(Clone, Debug, PartialEq)]
pub struct Site {
	/// The function it counts in.
	pub function: Function,
	/// The file mapped there, as the kernel names it, such as `[vdso]` for one of no file.
	pub path: Option<String>,
	/// Its virtual address in that ELF file.
	pub address: Option<u64>,
	/// Its source file and line, as [`Object::locate`] finds them.
	pub line: Option<(String, u64)>,
	/// The symbol whose bytes hold it: its address, size, and demangled name.
	pub symbol: Option<(u64, u64, String)>,
	/// The cycles its samples stand for.
	pub cycles: u64,
}

impl Site {
	/// A site that is no place in a file, such as the kernel's.
	fn bare(function: Function, cycles: u64) -> Self {
		Self {
			function,
			path: None,
			address: None,
			line: None,
			symbol: None,
			cycles,
		}
	}
}

/// What [`Object::locate`] finds at an offset.
#[derive(Debug, Default, PartialEq)]
pub(crate) struct Found {
	pub address: Option<u64>,
	pub function: Option<String>,
	pub line: Option<(String, u64)>,
	pub symbol: Option<(u64, u64, String)>,
}

fn function(name: &str, object: &str) -> Function {
	Function {
		name: name.to_owned(),
		object: object.to_owned(),
	}
}

/// An executable mapping of a process, as `/proc/<pid>/maps` lists it.
#[derive(Debug, PartialEq)]
pub(crate) struct Mapping {
	pub start: u64,
	pub end: u64,
	/// Where in its file it starts.
	pub offset: u64,
	/// Its file, or what the kernel calls an anonymous one, such as `[vdso]`.
	pub path: String,
}

/// The mapping of `mappings`, sorted by address, that holds `ip`.
pub(crate) fn mapped(mappings: &[Mapping], ip: u64) -> Option<&Mapping> {
	let i = mappings.partition_point(|mapping| mapping.end <= ip);
	mappings.get(i).filter(|mapping| mapping.start <= ip)
}

/// The executable mappings `/proc/<pid>/maps` lists, by address.
pub(crate) fn mappings(maps: &str) -> Result<Vec<Mapping>, String> {
	let mut mappings = Vec::new();
	for line in maps.lines() {
		let malformed = || format!("/proc/<pid>/maps listed {line:?}");
		let mut fields = line.splitn(6, ' ');
		let (Some(range), Some(perms), Some(offset), Some(_dev), Some(_inode)) = (
			fields.next(),
			fields.next(),
			fields.next(),
			fields.next(),
			fields.next(),
		) else {
			return Err(malformed());
		};
		if !perms.contains('x') {
			continue;
		}
		let hex = |text: &str| u64::from_str_radix(text, 16).map_err(|_| malformed());
		let (start, end) = range.split_once('-').ok_or_else(malformed)?;
		let path = fields.next().unwrap_or_default().trim_start();
		let path = if path.is_empty() { "[anonymous]" } else { path };
		mappings.push(Mapping {
			start: hex(start)?,
			end: hex(end)?,
			offset: hex(offset)?,
			path: path.to_owned(),
		});
	}
	mappings.sort_by_key(|mapping| mapping.start);
	Ok(mappings)
}

type DwoCache = RefCell<HashMap<(addr2line::gimli::DwoId, PathBuf), Option<crate::elf::LoadedDwo>>>;

/// An ELF file, its symbols and debug info, and where each of its loaded segments lies in it,
/// opened once through a buffered, identity-verified [`PagedFile`].
pub(crate) struct Object {
	file: Rc<PagedFile>,
	context: Option<addr2line::Context<PagedSection>>,
	dwo_cache: DwoCache,
	/// Each loaded segment's offset and size in the file, and its address.
	segments: Vec<(u64, u64, u64)>,
	/// Contiguous arena holding raw (mangled) names referenced by `symbols`, `symbol_map`, and `imports`.
	strings: Rc<str>,
	/// Each function symbol's `(address, size, name_offset, name_len)`, sorted by address:
	/// the symbol table's, or without one, the dynamic symbols'.
	symbols: Vec<(u64, u64, u32, u32)>,
	index: SymbolIndex,
	/// Sorted `SymbolMap` entries `(address, size, name_offset, name_len)` for fallback lookup and disassembly.
	symbol_map: Vec<(u64, u64, u32, u32)>,
	/// Imported GOT slots and PLT entries `(address, name_offset, name_len, is_plt)`.
	imports: Vec<(u64, u32, u32, bool)>,
	/// Executable sections `vaddr -> (file_offset, file_size)` for on-demand disassembly reads.
	executable_sections: BTreeMap<u64, (u64, u64)>,
	text_size: Option<u64>,
	architecture: object::Architecture,
}

impl Object {
	/// Opens the ELF file at `path` once. Returns `Ok(None)` when `path` cannot be opened or is
	/// not an ELF file; returns `Err` when an ELF file is truncated, corrupt, or modified while
	/// being read.
	pub(crate) fn load(path: &str) -> Result<Option<Self>, String> {
		use object::{Object as _, ObjectSection as _, ObjectSegment as _, ObjectSymbol as _};
		let Ok(file) = PagedFile::open(Path::new(path)) else {
			return Ok(None);
		};
		if !file.is_elf()? {
			return Ok(None);
		}
		let cache = file.read_cache();
		let parsed = object::File::parse(&cache).map_err(|e| {
			file.verify()
				.err()
				.unwrap_or_else(|| format!("{path} is not a valid ELF file: {e}"))
		})?;
		if parsed.format() != object::BinaryFormat::Elf {
			return Ok(None);
		}
		let architecture = parsed.architecture();
		let text_size = parsed.section_by_name(".text").map(|s| s.size());
		let segments = parsed
			.segments()
			.map(|segment| {
				let (offset, size) = segment.file_range();
				(offset, size, segment.address())
			})
			.collect();
		let mut strings = String::new();
		let table = if parsed.symbol_table().is_some() {
			parsed.symbols()
		} else {
			parsed.dynamic_symbols()
		};
		let mut symbols: Vec<(u64, u64, u32, u32)> = Vec::new();
		for symbol in table {
			if symbol.kind() == object::SymbolKind::Text
				&& symbol.size() > 0
				&& let Ok(name) = symbol.name()
				&& let (Ok(off), Ok(len)) = (u32::try_from(strings.len()), u32::try_from(name.len()))
			{
				strings.push_str(name);
				symbols.push((symbol.address(), symbol.size(), off, len));
			}
		}
		symbols.sort_unstable_by(|a, b| {
			let na = &strings[a.2 as usize..a.2 as usize + a.3 as usize];
			let nb = &strings[b.2 as usize..b.2 as usize + b.3 as usize];
			(a.0, a.1, na).cmp(&(b.0, b.1, nb))
		});
		let index = symbol_index(&symbols);
		let raw_map = parsed.symbol_map();
		let mut symbol_map = Vec::with_capacity(raw_map.symbols().len());
		for s in raw_map.symbols() {
			let name = s.name();
			if let (Ok(off), Ok(len)) = (u32::try_from(strings.len()), u32::try_from(name.len())) {
				strings.push_str(name);
				symbol_map.push((s.address(), s.size(), off, len));
			}
		}
		let (imports, executable_sections) =
			crate::inspect::collect_imports(&parsed, Path::new(path), &mut strings, &symbol_map)?;
		let context = crate::elf::dwarf_context(&parsed, &file)?;
		file.verify()?;
		Ok(Some(Self {
			file,
			context,
			dwo_cache: RefCell::new(HashMap::new()),
			segments,
			strings: Rc::from(strings),
			symbols,
			index,
			symbol_map,
			imports,
			executable_sections,
			text_size,
			architecture,
		}))
	}

	pub(crate) fn file(&self) -> Rc<PagedFile> {
		Rc::clone(&self.file)
	}

	pub(crate) fn strings(&self) -> Rc<str> {
		Rc::clone(&self.strings)
	}

	pub(crate) fn symbol_map(&self) -> &[(u64, u64, u32, u32)] {
		&self.symbol_map
	}

	pub(crate) fn imports(&self) -> &[(u64, u32, u32, bool)] {
		&self.imports
	}

	pub(crate) fn executable_sections(&self) -> &BTreeMap<u64, (u64, u64)> {
		&self.executable_sections
	}

	pub(crate) fn text_size(&self) -> Option<u64> {
		self.text_size
	}

	pub(crate) fn architecture(&self) -> object::Architecture {
		self.architecture
	}

	fn raw_name(&self, off: u32, len: u32) -> &str {
		let start = off as usize;
		&self.strings[start..start + len as usize]
	}

	fn find_symbol(&self, probe: u64) -> Option<&str> {
		let idx = match self.symbol_map.binary_search_by_key(&probe, |&(addr, ..)| addr) {
			Ok(idx) => idx,
			Err(idx) => idx.checked_sub(1)?,
		};
		let &(addr, size, off, len) = self.symbol_map.get(idx)?;
		if size == 0 || probe.wrapping_sub(addr) < size {
			Some(self.raw_name(off, len))
		} else {
			None
		}
	}

	fn load_dwo(
		&self,
		load: addr2line::SplitDwarfLoad<PagedSection>,
	) -> Result<Option<Arc<addr2line::gimli::Dwarf<PagedSection>>>, String> {
		use addr2line::gimli::Reader as _;
		let mut path = PathBuf::new();
		if let Some(dir) = load.comp_dir.as_ref() {
			let Ok(bytes) = dir.to_slice() else {
				self.file.verify()?;
				return Ok(None);
			};
			let Some(part) = bytes_to_path(&bytes) else {
				return Ok(None);
			};
			path.push(part);
		}
		let Some(file) = load.path.as_ref() else {
			return Ok(None);
		};
		let Ok(bytes) = file.to_slice() else {
			self.file.verify()?;
			return Ok(None);
		};
		let Some(part) = bytes_to_path(&bytes) else {
			return Ok(None);
		};
		path.push(part);
		let key = (load.dwo_id, path.clone());
		if let Some(cached) = self.dwo_cache.borrow().get(&key) {
			if let Some((dwo_file, dwarf)) = cached {
				dwo_file.verify()?;
				return Ok(Some(Arc::clone(dwarf)));
			}
			return Ok(None);
		}
		let loaded = crate::elf::load_dwo(&path, load.dwo_id, &load.parent)?;
		let dwarf = loaded.as_ref().map(|(_, dwarf)| Arc::clone(dwarf));
		self.dwo_cache.borrow_mut().insert(key, loaded);
		Ok(dwarf)
	}

	fn verify_files(&self) -> Result<(), String> {
		self.file.verify()?;
		for (dwo_file, _) in self.dwo_cache.borrow().values().flatten() {
			dwo_file.verify()?;
		}
		Ok(())
	}

	/// The address `offset` in the file loads at.
	fn address(&self, offset: u64) -> Option<u64> {
		let &(start, _, address) = self
			.segments
			.iter()
			.find(|&&(start, size, _)| (start..start + size).contains(&offset))?;
		Some(offset - start + address)
	}

	/// What is at `offset` in the file: its address, and the innermost frame inlined there that is
	/// not Rust's standard library's, whose generic helpers belong to the code that called them, or
	/// the outermost when every frame is, else the symbol there, with that frame's source line; and
	/// the symbol whose bytes hold it.
	pub(crate) fn locate(&self, offset: u64) -> Result<Found, String> {
		self.verify_files()?;
		let Some(probe) = self.address(offset) else {
			return Ok(Found::default());
		};
		let symbol_entry = symbol(&self.symbols, &self.index, probe);
		let symbol = symbol_entry.map(|&(address, size, off, len)| (address, size, demangle(self.raw_name(off, len))));
		let enclosing = symbol_entry
			.map(|&(_, _, off, len)| self.raw_name(off, len))
			.or_else(|| self.find_symbol(probe));
		let mut found = Found {
			address: Some(probe),
			symbol,
			..Found::default()
		};
		if let Some(context) = &self.context {
			let mut lookup = context.find_frames(probe);
			let frames = loop {
				match lookup {
					addr2line::LookupResult::Output(output) => break output,
					addr2line::LookupResult::Load { load, continuation } => {
						let dwo = self.load_dwo(load)?;
						lookup = continuation.resume(dwo);
					}
				}
			};
			self.verify_files()?;
			if let Ok(mut frames) = frames {
				let mut outermost = None;
				let mut current = frames.next();
				while let Ok(Some(frame)) = current {
					let next = frames.next();
					let is_outermost = matches!(next, Ok(None));
					let location = frame.location.as_ref();
					let line =
						location.and_then(|location| Some((location.file?.to_owned(), u64::from(location.line?))));
					// A line table's row with no function around it, as assembly has, still says where it is.
					let Some(name) = frame.function.as_ref().and_then(|name| name.raw_name().ok()) else {
						found.line = found.line.or(line);
						current = next;
						continue;
					};
					if !location.and_then(|location| location.file).is_some_and(standard) {
						found.function = Some(if is_outermost {
							qualified(&name, enclosing)
						} else {
							demangle(&name)
						});
						found.line = line;
						self.verify_files()?;
						return Ok(found);
					}
					outermost = Some((name.into_owned(), line, is_outermost));
					current = next;
				}
				self.verify_files()?;
				if let Some((name, line, is_outermost)) = outermost {
					found.function = Some(if is_outermost {
						qualified(&name, enclosing)
					} else {
						demangle(&name)
					});
					found.line = line;
					return Ok(found);
				}
			}
		}
		self.verify_files()?;
		found.function = self.find_symbol(probe).map(demangle);
		Ok(found)
	}
}

fn bytes_to_path(bytes: &[u8]) -> Option<PathBuf> {
	#[cfg(unix)]
	{
		use std::os::unix::ffi::OsStrExt as _;
		Some(PathBuf::from(std::ffi::OsStr::from_bytes(bytes)))
	}
	#[cfg(not(unix))]
	{
		std::str::from_utf8(bytes).ok().map(PathBuf::from)
	}
}

/// Whether the source file `path` is Rust's standard library's, or a crate it vendors: as
/// rustc remaps the sources of a standard library it ships, or as a toolchain built from source,
/// such as Nix's, finds them under its own `rustlib`.
fn standard(path: &str) -> bool {
	path.starts_with("/rustc/") || path.starts_with("/rust/deps/") || path.contains("/lib/rustlib/src/rust/")
}

/// Where IBS op's raw data holds `IbsOpRip` and `IbsOpData`: past the capabilities' `u32` and
/// `IbsOpCtl`, as the kernel's driver writes them in order.
#[cfg(target_os = "linux")]
const IBS_OP_RIP: usize = 12;
#[cfg(target_os = "linux")]
const IBS_OP_DATA: usize = 20;
/// `IbsOpData`'s bit saying `IbsOpRip` is not the op's.
#[cfg(target_os = "linux")]
const IBS_RIP_INVALID: u64 = 1 << 38;

/// The tag-to-complete latency in cycles of the IBS op whose raw data, past its size, is `raw`,
/// and whose sample's instruction pointer is `ip`: `IbsOpData`'s tag-to-retire cycles (bits 31:16)
/// less its completion-to-retire ones (15:0), the cycles the op spent from dispatch until its result
/// was ready, waiting on operands included. None when the hardware did not record the op's address,
/// as `IbsRipInvalid` says, so the kernel took the sample's from where its interrupt landed, or when
/// its 16-bit counters say it completed after it retired, as one that outlasts them may. Data too
/// short to hold both registers, or whose valid `IbsOpRip` is not the sample's instruction pointer,
/// is misread, and fails.
#[cfg(target_os = "linux")]
pub(crate) fn ibs_latency(raw: &[u8], ip: u64) -> Result<Option<u64>, String> {
	let register = |at: usize| {
		raw.get(at..at + 8)
			.map(|bytes| u64::from_ne_bytes(bytes.try_into().expect("8 bytes")))
			.ok_or(format!(
				"an IBS op sample's raw data holds {} bytes, too few for IbsOpRip and IbsOpData",
				raw.len()
			))
	};
	let (rip, data) = (register(IBS_OP_RIP)?, register(IBS_OP_DATA)?);
	if data & IBS_RIP_INVALID != 0 {
		return Ok(None);
	}
	if rip != ip {
		return Err(format!(
			"an IBS op sample at {ip:#x} carries IbsOpRip {rip:#x} and IbsOpData {data:#x}, which swole cannot \
			 read as its op's"
		));
	}
	let tag_to_retire = (data >> 16) & 0xffff;
	let complete_to_retire = data & 0xffff;
	Ok(tag_to_retire.checked_sub(complete_to_retire))
}

/// A Rust symbol's path without its hash, or any other name without the version a shared
/// library's dynamic symbol carries, such as `pthread_create@@GLIBC_2.34`.
pub(crate) fn demangle(name: &str) -> String {
	let name = name.split('@').next().unwrap_or(name);
	rustc_demangle::try_demangle(name).map_or_else(|_| name.to_owned(), |name| format!("{name:#}"))
}

/// Restores a Rust symbol-table path when line-tables-only DWARF has only a short source name.
fn qualified(name: &str, enclosing: Option<&str>) -> String {
	if rustc_demangle::try_demangle(name).is_err()
		&& let Some(symbol) = enclosing
		&& let Ok(demangled) = rustc_demangle::try_demangle(symbol.split('@').next().unwrap_or(symbol))
	{
		return format!("{demangled:#}");
	}
	demangle(name)
}

/// The function a sample in the kernel counts as.
const KERNEL: &str = "[kernel]";

#[cfg(target_os = "linux")]
pub use linux::{Ring, arm};

#[cfg(test)]
pub(crate) mod tests {
	use super::*;

	// A function with no line table, as `global_asm!` writes one: `lea` (4 bytes), then `ret`.
	#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
	std::arch::global_asm!(
		".globl swole_profile_bare",
		".type swole_profile_bare, @function",
		"swole_profile_bare:",
		"lea rax, [rdi + 1]",
		"ret",
		".size swole_profile_bare, . - swole_profile_bare",
	);

	#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
	unsafe extern "C" {
		fn swole_profile_bare(n: u64) -> u64;
		/// libc's, which a shared object maps.
		fn getpid() -> i32;
	}

	/// The address of `swole_profile_bare`'s `ret`, and of libc's `getpid`, each called once.
	#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
	pub(crate) fn bare_and_library() -> (u64, u64) {
		// SAFETY: each reads its argument alone, or nothing.
		assert_eq!(unsafe { swole_profile_bare(1) }, 2);
		// SAFETY: getpid has no preconditions.
		assert!(unsafe { getpid() } > 0);
		(swole_profile_bare as *const () as u64 + 4, getpid as *const () as u64)
	}

	#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
	#[test]
	fn locates_code_with_no_line_table_and_a_shared_objects() {
		let (bare, library) = bare_and_library();
		let maps = std::fs::read_to_string("/proc/self/maps").unwrap();
		let sites = Samples::of(Sampler::Pebs, &[(bare, 7), (library, 5)], 0)
			.locate(&maps)
			.unwrap();
		let site = |cycles| sites.iter().find(|site| site.cycles == cycles).unwrap();
		// Named by its symbol, with no line, at its address in the executable's ELF file.
		let asm = site(7);
		assert_eq!(asm.function.name, "swole_profile_bare");
		assert_eq!(asm.line, None);
		let (start, size, name) = asm.symbol.clone().unwrap();
		assert_eq!((size, name.as_str()), (5, "swole_profile_bare"));
		assert_eq!(asm.address, Some(start + 4));
		let exe = std::fs::canonicalize(std::env::current_exe().unwrap()).unwrap();
		assert_eq!(asm.path.as_deref(), exe.to_str());
		// A shared object's, by its dynamic symbols, at its address in the library's ELF file.
		let libc = site(5);
		assert_eq!(libc.function.object, "libc.so.6", "{libc:?}");
		assert!(libc.function.name.contains("getpid"), "{libc:?}");
		let (start, _, name) = libc.symbol.clone().unwrap();
		assert!(name.contains("getpid"), "{libc:?}");
		assert_eq!(libc.address, Some(start), "{libc:?}");
		assert!(libc.address.unwrap() < library, "{libc:?}");
	}

	#[cfg(target_os = "linux")]
	#[test]
	fn checks_only_the_scheduling_after_the_warm_up() {
		let times = |enabled, running| Times { enabled, running };
		// Another session held the PMU for half the warm-up, then left: the rest ran in full.
		let warm = [times(100, 50), times(100, 100)];
		assert_eq!(
			least_scheduled(&warm, &[times(1100, 1050), times(1100, 1100)]),
			Some(1.0)
		);
		// Held after the warm-up instead: the least share of what followed fails it.
		assert_eq!(
			least_scheduled(&warm, &[times(1100, 550), times(1100, 1100)]),
			Some(0.5)
		);
		// An event enabled for none of it says nothing; none enabled at all is none.
		assert_eq!(least_scheduled(&warm, &[times(100, 50), times(300, 250)]), Some(0.75));
		assert_eq!(least_scheduled(&warm, &warm), None);
	}

	#[test]
	fn reads_the_executable_mappings_by_address() {
		let maps = "7f00-7f80 r-xp 00001000 fd:01 42 /usr/lib/lib c.so\n\
		            5000-6000 r--p 00000000 fd:01 7 /bin/x\n\
		            6000-7000 r-xp 00001000 fd:01 7 /bin/x\n\
		            ff00-ff10 r-xp 00000000 00:00 0                          [vdso]\n\
		            a000-b000 rwxp 00000000 00:00 0\n";
		assert_eq!(
			mappings(maps).unwrap(),
			[
				Mapping {
					start: 0x6000,
					end: 0x7000,
					offset: 0x1000,
					path: "/bin/x".to_owned()
				},
				Mapping {
					start: 0x7f00,
					end: 0x7f80,
					offset: 0x1000,
					path: "/usr/lib/lib c.so".to_owned()
				},
				Mapping {
					start: 0xa000,
					end: 0xb000,
					offset: 0,
					path: "[anonymous]".to_owned()
				},
				Mapping {
					start: 0xff00,
					end: 0xff10,
					offset: 0,
					path: "[vdso]".to_owned()
				},
			]
		);
		assert!(mappings("6000-x r-xp 0 fd:01 7 /bin/x\n").is_err());
		assert!(mappings("6000-7000 r-xp\n").is_err());
	}

	#[test]
	fn names_an_object_by_its_file_less_cargos_hash() {
		assert_eq!(object("[vdso]"), "[vdso]");
		assert!(standard(
			"/rustc/90b35a6239c3d8bdabc530a6a0816f7ff89a0aaf/library/core/src/hint.rs"
		));
		assert!(standard(
			"/nix/store/x-rust-1.98.1/lib/rustlib/src/rust/library/core/src/hint.rs"
		));
		assert!(!standard("/home/me/repo/benches/spin.rs"));
	}

	#[test]
	fn resolves_nested_symbols_after_the_inner_one_ends() {
		let symbols = [(0x100, 0x40, "outer"), (0x120, 0x10, "inner")];
		let index = symbol_index(&symbols);
		assert_eq!(symbol(&symbols, &index, 0x124), Some(&symbols[1]));
		assert_eq!(symbol(&symbols, &index, 0x134), Some(&symbols[0]));
		assert_eq!(symbol(&symbols, &index, u64::MAX), None);
	}

	#[cfg(target_os = "linux")]
	#[inline(never)]
	fn marker(n: u64) -> u64 {
		std::hint::black_box(n).wrapping_mul(3)
	}

	#[cfg(target_os = "linux")]
	#[test]
	fn locates_its_own_functions_and_the_kernel() {
		assert_eq!(marker(1), 3);
		let ip = marker as *const () as u64;
		let maps = std::fs::read_to_string("/proc/self/maps").unwrap();
		let mut samples = Samples::new(Sampler::Pebs);
		samples.record(ip + 1, true, 300, None).unwrap();
		samples.record(16, true, 20, None).unwrap();
		samples.record(0xffff_ffff_8100_0000, false, 100, None).unwrap();
		let exe = std::env::current_exe().unwrap();
		let object = super::object(exe.to_str().unwrap());
		let mut found: Vec<(Function, u64)> = samples
			.locate(&maps)
			.unwrap()
			.into_iter()
			.map(|site| (site.function, site.cycles))
			.collect();
		found.sort();
		let mut expected = vec![
			(function("cargo_swole::sampling::tests::marker", &object), 300),
			(function("[kernel]", "kernel"), 100),
			(function("[unmapped]", ""), 20),
		];
		expected.sort();
		assert_eq!(found, expected);
	}

	#[cfg(target_os = "linux")]
	#[test]
	fn locates_rust_paths_with_line_tables_only() {
		struct Scratch(std::path::PathBuf);
		impl Drop for Scratch {
			fn drop(&mut self) {
				let _ = std::fs::remove_dir_all(&self.0);
			}
		}

		let scratch = std::env::temp_dir().join(format!("swole-line-tables-{}", std::process::id()));
		std::fs::create_dir_all(&scratch).unwrap();
		let _scratch = Scratch(scratch.clone());
		let source = scratch.join("fixture.rs");
		let binary = scratch.join("fixture");
		std::fs::write(
			&source,
			"#[inline(never)] fn marker(n: u64) -> u64 { std::hint::black_box(n).wrapping_mul(3) }\nfn main() { std::hint::black_box(marker(1)); }\n",
		)
		.unwrap();
		let status = std::process::Command::new("rustc")
			.args(["-C", "debuginfo=line-tables-only", "-C", "opt-level=0"])
			.arg(&source)
			.arg("-o")
			.arg(&binary)
			.status()
			.unwrap();
		assert!(status.success());

		let object = Object::load(binary.to_str().unwrap()).unwrap().unwrap();
		let &(address, _, _, _) = object
			.symbols
			.iter()
			.find(|&&(_, _, off, len)| demangle(object.raw_name(off, len)).ends_with("::marker"))
			.unwrap();
		let offset = object
			.segments
			.iter()
			.find_map(|&(offset, size, base)| {
				(base..base + size)
					.contains(&address)
					.then_some(offset + address - base)
			})
			.unwrap();
		let found = object.locate(offset).unwrap();
		assert_eq!(found.function.as_deref(), Some("fixture::marker"));
		assert!(found.line.is_some());

		// Truncating a loaded ELF binary in place fails loudly on locate rather than raising SIGBUS.
		std::fs::OpenOptions::new()
			.write(true)
			.open(&binary)
			.unwrap()
			.set_len(64)
			.unwrap();
		let err = object.locate(offset).unwrap_err();
		assert!(err.contains("truncated") || err.contains("changed"), "{err}");

		// Opening a truncated ELF binary fails loudly instead of silently returning None.
		let err = Object::load(binary.to_str().unwrap()).err().unwrap();
		assert!(err.contains("not a valid ELF") || err.contains("truncated"), "{err}");
	}
}

#[cfg(target_os = "linux")]
/// How long a sampling event had been enabled, and of that, running on the PMU, in nanoseconds.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Times {
	pub enabled: u64,
	pub running: u64,
}

#[cfg(target_os = "linux")]
/// The least share of each event's enabled time between `before` and `after` that it ran, so time
/// spent before `before`, such as a warm-up's, neither fails nor excuses the rest; none when no
/// event was enabled in between.
fn least_scheduled(before: &[Times], after: &[Times]) -> Option<f64> {
	before
		.iter()
		.zip(after)
		.filter_map(|(before, after)| {
			let enabled = after.enabled.saturating_sub(before.enabled);
			let running = after.running.saturating_sub(before.running);
			(enabled > 0).then(|| running as f64 / enabled as f64)
		})
		.reduce(f64::min)
}

#[cfg(target_os = "linux")]
mod linux {
	use std::ffi::c_void;
	use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
	use std::sync::atomic::{AtomicU64, Ordering};

	use super::{Samples, Times};
	use crate::perf::{Sampler, Sampling};

	/// Pages of each CPU's ring buffer past its header page: 256 KiB, some 8,000 samples, or 2,400
	/// with IBS op's raw data, within the half MiB a CPU the kernel lets any user lock. A reader woken
	/// at a quarter of it has the rest to fill, a third of a second of one CPU's samples at 6 GHz, or a
	/// tenth with raw data, before a ring is full.
	const PAGES: usize = 64;

	/// The most descriptors one message hands over, well under the kernel's 253.
	const CHUNK: usize = 64;

	/// Has `command` open a profile's sampling event on each of `cpus` just before it `exec`s, where
	/// the target holds none of them, and hand each to swole, in the order of `cpus`: what receives
	/// them once it has run. Each opens between fork and exec, by system calls alone, closed on exec.
	pub fn arm(command: &mut std::process::Command, sampling: &Sampling, cpus: &[usize]) -> Result<Armed, String> {
		use std::os::unix::process::CommandExt;
		let sampling = sampling.clone();
		let mut pair = [0i32; 2];
		// SAFETY: `pair` holds the two descriptors the call writes.
		if unsafe { socketpair(AF_UNIX, SOCK_SEQPACKET | SOCK_CLOEXEC, 0, pair.as_mut_ptr()) } != 0 {
			return Err(format!(
				"cannot open a socket to hand perf events over: {}",
				std::io::Error::last_os_error()
			));
		}
		// SAFETY: the kernel returned two new descriptors, which nothing else owns.
		let (ours, theirs) = unsafe { (OwnedFd::from_raw_fd(pair[0]), OwnedFd::from_raw_fd(pair[1])) };
		let sender = theirs.as_raw_fd();
		let cpus: Vec<i32> = cpus.iter().map(|&cpu| cpu as i32).collect();
		let count = cpus.len();
		// Built before the fork, which the child only writes into.
		let mut control = vec![0u64; space(CHUNK) / 8];
		let mut fds = vec![0i32; CHUNK];
		// SAFETY: between fork and exec it makes only system calls, into buffers built before.
		unsafe {
			command.pre_exec(move || {
				for chunk in cpus.chunks(CHUNK) {
					for (fd, &cpu) in fds.iter_mut().zip(chunk) {
						*fd = sampling.open(cpu)?;
					}
					send(sender, &fds[..chunk.len()], &mut control)?;
				}
				Ok(())
			});
		}
		Ok(Armed {
			socket: ours,
			sender: theirs,
			count,
		})
	}

	/// Sends `fds` over `socket` with a byte of data, as a message with none carries no descriptors.
	fn send(socket: i32, fds: &[i32], control: &mut [u64]) -> std::io::Result<()> {
		let mut byte = 0u8;
		let mut iov = IoVec {
			base: (&raw mut byte).cast(),
			len: 1,
		};
		let len = size_of_val(fds);
		let buffer = control.as_mut_ptr().cast::<u8>();
		// SAFETY: the buffer holds a header and `CHUNK` descriptors, at least `fds`.
		unsafe {
			buffer.cast::<CmsgHdr>().write(CmsgHdr {
				len: HEADER + len,
				level: SOL_SOCKET,
				kind: SCM_RIGHTS,
			});
			std::ptr::copy_nonoverlapping(fds.as_ptr().cast::<u8>(), buffer.add(HEADER), len);
		}
		let message = MsgHdr {
			name: std::ptr::null_mut(),
			namelen: 0,
			iov: &raw mut iov,
			iovlen: 1,
			control: buffer.cast(),
			controllen: space(fds.len()),
			flags: 0,
		};
		// SAFETY: the message points at buffers that outlive the call.
		if unsafe { sendmsg(socket, &message, 0) } < 0 {
			return Err(std::io::Error::last_os_error());
		}
		Ok(())
	}

	/// The sampling events of a process yet to hand them over.
	pub struct Armed {
		socket: OwnedFd,
		/// The child's end, closed once it has run, so a short handover ends rather than waits.
		sender: OwnedFd,
		count: usize,
	}

	impl Armed {
		/// The ring buffer of each sampling event the process `pid`, now started, handed over,
		/// whose samples alone each keeps.
		pub fn rings(self, pid: u32) -> Result<Rings, String> {
			let rings: Vec<Ring> = self.receive()?.into_iter().map(Ring::map).collect::<Result<_, _>>()?;
			let mut polled: Vec<PollFd> = rings
				.iter()
				.map(|ring| PollFd {
					fd: ring.fd().as_raw_fd(),
					events: POLLIN,
					revents: 0,
				})
				.collect();
			polled.push(PollFd {
				fd: -1,
				events: POLLIN,
				revents: 0,
			});
			Ok(Rings { rings, polled, pid })
		}

		/// Every event the process, now started, handed over, in the order it opened them.
		pub fn receive(self) -> Result<Vec<OwnedFd>, String> {
			let Self { socket, sender, count } = self;
			drop(sender);
			let mut fds = Vec::with_capacity(count);
			let mut control = vec![0u64; space(CHUNK) / 8];
			while fds.len() < count {
				control.fill(0);
				let mut byte = 0u8;
				let mut iov = IoVec {
					base: (&raw mut byte).cast(),
					len: 1,
				};
				let mut message = MsgHdr {
					name: std::ptr::null_mut(),
					namelen: 0,
					iov: &raw mut iov,
					iovlen: 1,
					control: control.as_mut_ptr().cast(),
					controllen: control.len() * 8,
					flags: 0,
				};
				// SAFETY: the message points at buffers that outlive the call. Each descriptor
				// received is closed on exec, so no later job inherits it.
				let received = unsafe { recvmsg(socket.as_raw_fd(), &mut message, MSG_CMSG_CLOEXEC) };
				if received < 0 {
					return Err(format!(
						"cannot receive the perf events: {}",
						std::io::Error::last_os_error()
					));
				}
				if received == 0 {
					return Err(format!(
						"the benchmark handed over {} of its {count} perf events",
						fds.len()
					));
				}
				if message.flags & MSG_CTRUNC != 0 {
					return Err("the benchmark handed over more perf events than asked".to_owned());
				}
				let received = received_fds(&control, message.controllen, count - fds.len())?;
				for fd in received {
					// SAFETY: as above; each is a new descriptor, which nothing else owns.
					// SAFETY: the received descriptor is owned by this process and is transferred exactly once.
					fds.push(unsafe { OwnedFd::from_raw_fd(fd) });
				}
			}
			Ok(fds)
		}
	}

	/// Polls `polled` (ring descriptors followed by one wakeup/stdout descriptor in the last slot)
	/// until the final descriptor reports an event, calling `read` whenever any ring descriptor
	/// wakes. Returns an error if a ring descriptor closes or errors while reading.
	fn poll_until(
		whose: &str,
		polled: &mut [PollFd],
		mut read: impl FnMut() -> Result<(), String>,
	) -> Result<(), String> {
		let ring_count = polled.len() - 1;
		loop {
			for fd in polled.iter_mut() {
				fd.revents = 0;
			}
			// SAFETY: `polled` holds `polled.len()` entries the call writes the events of.
			if unsafe { poll(polled.as_mut_ptr(), polled.len() as u64, -1) } < 0 {
				let err = std::io::Error::last_os_error();
				if err.kind() == std::io::ErrorKind::Interrupted {
					continue;
				}
				return Err(format!("cannot wait on {whose} ring buffers: {err}"));
			}
			let (rings, ready) = polled.split_at(ring_count);
			if rings.iter().any(|fd| fd.revents & POLLIN != 0) {
				read()?;
			}
			if rings.iter().any(|fd| fd.revents & (POLLERR | POLLHUP | POLLNVAL) != 0) {
				return Err(format!("{whose} ring buffer closed while it was read"));
			}
			if ready[0].revents != 0 {
				return Ok(());
			}
		}
	}

	/// `struct pollfd`.
	#[repr(C)]
	struct PollFd {
		fd: i32,
		events: i16,
		revents: i16,
	}

	const POLLIN: i16 = 0x1;
	const POLLERR: i16 = 0x8;
	const POLLHUP: i16 = 0x10;
	const POLLNVAL: i16 = 0x20;

	/// The ring buffers of a process's sampling events, one each.
	pub struct Rings {
		rings: Vec<Ring>,
		/// Reusable poll table holding every ring FD followed by the child stdout FD.
		polled: Vec<PollFd>,
		/// The process whose samples count, of all that ran on the CPUs.
		pid: u32,
	}

	impl Rings {
		/// Waits until `ready_fd` is readable (or hangs up), draining every ring into `samples`
		/// whenever a ring crosses its watermark so a single sample of any length stays bounded
		/// without spawning threads or creating pipes.
		pub fn wait(&mut self, ready_fd: i32, samples: &mut Samples) -> Result<(), String> {
			let last = self.polled.len() - 1;
			self.polled[last].fd = ready_fd;
			let (rings, pid) = (&mut self.rings, self.pid);
			poll_until("a profile's", &mut self.polled, || {
				for ring in rings.iter_mut() {
					ring.drain(pid, samples)?;
				}
				Ok(())
			})
		}

		/// Drains every remaining record from every ring into `samples`.
		pub fn drain(&mut self, samples: &mut Samples) -> Result<(), String> {
			for ring in &mut self.rings {
				ring.drain(self.pid, samples)?;
			}
			Ok(())
		}

		/// How long each event has been enabled and running so far, to pass [`Rings::scheduled`]
		/// as where its check starts.
		pub fn times(&self) -> Result<Vec<Times>, String> {
			use std::io::Read;
			self.rings
				.iter()
				.map(|ring| {
					let mut bytes = [0u8; 24];
					// SAFETY: `ring` stays open past this File, which borrows it without closing it.
					let mut file =
						std::mem::ManuallyDrop::new(unsafe { std::fs::File::from_raw_fd(ring.fd().as_raw_fd()) });
					file.read_exact(&mut bytes)
						.map_err(|e| format!("cannot read a sampling event: {e}"))?;
					let [_, enabled, running] = std::array::from_fn(|i| {
						u64::from_ne_bytes(bytes[i * 8..i * 8 + 8].try_into().expect("8 bytes"))
					});
					Ok(Times { enabled, running })
				})
				.collect()
		}

		/// The least share of the time its events were enabled since `since` (from [`Rings::times`])
		/// that the PMU ran one, so a profile that sampled less than all of it, as when another
		/// event holds the PMU's precise sampling, is caught rather than taken for calls too short
		/// to sample; none when none was enabled.
		pub fn scheduled(&self, since: &[Times]) -> Result<Option<f64>, String> {
			Ok(super::least_scheduled(since, &self.times()?))
		}
	}

	/// The `u64` at `at` in a record of kind `kind`.
	fn field(kind: u32, record: &[u8], at: usize) -> Result<u64, String> {
		record
			.get(at..at + 8)
			.map(|bytes| u64::from_ne_bytes(bytes.try_into().expect("8 bytes")))
			.ok_or(format!(
				"a sampling ring buffer holds a record of kind {kind} too short to read"
			))
	}

	impl Samples {
		/// The largest record its sampler's event writes.
		fn most(&self) -> usize {
			match self.sampler {
				Sampler::IbsLatency => MOST_RAW_RECORD,
				Sampler::Pebs => MOST_RECORD,
			}
		}

		/// Adds the sample `record`, whose header's `misc` is `misc`, when the process `pid` took it.
		fn take(&mut self, misc: u16, record: &[u8], pid: u32) -> Result<(), String> {
			// The instruction pointer, the process and thread, then the period.
			let (ip, period) = (
				field(PERF_RECORD_SAMPLE, record, 8)?,
				field(PERF_RECORD_SAMPLE, record, 24)?,
			);
			// A record past the largest swole reckons with, any process's, would let a full ring pass unseen.
			if record.len() > self.most() {
				return Err(format!(
					"a sampling ring buffer holds a sample of {} bytes, past the {} swole reads",
					record.len(),
					self.most()
				));
			}
			let task = u32::from_ne_bytes(record[16..20].try_into().expect("4 bytes"));
			// Another process's, which ran on one of the CPUs meanwhile.
			if task != pid {
				return Ok(());
			}
			let raw = match self.sampler {
				Sampler::IbsLatency => {
					let size = record
						.get(MOST_RECORD..RAW)
						.map(|bytes| u32::from_ne_bytes(bytes.try_into().expect("4 bytes")) as usize)
						.ok_or("an IBS op sample holds no raw data")?;
					let raw = record.get(RAW..RAW + size).ok_or(format!(
						"an IBS op sample of {} bytes holds less than its {size} bytes of raw data",
						record.len()
					))?;
					Some(raw)
				}
				Sampler::Pebs => None,
			};
			let user = misc & PERF_RECORD_MISC_CPUMODE_MASK == PERF_RECORD_MISC_USER;
			self.record(ip, user, period, raw)
		}
	}

	/// The memory-mapped ring view shared with the kernel (or a synthetic buffer in unit tests).
	struct RingBuf {
		base: *mut u8,
		/// Where the data starts past the header, and its size.
		offset: usize,
		size: usize,
		/// Reusable record buffer, avoiding per-record heap allocations.
		scratch: Vec<u8>,
	}

	impl RingBuf {
		fn new(base: *mut u8, offset: usize, size: usize) -> Self {
			Self {
				base,
				offset,
				size,
				scratch: vec![0u8; MOST_RAW_RECORD],
			}
		}

		/// The kernel's `u64` at `at` in the header page.
		fn word(&self, at: usize) -> &AtomicU64 {
			// SAFETY: the header page holds an aligned `u64` there, which the kernel and swole
			// share, for as long as the mapping.
			unsafe { AtomicU64::from_ptr(self.base.add(at).cast()) }
		}

		/// Adds every record of the process `pid` since the last drain to `samples`, and frees its room.
		fn drain(&mut self, pid: u32, samples: &mut Samples) -> Result<(), String> {
			let filled = self.records(samples.most(), |kind, misc, record| {
				match kind {
					PERF_RECORD_SAMPLE => samples.take(misc, record, pid)?,
					// Written once room returns after a ring overflowed, so the reader fell behind.
					PERF_RECORD_LOST => samples.filled += 1,
					PERF_RECORD_LOST_SAMPLES => samples.lost += field(kind, record, 8)?,
					PERF_RECORD_THROTTLE => samples.throttled += 1,
					_ => {}
				}
				Ok(())
			})?;
			if filled {
				samples.filled += 1;
			}
			Ok(())
		}

		/// Hands `each` every record since the last drain, its kind, its header's `misc`, and its
		/// bytes, the header's among them, then frees their room; and says whether the ring had too
		/// little left for a record of `most` bytes, the largest its events write, so the kernel may
		/// have dropped what came next unsaid.
		fn records(
			&mut self,
			most: usize,
			mut each: impl FnMut(u32, u16, &[u8]) -> Result<(), String>,
		) -> Result<bool, String> {
			// Acquire orders all subsequent ring-buffer reads after reading `data_head`, matching
			// Linux's `smp_load_acquire(&pc->data_head)` contract.
			let head = self.word(DATA_HEAD).load(Ordering::Acquire);
			let mut tail = self.word(DATA_TAIL).load(Ordering::Relaxed);
			let room = self
				.size
				.checked_sub(most)
				.ok_or_else(|| format!("a perf ring buffer is smaller than its {most}-byte record"))?;
			// Without room for another record, the kernel dropped what came next, and says so only
			// in a record it writes once there is room again, which may never come. It keeps a
			// byte of the ring free, so a record fits only in less than the rest.
			let filled = head.saturating_sub(tail) >= room as u64;
			while tail < head {
				if head - tail < 8 {
					return Err(format!(
						"a perf ring buffer holds a record of {} bytes, which no kernel writes",
						head - tail
					));
				}
				let mut header = [0u8; 8];
				self.copy_bytes(tail, &mut header);
				let kind = u32::from_ne_bytes(header[0..4].try_into().expect("4 bytes"));
				let misc = u16::from_ne_bytes(header[4..6].try_into().expect("2 bytes"));
				let size = u16::from_ne_bytes(header[6..8].try_into().expect("2 bytes")) as u64;
				if size < 8 || size as usize > self.size || tail.checked_add(size).is_none_or(|end| end > head) {
					return Err(format!(
						"a perf ring buffer holds a record of {size} bytes, which no kernel writes"
					));
				}
				let len = size as usize;
				if self.scratch.len() < len {
					self.scratch.resize(len, 0);
				}
				self.scratch[..8].copy_from_slice(&header);
				if len > 8 {
					copy_ring_bytes(self.base, self.offset, self.size, tail + 8, &mut self.scratch[8..len]);
				}
				each(kind, misc, &self.scratch[..len])?;
				tail += size;
			}
			// Release orders all prior ring-buffer loads before publishing `data_tail`, matching
			// Linux's `smp_store_release(&pc->data_tail, tail)` contract.
			self.word(DATA_TAIL).store(tail, Ordering::Release);
			Ok(filled)
		}

		/// Copies `dst.len()` bytes starting at `at` in 1 or 2 contiguous slices, handling
		/// wrap-around across the ring boundary once.
		fn copy_bytes(&self, at: u64, dst: &mut [u8]) {
			copy_ring_bytes(self.base, self.offset, self.size, at, dst);
		}
	}

	/// Copies `dst.len()` bytes starting at `at` in 1 or 2 contiguous slices, handling
	/// wrap-around across the ring boundary once.
	fn copy_ring_bytes(base: *mut u8, offset: usize, size: usize, at: u64, dst: &mut [u8]) {
		debug_assert!(size > 0 && dst.len() <= size);
		let start = (at % size as u64) as usize;
		let first = dst.len().min(size - start);
		// SAFETY: `head` was loaded with Acquire and the caller verified `at + dst.len() <= head`,
		// so the kernel will not overwrite `[at, at + dst.len())` until `DATA_TAIL` is published
		// with Release. Both slices lie inside `[offset, offset + size)`.
		unsafe {
			let data = base.add(offset);
			std::ptr::copy_nonoverlapping(data.add(start), dst.as_mut_ptr(), first);
			if first < dst.len() {
				std::ptr::copy_nonoverlapping(data, dst.as_mut_ptr().add(first), dst.len() - first);
			}
		}
	}

	/// A sampling event's ring buffer, mapped: a header page, then the data the kernel writes.
	pub struct Ring {
		fd: OwnedFd,
		len: usize,
		buf: RingBuf,
	}

	/// Where `perf_event_mmap_page` holds how far the kernel wrote and swole read, and where the
	/// data lies.
	const DATA_HEAD: usize = 1024;
	const DATA_TAIL: usize = 1032;
	const DATA_OFFSET: usize = 1040;
	const DATA_SIZE: usize = 1048;

	/// The largest record a profile's event writes: a sample's header, instruction pointer,
	/// process and thread, and period.
	const MOST_RECORD: usize = 32;

	/// The largest with IBS op's raw data too: its size, the capabilities, and the driver's registers,
	/// at most 12 of them, more than any kernel reads.
	const MOST_RAW_RECORD: usize = MOST_RECORD + 8 + 12 * 8;

	/// Where a sample record's raw data starts past its size, which follows the period.
	const RAW: usize = MOST_RECORD + 4;

	/// The records a profile reads.
	const PERF_RECORD_LOST: u32 = 2;
	const PERF_RECORD_THROTTLE: u32 = 5;
	const PERF_RECORD_SAMPLE: u32 = 9;
	const PERF_RECORD_LOST_SAMPLES: u32 = 13;
	/// Which ring a sample was taken in, of its header's `misc`.
	const PERF_RECORD_MISC_CPUMODE_MASK: u16 = 7;
	const PERF_RECORD_MISC_USER: u16 = 2;

	impl Ring {
		/// Maps `fd`'s ring buffer, which the kernel counts against what the user may lock.
		pub fn map(fd: OwnedFd) -> Result<Self, String> {
			Self::map_pages(fd, PAGES)
		}

		fn map_pages(fd: OwnedFd, pages: usize) -> Result<Self, String> {
			// SAFETY: asks the page size alone.
			let page = unsafe { sysconf(SC_PAGESIZE) } as usize;
			let len = (1usize.checked_add(pages).and_then(|pages| pages.checked_mul(page)))
				.ok_or("sampling ring buffer size overflows")?;
			// SAFETY: maps the event's buffer, shared, read and written as the kernel's protocol
			// says; unmapped on drop.
			let base = unsafe {
				mmap(
					std::ptr::null_mut(),
					len,
					PROT_READ | PROT_WRITE,
					MAP_SHARED,
					fd.as_raw_fd(),
					0,
				)
			};
			if base == MAP_FAILED {
				let error = std::io::Error::last_os_error();
				let prefix = if error.raw_os_error() == Some(1) { "EPERM: " } else { "" };
				return Err(format!(
					"{prefix}cannot map a {} KiB ring buffer for samples: {}, as past what the kernel lets a user lock \
					 (kernel.perf_event_mlock_kb)",
					len / 1024,
					std::io::Error::last_os_error()
				));
			}
			let base = base.cast::<u8>();
			// SAFETY: the header page holds these fields at their offsets.
			let (offset, size) = unsafe {
				(
					base.add(DATA_OFFSET).cast::<u64>().read_volatile() as usize,
					base.add(DATA_SIZE).cast::<u64>().read_volatile() as usize,
				)
			};
			// A kernel before 4.1 says neither, and puts the data right past the header page.
			let (offset, size) = if size == 0 {
				(page, pages * page)
			} else {
				(offset, size)
			};
			if let Err(error) = validate_ring(offset, size, len) {
				// SAFETY: the mapping was made above, with this length.
				unsafe { munmap(base.cast(), len) };
				return Err(error);
			}
			Ok(Self {
				fd,
				len,
				buf: RingBuf::new(base, offset, size),
			})
		}

		/// The event whose ring buffer it is.
		pub fn fd(&self) -> &OwnedFd {
			&self.fd
		}

		/// The kernel's `u64` at `at` in the header page.
		#[cfg(test)]
		fn word(&self, at: usize) -> &AtomicU64 {
			self.buf.word(at)
		}

		/// Adds every record of the process `pid` since the last drain to `samples`, and frees its room.
		fn drain(&mut self, pid: u32, samples: &mut Samples) -> Result<(), String> {
			self.buf.drain(pid, samples)
		}
	}

	impl Drop for Ring {
		fn drop(&mut self) {
			// SAFETY: the mapping made in `map`, of this length.
			unsafe { munmap(self.buf.base.cast(), self.len) };
		}
	}

	/// The bytes a control message of `n` descriptors takes, its header and padding included.
	const fn space(n: usize) -> usize {
		HEADER + (n * 4).div_ceil(8) * 8
	}

	#[repr(C)]
	struct IoVec {
		base: *mut c_void,
		len: usize,
	}

	#[repr(C)]
	struct MsgHdr {
		name: *mut c_void,
		namelen: u32,
		iov: *mut IoVec,
		iovlen: usize,
		control: *mut c_void,
		controllen: usize,
		flags: i32,
	}

	#[repr(C)]
	struct CmsgHdr {
		len: usize,
		level: i32,
		kind: i32,
	}

	/// A control message's header, aligned.
	const HEADER: usize = size_of::<CmsgHdr>();
	const AF_UNIX: i32 = 1;
	const SOCK_SEQPACKET: i32 = 5;
	const SOCK_CLOEXEC: i32 = 0o2_000_000;
	const SOL_SOCKET: i32 = 1;
	const SCM_RIGHTS: i32 = 1;
	const MSG_CTRUNC: i32 = 8;
	const MSG_CMSG_CLOEXEC: i32 = 0x4000_0000;
	const SC_PAGESIZE: i32 = 30;
	const PROT_READ: i32 = 1;
	const PROT_WRITE: i32 = 2;
	const MAP_SHARED: i32 = 1;
	const MAP_FAILED: *mut c_void = !0 as *mut c_void;

	fn received_fds(control: &[u64], controllen: usize, count: usize) -> Result<Vec<i32>, String> {
		if controllen < HEADER || control.len().checked_mul(8).is_none_or(|len| len < HEADER) {
			return Err("the benchmark handed over no perf events".to_owned());
		}
		let buffer = control.as_ptr().cast::<u8>();
		// SAFETY: the caller supplies the kernel's control buffer and its reported length. The
		// header is read only after the reported length is known to hold it.
		let header = unsafe { buffer.cast::<CmsgHdr>().read() };
		if header.len < HEADER || header.len > controllen || header.len > control.len() * 8 {
			return Err("the benchmark handed over malformed perf events".to_owned());
		}
		if header.level != SOL_SOCKET || header.kind != SCM_RIGHTS {
			return Err("the benchmark handed over no perf events".to_owned());
		}
		let bytes = header.len - HEADER;
		if !bytes.is_multiple_of(4) {
			return Err("the benchmark handed over malformed perf events".to_owned());
		}
		let received = bytes / 4;
		if received > count {
			return Err("the benchmark handed over more perf events than asked".to_owned());
		}
		Ok((0..received)
			.map(|i| {
				// SAFETY: `header.len` bounds every descriptor read.
				unsafe { buffer.add(HEADER + 4 * i).cast::<i32>().read_unaligned() }
			})
			.collect())
	}

	fn validate_ring(offset: usize, size: usize, len: usize) -> Result<(), String> {
		if size < MOST_RAW_RECORD || offset.checked_add(size).is_none_or(|end| end > len) {
			return Err(format!(
				"sampling ring buffer data range {offset:#x}..{:#x} is outside its {len:#x}-byte mapping or too small",
				offset.saturating_add(size)
			));
		}
		Ok(())
	}

	unsafe extern "C" {
		fn socketpair(domain: i32, kind: i32, protocol: i32, fds: *mut i32) -> i32;
		fn sendmsg(socket: i32, message: *const MsgHdr, flags: i32) -> isize;
		fn recvmsg(socket: i32, message: *mut MsgHdr, flags: i32) -> isize;
		fn sysconf(name: i32) -> i64;
		fn poll(fds: *mut PollFd, nfds: u64, timeout: i32) -> i32;
		fn mmap(addr: *mut c_void, len: usize, prot: i32, flags: i32, fd: i32, offset: i64) -> *mut c_void;
		fn munmap(addr: *mut c_void, len: usize) -> i32;
	}

	#[cfg(all(test, any(target_arch = "x86_64", target_arch = "aarch64")))]
	mod tests {
		use std::collections::HashMap;
		use std::sync::mpsc;
		use std::time::{Duration, Instant};

		use super::*;
		use crate::perf::{
			Attr, EXCLUDE_HV, EXCLUDE_KERNEL, PERF_SAMPLE_IP, PERF_SAMPLE_PERIOD, PERF_SAMPLE_TID, PERF_TYPE_SOFTWARE,
			WATERMARK, perf_event_open,
		};

		/// The software CPU clock's sampling period in nanoseconds: short enough that a fraction of
		/// a second fills a ring, unless the kernel's sample cap is lower.
		const PERIOD: u64 = 20_000;

		/// Bounds the test if either the kernel or reader stops making progress.
		const WATCHDOG: Duration = Duration::from_secs(300);

		#[test]
		fn refuses_malformed_control_headers_before_reading_descriptors() {
			let mut control = vec![0u64; 2];
			assert!(received_fds(&control, HEADER - 1, 1).is_err());
			control[0] = 1;
			assert!(received_fds(&control, HEADER, 1).is_err());
			control[0] = (HEADER + 8) as u64;
			assert!(received_fds(&control, HEADER + 8, 1).is_err());
		}

		#[test]
		fn refuses_ring_data_outside_the_mapping_or_shorter_than_a_record() {
			assert!(validate_ring(4096, 128, 4096).is_err());
			assert!(validate_ring(4000, MOST_RAW_RECORD, 4096).is_err());
			assert!(validate_ring(4096, MOST_RAW_RECORD, 8192).is_ok());
		}

		/// A sample record of the process `pid` at `ip`, user space's, with IBS op's raw data as
		/// the kernel writes it: its size, the capabilities, then 8 registers, `IbsOpRip` and
		/// `IbsOpData` second and third, padded to 8 bytes.
		fn ibs(pid: u32, ip: u64, rip: u64, data: u64) -> Vec<u8> {
			let mut raw = 0x3ffu32.to_ne_bytes().to_vec();
			for register in [0x1_0000_0000, rip, data, 0, 0, 0, 0, 0u64] {
				raw.extend(register.to_ne_bytes());
			}
			let mut record = Vec::new();
			record.extend(PERF_RECORD_SAMPLE.to_ne_bytes());
			record.extend(PERF_RECORD_MISC_USER.to_ne_bytes());
			record.extend(((RAW + raw.len()) as u16).to_ne_bytes());
			record.extend(ip.to_ne_bytes());
			record.extend(pid.to_ne_bytes());
			record.extend(pid.to_ne_bytes());
			record.extend(250_007u64.to_ne_bytes());
			record.extend((raw.len() as u32).to_ne_bytes());
			record.extend(raw);
			assert_eq!(record.len() % 8, 0);
			record
		}

		/// `IbsOpData` with these tag-to-retire and completion-to-retire cycles.
		fn data(tag_to_retire: u64, complete_to_retire: u64) -> u64 {
			tag_to_retire << 16 | complete_to_retire
		}

		#[test]
		fn weighs_each_ibs_op_by_its_tag_to_complete_latency() {
			let mut samples = Samples::new(Sampler::IbsLatency);
			// A load that waited 571 cycles for DRAM, then 9 to retire, and an add that waited 3.
			samples
				.take(PERF_RECORD_MISC_USER, &ibs(7, 0x1000, 0x1000, data(580, 9)), 7)
				.unwrap();
			samples
				.take(PERF_RECORD_MISC_USER, &ibs(7, 0x1004, 0x1004, data(12, 9)), 7)
				.unwrap();
			// The other bits of `IbsOpData`, such as a mispredict, weigh nothing.
			samples
				.take(
					PERF_RECORD_MISC_USER,
					&ibs(7, 0x1000, 0x1000, 1 << 34 | data(10, 10)),
					7,
				)
				.unwrap();
			// The kernel's weigh their latency too, in one total.
			let kernel = ibs(7, 0xffff_ffff_8100_0000, 0xffff_ffff_8100_0000, data(40, 0));
			samples.take(1, &kernel, 7).unwrap();
			// Another process's is left out unread.
			samples.take(PERF_RECORD_MISC_USER, &ibs(8, 0x1008, 0, 0), 7).unwrap();
			// One whose address the hardware did not record, at where the interrupt landed instead,
			// and one whose counters say it completed after it retired: both weigh nothing, but count.
			samples
				.take(
					PERF_RECORD_MISC_USER,
					&ibs(7, 0x1100, 0x6000, 1 << 38 | data(900, 0)),
					7,
				)
				.unwrap();
			samples
				.take(PERF_RECORD_MISC_USER, &ibs(7, 0x1008, 0x1008, data(3, 5)), 7)
				.unwrap();
			assert_eq!(samples.count(), 6);
			assert_eq!(samples.unweighed, 2);
			assert_eq!(samples.user, HashMap::from([(0x1000, 571), (0x1004, 3)]));
			assert_eq!(samples.kernel, 40);
		}

		#[test]
		fn refuses_an_ibs_sample_it_cannot_read() {
			let take = |record: &[u8]| Samples::new(Sampler::IbsLatency).take(PERF_RECORD_MISC_USER, record, 7);
			let fine = ibs(7, 0x1000, 0x1000, data(20, 2));
			take(&fine).unwrap();
			// Registers read from the wrong place, whose `IbsOpRip` is not the sample's.
			let refused = take(&ibs(7, 0x1000, 0x2000, data(20, 2))).unwrap_err();
			assert_eq!(
				refused,
				"an IBS op sample at 0x1000 carries IbsOpRip 0x2000 and IbsOpData 0x140002, which swole cannot read \
				 as its op's"
			);
			// Raw data too short to hold `IbsOpData`.
			let mut short = fine[..RAW + 20].to_vec();
			short[MOST_RECORD..RAW].copy_from_slice(&20u32.to_ne_bytes());
			let refused = take(&short).unwrap_err();
			assert_eq!(
				refused,
				"an IBS op sample's raw data holds 20 bytes, too few for IbsOpRip and IbsOpData"
			);
			// A size past the record's end.
			let mut overrun = fine.clone();
			overrun[MOST_RECORD..RAW].copy_from_slice(&200u32.to_ne_bytes());
			let refused = take(&overrun).unwrap_err();
			assert_eq!(
				refused,
				"an IBS op sample of 104 bytes holds less than its 200 bytes of raw data"
			);
			// No raw data at all, as a sample without `PERF_SAMPLE_RAW` has.
			let refused = take(&fine[..MOST_RECORD]).unwrap_err();
			assert_eq!(refused, "an IBS op sample holds no raw data");
			// A record past the largest swole reckons with, which a full ring could hide.
			let mut long = fine.clone();
			long.resize(MOST_RAW_RECORD + 8, 0);
			let refused = take(&long).unwrap_err();
			assert_eq!(
				refused,
				format!(
					"a sampling ring buffer holds a sample of {} bytes, past the {MOST_RAW_RECORD} swole reads",
					MOST_RAW_RECORD + 8
				)
			);
		}

		#[test]
		fn reads_a_call_that_takes_more_samples_than_a_ring_holds() {
			// A one-page ring keeps the test short even when the kernel throttles the clock.
			// SAFETY: asks the page size alone.
			let watermark = unsafe { sysconf(SC_PAGESIZE) } as u32 / 4;
			let attr = Attr {
				kind: PERF_TYPE_SOFTWARE,
				size: size_of::<Attr>() as u32,
				sample_period: PERIOD,
				sample_type: PERF_SAMPLE_IP | PERF_SAMPLE_TID | PERF_SAMPLE_PERIOD,
				flags: EXCLUDE_KERNEL | EXCLUDE_HV | WATERMARK,
				wakeup_events: watermark,
				..Attr::default()
			};
			// The clock samples this thread. Blocking between bursts stops it from producing records.
			let opened = perf_event_open(&attr, 0, -1, -1, 0);
			let fd = match opened {
				Ok(fd) => fd,
				Err(err) => {
					// A host that refuses perf events to a user, as a hosted runner or a container does.
					const REFUSED: [i32; 4] = [1, 2, 13, 38];
					assert!(
						err.raw_os_error().is_some_and(|errno| REFUSED.contains(&errno)),
						"a software clock samples the process's own threads: {err}"
					);
					eprintln!("this host takes no perf events from a user, so no ring is read here: {err}");
					return;
				}
			};
			// SAFETY: the kernel returned a new descriptor, which nothing else owns.
			let ring = Ring::map_pages(unsafe { OwnedFd::from_raw_fd(fd) }, 1).unwrap();
			// The reader maps the same ring separately, while this thread watches its head.
			let reader_fd = ring.fd().try_clone().unwrap();
			let capacity = ring.buf.size / MOST_RECORD;
			let head = ring.word(DATA_HEAD);
			let samples = std::thread::scope(|scope| {
				let (wake, stop) = std::io::pipe().unwrap();
				let (drained, progress) = mpsc::channel();
				let reader = scope.spawn(move || {
					let mut ring = Ring::map_pages(reader_fd, 1).unwrap();
					let mut polled = [
						PollFd {
							fd: ring.fd().as_raw_fd(),
							events: POLLIN,
							revents: 0,
						},
						PollFd {
							fd: wake.as_raw_fd(),
							events: POLLIN,
							revents: 0,
						},
					];
					let mut samples = Samples::new(Sampler::Pebs);
					poll_until("a profile's", &mut polled, || {
						ring.drain(std::process::id(), &mut samples)?;
						let _ = drained.send(ring.word(DATA_TAIL).load(Ordering::Relaxed));
						Ok(())
					})
					.unwrap();
					ring.drain(std::process::id(), &mut samples).unwrap();
					samples
				});
				let deadline = Instant::now() + WATCHDOG;
				// Linux wakes the reader when the head moves past each watermark. Wait for its
				// tail before producing more, so descheduling the reader cannot fill this ring.
				// Read past three rings since throttle and unthrottle records also move the head.
				for mark in (watermark as u64..=3 * ring.buf.size as u64).step_by(watermark as usize) {
					while head.load(Ordering::Acquire) <= mark {
						assert!(Instant::now() < deadline, "the kernel did not write past byte {mark}");
						std::hint::spin_loop();
					}
					loop {
						let remaining = deadline.saturating_duration_since(Instant::now());
						let tail = progress.recv_timeout(remaining).expect("the reader stopped draining");
						if tail > mark {
							break;
						}
					}
				}
				drop(stop);
				reader.join().unwrap()
			});
			assert!(
				samples.count() > capacity as u64,
				"{} samples against a ring of {capacity}",
				samples.count()
			);
			assert_eq!((samples.lost, samples.filled), (0, 0));
		}

		/// Synthetic in-memory perf ring buffer backed by an 8-byte-aligned buffer.
		struct FakeRing {
			storage: Vec<u64>,
			offset: usize,
			size: usize,
			written: u64,
		}

		impl FakeRing {
			fn new(size: usize) -> Self {
				let offset = 4096;
				let words = (offset + size).div_ceil(8);
				Self {
					storage: vec![0u64; words],
					offset,
					size,
					written: 0,
				}
			}

			fn buf(&mut self) -> RingBuf {
				RingBuf::new(self.storage.as_mut_ptr().cast::<u8>(), self.offset, self.size)
			}

			fn push(&mut self, record: &[u8]) {
				// SAFETY: `self.storage` holds `self.offset + self.size` bytes aligned to 8.
				let data = unsafe { self.storage.as_mut_ptr().cast::<u8>().add(self.offset) };
				let start = (self.written % self.size as u64) as usize;
				let first = record.len().min(self.size - start);
				// SAFETY: `start + first <= self.size` and `record.len() - first <= self.size`.
				unsafe {
					std::ptr::copy_nonoverlapping(record.as_ptr(), data.add(start), first);
					if first < record.len() {
						std::ptr::copy_nonoverlapping(record.as_ptr().add(first), data, record.len() - first);
					}
				}
				self.written += record.len() as u64;
				// SAFETY: `DATA_HEAD` is 8-byte aligned within the header page of `self.storage`.
				let head = unsafe { AtomicU64::from_ptr(self.storage.as_mut_ptr().cast::<u8>().add(DATA_HEAD).cast()) };
				head.store(self.written, Ordering::Release);
			}
		}

		fn pebs_record(pid: u32, ip: u64, period: u64) -> Vec<u8> {
			let mut record = Vec::with_capacity(MOST_RECORD);
			record.extend(PERF_RECORD_SAMPLE.to_ne_bytes());
			record.extend(PERF_RECORD_MISC_USER.to_ne_bytes());
			record.extend((MOST_RECORD as u16).to_ne_bytes());
			record.extend(ip.to_ne_bytes());
			record.extend(pid.to_ne_bytes());
			record.extend(pid.to_ne_bytes());
			record.extend(period.to_ne_bytes());
			record
		}

		fn control_record(kind: u32, payload: &[u8]) -> Vec<u8> {
			let mut record = Vec::with_capacity(8 + payload.len());
			record.extend(kind.to_ne_bytes());
			record.extend(0u16.to_ne_bytes());
			record.extend(((8 + payload.len()) as u16).to_ne_bytes());
			record.extend(payload);
			record
		}

		#[test]
		fn ring_handles_wrap_around_split_headers_and_lost_throttle_records() {
			let mut fake = FakeRing::new(256);
			let mut ring = fake.buf();
			let mut samples = Samples::new(Sampler::Pebs);

			// Helper to advance `fake.written % 256` to `target` using drained padding records well below `room`.
			let advance_to = |fake: &mut FakeRing, ring: &mut RingBuf, samples: &mut Samples, target: usize| {
				let cur = (fake.written % 256) as usize;
				let mut rem = (target + 256 - cur) % 256;
				if rem > 0 && rem < 8 {
					rem += 256;
				}
				while rem > 0 {
					let step = if rem > 128 { 120 } else { rem };
					fake.push(&control_record(99, &vec![0u8; step - 8]));
					ring.drain(7, samples).unwrap();
					rem -= step;
				}
				assert_eq!((fake.written % 256) as usize, target);
			};

			// Position the ring so a sample body wraps across byte 256 (starts at 240, 16+16 bytes).
			advance_to(&mut fake, &mut ring, &mut samples, 240);
			assert_eq!(ring.word(DATA_TAIL).load(Ordering::Acquire), 240);

			let wrapped_sample = pebs_record(7, 0x1000, 100);
			fake.push(&wrapped_sample); // bytes 240..272 (wraps at 256)
			ring.drain(7, &mut samples).unwrap();
			assert_eq!(samples.count(), 1);
			assert_eq!(samples.user.get(&0x1000), Some(&100));
			assert_eq!(ring.word(DATA_TAIL).load(Ordering::Acquire), 272);

			// Test 8-byte header split across the wrap at EVERY split boundary 1..=7 bytes before end.
			for rem in 1..=7usize {
				advance_to(&mut fake, &mut ring, &mut samples, 256 - rem);

				// Push a sample whose 8-byte header spans the wrap (`rem` bytes at tail, `8 - rem` at 0).
				let ip = 0x2000 + rem as u64;
				fake.push(&pebs_record(7, ip, 50));
				// Follow immediately with LOST, LOST_SAMPLES, and THROTTLE records.
				fake.push(&control_record(PERF_RECORD_LOST, &1u64.to_ne_bytes()));
				fake.push(&control_record(PERF_RECORD_LOST_SAMPLES, &3u64.to_ne_bytes()));
				fake.push(&control_record(PERF_RECORD_THROTTLE, &[0u8; 8]));
				ring.drain(7, &mut samples).unwrap();
				assert_eq!(samples.user.get(&ip), Some(&50), "header split rem={rem}");
			}
			assert_eq!(samples.count(), 1 + 7);
			assert_eq!(samples.filled, 7);
			assert_eq!(samples.lost, 7 * 3);
			assert_eq!(samples.throttled, 7);

			// Also test a THROTTLE record whose own 8-byte header splits 4+4 across wrap.
			advance_to(&mut fake, &mut ring, &mut samples, 252);
			fake.push(&control_record(PERF_RECORD_THROTTLE, &[0u8; 8]));
			ring.drain(7, &mut samples).unwrap();
			assert_eq!(samples.throttled, 8);
		}

		#[test]
		fn ring_detects_full_buffer_and_rejects_corrupt_records() {
			// Full-ring detection: 256-byte ring with MOST_RECORD = 32 -> room = 224.
			let mut fake = FakeRing::new(256);
			let mut ring = fake.buf();
			for i in 0..7u64 {
				fake.push(&pebs_record(7, 0x3000 + i, 10)); // 7 * 32 = 224 >= room
			}
			let mut seen = 0;
			let filled = ring
				.records(MOST_RECORD, |_, _, _| {
					seen += 1;
					Ok(())
				})
				.unwrap();
			assert!(filled);
			assert_eq!(seen, 7);

			// Corrupt trailing fragment (< 8 bytes).
			let mut fake = FakeRing::new(256);
			let mut ring = fake.buf();
			fake.push(&[1, 2, 3, 4]);
			assert!(ring.records(MOST_RECORD, |_, _, _| Ok(())).is_err());

			// Corrupt size < 8.
			let mut fake = FakeRing::new(256);
			let mut ring = fake.buf();
			let mut bad = [0u8; 8];
			bad[6..8].copy_from_slice(&4u16.to_ne_bytes());
			fake.push(&bad);
			assert!(ring.records(MOST_RECORD, |_, _, _| Ok(())).is_err());

			// Corrupt size > head - tail.
			let mut fake = FakeRing::new(256);
			let mut ring = fake.buf();
			let mut overrun = [0u8; 8];
			overrun[6..8].copy_from_slice(&64u16.to_ne_bytes());
			fake.push(&overrun);
			assert!(ring.records(MOST_RECORD, |_, _, _| Ok(())).is_err());
		}

		#[test]
		fn ring_preserves_acquire_release_ordering_across_threads() {
			const TOTAL: u64 = 1000;
			const RING_SIZE: usize = 256;
			const OFFSET: usize = 4096;
			let mut storage = vec![0u64; (OFFSET + RING_SIZE) / 8];
			let base = storage.as_mut_ptr().cast::<u8>() as usize;

			std::thread::scope(|scope| {
				let producer = scope.spawn(move || {
					let base = base as *mut u8;
					// SAFETY: `storage` outlives the scoped thread and holds an 8-byte-aligned header
					// page followed by `RING_SIZE` data bytes.
					let (head, tail, data) = unsafe {
						(
							AtomicU64::from_ptr(base.add(DATA_HEAD).cast()),
							AtomicU64::from_ptr(base.add(DATA_TAIL).cast()),
							base.add(OFFSET),
						)
					};
					let mut written = 0u64;
					for i in 0..TOTAL {
						let record = pebs_record(42, 0x10_0000 + i, 7);
						while written - tail.load(Ordering::Acquire) > (RING_SIZE - MOST_RECORD * 2) as u64 {
							std::hint::spin_loop();
						}
						let start = (written % RING_SIZE as u64) as usize;
						let first = record.len().min(RING_SIZE - start);
						// SAFETY: the consumer does not read past `head`, and `written - tail` leaves
						// at least two records of free space so this write never overlaps `[tail, head)`.
						unsafe {
							std::ptr::copy_nonoverlapping(record.as_ptr(), data.add(start), first);
							if first < record.len() {
								std::ptr::copy_nonoverlapping(record.as_ptr().add(first), data, record.len() - first);
							}
						}
						written += record.len() as u64;
						head.store(written, Ordering::Release);
					}
				});

				let mut ring = RingBuf::new(base as *mut u8, OFFSET, RING_SIZE);
				let mut samples = Samples::new(Sampler::Pebs);
				while samples.count() < TOTAL {
					ring.drain(42, &mut samples).unwrap();
					std::thread::yield_now();
				}
				producer.join().unwrap();
				assert_eq!(samples.count(), TOTAL);
				assert_eq!(samples.user.len(), TOTAL as usize);
				for i in 0..TOTAL {
					assert_eq!(samples.user.get(&(0x10_0000 + i)), Some(&7));
				}
			});
		}
	}
}
