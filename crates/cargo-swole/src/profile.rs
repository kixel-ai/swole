//! A pass of its own profiles each side's timed calls with `cycles:pp`, resolving each sample's
//! instruction pointer against the executable or library mapped there, inlined frames included.
//! Intel PEBS contributes its period in cycles and AMD IBS counts each tagged dispatch once, or,
//! for `inspect --native`, its op's tag-to-complete latency, decoded from the raw `IbsOpData`.
//!
//! swole opens a sampling event for each CPU the pass runs on in the benchmark's process, just
//! before it `exec`s, as it opens counters, and hands each to itself over a socket, so it reads
//! their ring buffers while the target holds none. The harness starts and stops every event its
//! process owns around exactly what its clock brackets, so setup, steps, and inputs built between
//! calls stay out of a profile as they stay out of a time.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt::Write as _;

use crate::attribution::{Row, shifted};
use crate::callgrind::{Function, object};
use crate::perf::{Sampler, Sampling};

/// One side's profile of a benchmark.
#[derive(Clone, Debug, PartialEq)]
pub struct Profile {
	/// Each function's sampled self cost per call, its own and what it inlined from Rust's
	/// standard library.
	pub functions: BTreeMap<Function, f64>,
	sampler: Sampler,
	/// How many samples it holds.
	pub samples: u64,
	/// The files sampled that hold neither a symbol table nor debug info, whose samples name no function.
	pub bare: BTreeSet<String>,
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
			Sampler::Ibs => 1,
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

	/// Adds `other`'s.
	pub fn add(&mut self, other: Self) {
		assert_eq!(self.sampler, other.sampler);
		for (ip, weight) in other.user {
			*self.user.entry(ip).or_default() += weight;
		}
		self.kernel += other.kernel;
		self.count += other.count;
		self.lost += other.lost;
		self.throttled += other.throttled;
		self.filled += other.filled;
		self.unweighed += other.unweighed;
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
	#[cfg(test)]
	pub(crate) fn of(sampler: Sampler, user: &[(u64, u64)], kernel: u64) -> Self {
		Self {
			user: user.iter().copied().collect(),
			kernel,
			count: user.len() as u64 + u64::from(kernel > 0),
			..Self::new(sampler)
		}
	}

	/// The functions behind its samples, over `calls` calls, given the process's `/proc/<pid>/maps`.
	pub fn resolve(&self, maps: &str, calls: u64) -> Result<Profile, String> {
		let located = self.locate(maps)?;
		let mut totals: BTreeMap<Function, u64> = BTreeMap::new();
		for site in located.sites {
			*totals.entry(site.function).or_default() += site.cycles;
		}
		Ok(Profile {
			functions: totals
				.into_iter()
				.map(|(function, total)| (function, total as f64 / calls as f64))
				.collect(),
			sampler: self.sampler,
			samples: self.count,
			bare: located.bare,
		})
	}

	/// Where each of its samples lies, given the process's `/proc/<pid>/maps`: a site for each
	/// instruction pointer, and one for the kernel's.
	pub fn locate(&self, maps: &str) -> Result<Located, String> {
		let mappings = mappings(maps)?;
		let mut objects: HashMap<&str, Option<Object>> = HashMap::new();
		let mut bare = BTreeSet::new();
		let mut sites = Vec::new();
		if self.kernel > 0 {
			sites.push(Site::bare(function(KERNEL, "kernel"), self.kernel));
		}
		for (&ip, &weight) in &self.user {
			let Some(mapping) = mapped(&mappings, ip) else {
				sites.push(Site::bare(function("[unmapped]", ""), weight));
				continue;
			};
			let shown = object(&mapping.path);
			let object = objects.entry(&mapping.path).or_insert_with(|| {
				mapping
					.path
					.starts_with('/')
					.then(|| Object::load(&mapping.path))
					.flatten()
			});
			// A mapping of no file, such as `[vdso]`, names its samples itself.
			let Some(object) = object else {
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
			if object.bare {
				bare.insert(mapping.path.clone());
			}
			let found = object.locate(ip - mapping.start + mapping.offset);
			sites.push(Site {
				function: function(found.function.as_deref().unwrap_or("[unknown]"), &shown),
				path: Some(mapping.path.clone()),
				address: found.address,
				line: found.line,
				symbol: found.symbol,
				cycles: weight,
			});
		}
		Ok(Located { sites, bare })
	}
}

/// Where a profile's samples lie.
#[derive(Debug)]
pub struct Located {
	pub sites: Vec<Site>,
	/// The files sampled that hold neither a symbol table nor debug info, whose samples name no function.
	pub bare: BTreeSet<String>,
}

/// One sampled instruction pointer, or the kernel's samples, and what its samples stand for.
#[derive(Clone, Debug, PartialEq)]
pub struct Site {
	/// The function it counts in, as [`Profile::functions`] names it.
	pub function: Function,
	/// The file mapped there, as the kernel names it, such as `[vdso]` for one of no file.
	pub path: Option<String>,
	/// Its address in that ELF file, as `objdump` lists it.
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

/// An ELF file, its symbols and debug info, and where each of its loaded segments lies in it.
pub(crate) struct Object {
	loader: addr2line::Loader,
	/// Each loaded segment's offset and size in the file, and its address.
	segments: Vec<(u64, u64, u64)>,
	/// Each function symbol's address, size, and name, by address: the symbol table's, or without
	/// one, the dynamic symbols'.
	symbols: Vec<(u64, u64, String)>,
	/// Whether it holds neither a symbol table nor debug info.
	bare: bool,
}

impl Object {
	/// The ELF file at `path`, or none when it cannot be read as one, whose samples then name no function.
	pub(crate) fn load(path: &str) -> Option<Self> {
		use object::{Object as _, ObjectSegment as _, ObjectSymbol as _};
		let data = std::fs::read(path).ok()?;
		let file = object::File::parse(&*data).ok()?;
		let segments = file
			.segments()
			.map(|segment| {
				let (offset, size) = segment.file_range();
				(offset, size, segment.address())
			})
			.collect();
		let bare = file.symbol_table().is_none() && !file.has_debug_symbols();
		let table = if file.symbol_table().is_some() {
			file.symbols()
		} else {
			file.dynamic_symbols()
		};
		let mut symbols: Vec<(u64, u64, String)> = table
			.filter(|symbol| symbol.kind() == object::SymbolKind::Text && symbol.size() > 0)
			.filter_map(|symbol| Some((symbol.address(), symbol.size(), symbol.name().ok()?.to_owned())))
			.collect();
		symbols.sort();
		Some(Self {
			loader: addr2line::Loader::new(path).ok()?,
			segments,
			symbols,
			bare,
		})
	}

	/// The address `offset` in the file loads at.
	fn address(&self, offset: u64) -> Option<u64> {
		let &(start, _, address) = self
			.segments
			.iter()
			.find(|&&(start, size, _)| (start..start + size).contains(&offset))?;
		Some(offset - start + address)
	}

	/// Every function at `offset` in the file, demangled: each frame inlined there, innermost
	/// first, then the symbol whose bytes hold it, which a function with neither debug info nor a
	/// symbol of its own, such as one of a stripped library's internal ones, lacks.
	pub(crate) fn names(&self, offset: u64) -> Vec<String> {
		let Some(probe) = self.address(offset) else {
			return Vec::new();
		};
		let mut names = Vec::new();
		if let Ok(mut frames) = self.loader.find_frames(probe) {
			while let Ok(Some(frame)) = frames.next() {
				if let Some(name) = frame.function.as_ref().and_then(|name| name.raw_name().ok()) {
					names.push(demangle(&name));
				}
			}
		}
		let i = self.symbols.partition_point(|&(address, _, _)| address <= probe);
		if let Some((address, size, name)) = i.checked_sub(1).map(|i| &self.symbols[i])
			&& probe < address + size
		{
			names.push(demangle(name));
		}
		names
	}

	/// What is at `offset` in the file: its address, and the innermost frame inlined there that is
	/// not Rust's standard library's, whose generic helpers belong to the code that called them, or
	/// the outermost when every frame is, else the symbol there, with that frame's source line; and
	/// the symbol whose bytes hold it.
	pub(crate) fn locate(&self, offset: u64) -> Found {
		let Some(probe) = self.address(offset) else {
			return Found::default();
		};
		let i = self.symbols.partition_point(|&(address, _, _)| address <= probe);
		let symbol = i
			.checked_sub(1)
			.map(|i| &self.symbols[i])
			.filter(|&&(address, size, _)| probe < address + size)
			.map(|(address, size, name)| (*address, *size, demangle(name)));
		let mut found = Found {
			address: Some(probe),
			symbol,
			..Found::default()
		};
		if let Ok(mut frames) = self.loader.find_frames(probe) {
			let mut outermost = None;
			while let Ok(Some(frame)) = frames.next() {
				let location = frame.location.as_ref();
				let line = location.and_then(|location| Some((location.file?.to_owned(), u64::from(location.line?))));
				// A line table's row with no function around it, as assembly has, still says where it is.
				let Some(name) = frame.function.as_ref().and_then(|name| name.raw_name().ok()) else {
					found.line = found.line.or(line);
					continue;
				};
				if !location.and_then(|location| location.file).is_some_and(standard) {
					found.function = Some(demangle(&name));
					found.line = line;
					return found;
				}
				outermost = Some((name.into_owned(), line));
			}
			if let Some((name, line)) = outermost {
				found.function = Some(demangle(&name));
				found.line = line;
				return found;
			}
		}
		found.function = self.loader.find_symbol(probe).map(demangle);
		found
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

impl Sampler {
	fn measure(self) -> &'static str {
		match self {
			Self::Ibs => "dispatch samples",
			Self::IbsLatency => "sampled latency",
			Self::Pebs => "cycles",
		}
	}

	fn shown(self, value: f64) -> String {
		match self {
			Self::Ibs => crate::metrics::number(value).to_string(),
			Self::IbsLatency | Self::Pebs => format!("{value:.0}"),
		}
	}
}

/// For each benchmark whose time changed, the functions whose sampled self cost moved most.
pub fn table(profiles: &BTreeMap<String, [Profile; 2]>, names: &[String], sampler: Sampler) -> String {
	let mut out = String::new();
	let measure = sampler.measure();
	let event = Sampling::NAME;
	let backend = sampler.name();
	for (name, [base, head]) in names.iter().filter_map(|name| Some((name, profiles.get(name)?))) {
		let was: f64 = base.functions.values().sum();
		let shown = name.replace('|', "\\|");
		for Row {
			function,
			before,
			after,
		} in shifted(&base.functions, &head.functions)
		{
			if out.is_empty() {
				write!(
					out,
					"\nFunctions whose {measure} moved with each time change, each one's own {measure} a call on every \
					 thread, sampled with {event} ({backend}), up to five for each benchmark:\n\n\
					 | benchmark | measure | function | base | head | change (of benchmark's {measure}) |\n\
					 |---|---|---|---:|---:|---:|\n"
				)
				.expect("a String takes every write");
			}
			let change = after - before;
			let sampled = crate::metrics::SAMPLED;
			let sign = if change.is_sign_negative() { '-' } else { '+' };
			writeln!(
				out,
				"| {shown} | {measure} | {function} | {sampled}{} | {sampled}{} | \
				 {sampled}{sign}{} ({:+.2}%) |",
				sampler.shown(before),
				sampler.shown(after),
				sampler.shown(change.abs()),
				change / was * 100.0
			)
			.expect("a String takes every write");
		}
	}
	out
}

/// The function a sample in the kernel counts as.
const KERNEL: &str = "[kernel]";

/// Each standalone benchmark's hottest functions by sampled self cost a call, from its profile
/// and whether its clock brackets each call alone, in sim's [`crate::hot::triage`] table, `suite`
/// counting the benchmarks it timed. Sampling names no callers. A profile of each call alone
/// leaves the kernel out, since the `prctl`s that start and stop its sampling around every call
/// put samples of their own there.
pub fn hottest(profiles: &BTreeMap<String, (bool, Profile)>, suite: usize, all: bool, sampler: Sampler) -> String {
	let sampled = crate::metrics::SAMPLED;
	let measure = sampler.measure();
	let mut per_call = false;
	// Benchmarks timed a call at a time whose samples all fell in the kernel, which no row shows.
	let mut kernel_only = Vec::new();
	let mut benchmarks = Vec::new();
	for (name, (each_call, profile)) in profiles {
		per_call |= each_call;
		let total: f64 = profile.functions.values().sum();
		let mut ranked: Vec<(&Function, f64)> = profile
			.functions
			.iter()
			.map(|(function, &cost)| (function, cost))
			.filter(|&(function, cost)| cost > 0.0 && !(*each_call && function.name == KERNEL))
			.collect();
		ranked.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(b.0)));
		if ranked.is_empty() && *each_call && total > 0.0 {
			kernel_only.push(name.as_str());
		}
		let lines = ranked
			.into_iter()
			.take(crate::hot::SHOWN)
			.map(|(function, cost)| crate::hot::Line {
				function: function.name.clone(),
				object: function.object.clone(),
				cost: format!("{sampled}{}", sampler.shown(cost)),
				share: cost / total,
				caller: None,
			})
			.collect();
		benchmarks.push((name.clone(), lines));
	}
	let per_call_note = format!(
		"\nA benchmark timed a call at a time shows no {KERNEL} row: the syscalls that start and stop its sampling \
		 around each call put samples of their own there. Those samples still contribute to each share's denominator."
	);
	let kernel_note = if kernel_only.is_empty() {
		String::new()
	} else {
		format!("Only {KERNEL} sampled in {}.\n", kernel_only.join(", "))
	};
	let mut out = crate::hot::triage(
		&format!(
			"Hottest functions by self {measure} a call on every thread, sampled with {} ({}); --report writes \
			 every one:",
			Sampling::NAME,
			sampler.name()
		),
		&format!("self {measure}"),
		&benchmarks,
		suite,
		all,
	);
	if per_call && !(out.is_empty() && kernel_note.is_empty()) {
		writeln!(out, "{per_call_note}").expect("a String takes every write");
		out.push_str(&kernel_note);
	}
	out
}

/// Each side's profile as `--report` writes it: every function's sampled cost a call, most first.
pub fn report(profile: &Profile) -> serde_json::Value {
	let mut functions: Vec<(&Function, f64)> = profile.functions.iter().map(|(f, &c)| (f, c)).collect();
	functions.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(b.0)));
	serde_json::json!({
		"event": Sampling::NAME,
		"samples": profile.samples,
		"unit": match profile.sampler {
			Sampler::Ibs => "samples",
			Sampler::IbsLatency => "latency cycles",
			Sampler::Pebs => "cycles",
		},
		"functions": functions
			.into_iter()
			.map(|(function, cost)| serde_json::json!({
				"function": function.name,
				"object": function.object,
				"value": crate::metrics::number(cost),
			}))
			.collect::<Vec<_>>(),
	})
}

#[cfg(target_os = "linux")]
pub use linux::{Ring, arm, hand, watch};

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
		assert!(unsafe { getpid() } > 0);
		(swole_profile_bare as *const () as u64 + 4, getpid as *const () as u64)
	}

	#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
	#[test]
	fn locates_code_with_no_line_table_and_a_shared_objects() {
		let (bare, library) = bare_and_library();
		let maps = std::fs::read_to_string("/proc/self/maps").unwrap();
		let located = Samples::of(Sampler::Pebs, &[(bare, 7), (library, 5)], 0)
			.locate(&maps)
			.unwrap();
		let site = |cycles| located.sites.iter().find(|site| site.cycles == cycles).unwrap();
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

	#[cfg(target_os = "linux")]
	#[inline(never)]
	fn marker(n: u64) -> u64 {
		std::hint::black_box(n).wrapping_mul(3)
	}

	#[cfg(target_os = "linux")]
	#[test]
	fn resolves_its_own_functions_and_the_kernel() {
		assert_eq!(marker(1), 3);
		let ip = marker as *const () as u64;
		let maps = std::fs::read_to_string("/proc/self/maps").unwrap();
		let mut samples = Samples::new(Sampler::Pebs);
		samples.record(ip + 1, true, 300, None).unwrap();
		samples.record(16, true, 20, None).unwrap();
		samples.record(0xffff_ffff_8100_0000, false, 100, None).unwrap();
		let profile = samples.resolve(&maps, 10).unwrap();
		let exe = std::env::current_exe().unwrap();
		let object = super::object(exe.to_str().unwrap());
		assert_eq!(
			profile,
			Profile {
				functions: BTreeMap::from([
					(function("cargo_swole::profile::tests::marker", &object), 30.0),
					(function("[kernel]", "kernel"), 10.0),
					(function("[unmapped]", ""), 2.0),
				]),
				sampler: Sampler::Pebs,
				samples: 3,
				bare: BTreeSet::new(),
			}
		);
	}

	#[cfg(target_os = "linux")]
	#[test]
	fn reports_ibs_dispatch_samples_per_call() {
		let mut samples = Samples::new(Sampler::Ibs);
		samples.record(0x1000, true, 250_007, None).unwrap();
		let maps = "1000-2000 r-xp 0 00:00 0 [code]\n";
		let base = samples.resolve(maps, 4).unwrap();
		samples.record(0x1000, true, 500_011, None).unwrap();
		samples.record(0xffff_ffff_8100_0000, false, 750_013, None).unwrap();
		let head = samples.resolve(maps, 4).unwrap();
		assert_eq!(
			report(&head),
			serde_json::json!({
				"event": "cycles:pp",
				"samples": 3,
				"unit": "samples",
				"functions": [
					{ "function": "[code]", "object": "[code]", "value": 0.5 },
					{ "function": "[kernel]", "object": "kernel", "value": 0.25 },
				],
			})
		);
		let hot = hottest(
			&BTreeMap::from([("bench".to_owned(), (true, head.clone()))]),
			1,
			false,
			Sampler::Ibs,
		);
		assert!(hot.contains("self dispatch samples (share)"), "{hot}");
		assert!(hot.contains("| bench | [code] | [code] | ~0.5 (66.67%) | - |"), "{hot}");
		let paired = super::table(
			&BTreeMap::from([("bench".to_owned(), [base, head])]),
			&["bench".to_owned()],
			Sampler::Ibs,
		);
		assert!(paired.contains("change (of benchmark's dispatch samples)"), "{paired}");
		assert!(
			paired.contains("| dispatch samples | `[code]` | ~0.25 | ~0.5 | ~+0.25 (+100.00%) |"),
			"{paired}"
		);
	}

	fn profile(functions: &[(&str, f64)]) -> Profile {
		Profile {
			functions: functions
				.iter()
				.map(|(name, cycles)| {
					let (name, object) = name.split_once('@').unwrap_or((name, "bin"));
					(function(name, object), *cycles)
				})
				.collect(),
			sampler: Sampler::Pebs,
			samples: 1000,
			bare: BTreeSet::new(),
		}
	}

	fn table(base: &[(&str, f64)], head: &[(&str, f64)]) -> String {
		let profiles = BTreeMap::from([("bench".to_owned(), [profile(base), profile(head)])]);
		super::table(&profiles, &["bench".to_owned()], Sampler::Pebs)
	}

	#[test]
	fn prints_sampled_cycles_in_sims_table_shape() {
		let table = table(
			&[("decode", 1000.0), ("alloc", 500.0), ("main", 100.0), ("gone", 40.0)],
			&[("decode", 1400.0), ("alloc", 560.0), ("main", 100.0), ("new", 30.0)],
		);
		assert!(table.starts_with(
			"\nFunctions whose cycles moved with each time change, each one's own cycles a call on every thread, \
			 sampled with cycles:pp (PEBS)"
		));
		let rows: Vec<&str> = table.lines().filter(|row| row.starts_with("| bench |")).collect();
		// +400 and +60 and +30 and -40 make +450: decode alone is the majority, past the least three.
		assert_eq!(rows.len(), 3, "{table}");
		assert_eq!(
			rows[0],
			"| bench | cycles | `decode` | ~1000 | ~1400 | ~+400 (+24.39%) |"
		);
		assert!(rows[1].contains("`alloc` | ~500 | ~560 | ~+60"), "{table}");
		assert!(rows[2].contains("`new` (not in base) | ~0 | ~30 | ~+30"), "{table}");
		assert!(!table.contains("gone"), "{table}");
		assert_eq!(super::table(&BTreeMap::new(), &[], Sampler::Pebs), "");
	}

	#[test]
	fn tables_each_benchmarks_hottest_in_sims_triage_shape() {
		let hot = |n: usize, each_call: bool| -> BTreeMap<String, (bool, Profile)> {
			(0..n)
				.map(|i| {
					let profile = profile(&[
						("[kernel]@kernel", 700.0),
						("decode", 600.0),
						("memcpy@libc.so.6", 300.0),
						("main", 75.0),
						("x|y", 25.0),
						("idle", 0.0),
					]);
					(format!("n{i:02}"), (each_call, profile))
				})
				.collect()
		};
		let rows = |table: &str| table.lines().filter(|row| row.starts_with("| n")).count();
		let small = hottest(&hot(1, false), 1, false, Sampler::Pebs);
		assert!(
			small.starts_with(
				"\nHottest functions by self cycles a call on every thread, sampled with cycles:pp (PEBS)"
			)
		);
		let shown: Vec<&str> = small.lines().filter(|row| row.starts_with("| n00 |")).collect();
		assert_eq!(
			shown,
			[
				"| n00 | [kernel] | kernel | ~700 (41.18%) | - |",
				"| n00 | decode | bin | ~600 (35.29%) | - |",
				"| n00 | memcpy | libc.so.6 | ~300 (17.65%) | - |",
			],
			"{small}"
		);
		assert!(
			!small.contains("--all-details prints") && !small.contains("no [kernel] row"),
			"{small}"
		);
		// Timed a call at a time, the kernel's cycles hold the sampling's own toggles.
		let each_call = hottest(&hot(1, true), 1, false, Sampler::Pebs);
		let shown: Vec<&str> = each_call.lines().filter(|row| row.starts_with("| n00 |")).collect();
		assert_eq!(shown[0], "| n00 | decode | bin | ~600 (35.29%) | - |", "{each_call}");
		assert!(shown.iter().all(|row| !row.contains("[kernel]")), "{each_call}");
		assert!(each_call.contains("shows no [kernel] row"), "{each_call}");
		// A suite past the small one's size shows each benchmark's hottest alone, unless asked for
		// all, by the benchmarks it timed rather than those it profiled.
		let large = hottest(
			&hot(crate::metrics::SMALL + 1, false),
			crate::metrics::SMALL + 1,
			false,
			Sampler::Pebs,
		);
		assert_eq!(rows(&large), crate::metrics::SMALL + 1);
		assert!(large.contains("--all-details prints up to 3"), "{large}");
		let fewer = hottest(
			&hot(crate::metrics::SMALL, false),
			crate::metrics::SMALL + 1,
			false,
			Sampler::Pebs,
		);
		assert_eq!(rows(&fewer), crate::metrics::SMALL);
		let all = hottest(
			&hot(crate::metrics::SMALL + 1, false),
			crate::metrics::SMALL + 1,
			true,
			Sampler::Pebs,
		);
		assert_eq!(rows(&all), 3 * (crate::metrics::SMALL + 1));
		assert_eq!(hottest(&BTreeMap::new(), 0, false, Sampler::Pebs), "");
		// One timed a call at a time whose samples all fell in the kernel is named, even alone.
		let kernel = BTreeMap::from([("k".to_owned(), (true, profile(&[("[kernel]@kernel", 50.0)])))]);
		let kernel = hottest(&kernel, 1, false, Sampler::Pebs);
		assert!(
			kernel.contains("shows no [kernel] row") && kernel.ends_with("Only [kernel] sampled in k.\n"),
			"{kernel:?}"
		);
		let both = hot(1, true);
		let both = hottest(
			&both
				.into_iter()
				.chain([("k".to_owned(), (true, profile(&[("[kernel]@kernel", 50.0)])))])
				.collect(),
			2,
			false,
			Sampler::Pebs,
		);
		assert!(both.ends_with("Only [kernel] sampled in k.\n"), "{both:?}");
	}

	#[test]
	fn reports_every_function_most_first() {
		let report = report(&profile(&[("a", 1.5), ("b", 30.0)]));
		assert_eq!(
			report,
			serde_json::json!({
				"event": "cycles:pp",
				"samples": 1000,
				"unit": "cycles",
				"functions": [
					{ "function": "b", "object": "bin", "value": 30 },
					{ "function": "a", "object": "bin", "value": 1.5 },
				],
			})
		);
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
	/// the target holds none of them, and hand each to swole: what receives them once it has run.
	pub fn arm(command: &mut std::process::Command, sampling: &Sampling, cpus: &[usize]) -> Result<Armed, String> {
		let sampling = sampling.clone();
		hand(command, cpus, 1, move |cpu, fds| {
			fds[0] = sampling.open(cpu)?;
			Ok(())
		})
	}

	/// Has `command` open `per` events on each of `cpus` with `open`, which fills one CPU's
	/// descriptors, just before it `exec`s, where the target holds none of them, and hand each to
	/// swole, a CPU's in order: what receives them once it has run. `open` runs between fork and
	/// exec, so it makes system calls alone, and opens each event closed on exec.
	pub fn hand(
		command: &mut std::process::Command,
		cpus: &[usize],
		per: usize,
		open: impl Fn(i32, &mut [i32]) -> std::io::Result<()> + Send + Sync + 'static,
	) -> Result<Armed, String> {
		use std::os::unix::process::CommandExt;
		assert!(
			(1..=CHUNK).contains(&per),
			"a message hands over a CPU's events at once"
		);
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
		let count = cpus.len() * per;
		// Built before the fork, which the child only writes into.
		let mut control = vec![0u64; space(CHUNK) / 8];
		let mut fds = vec![0i32; CHUNK];
		// SAFETY: between fork and exec it makes only system calls, into buffers built before.
		unsafe {
			command.pre_exec(move || {
				for chunk in cpus.chunks(CHUNK / per) {
					for (fds, &cpu) in fds.chunks_mut(per).zip(chunk) {
						open(cpu, fds)?;
					}
					send(sender, &fds[..chunk.len() * per], &mut control)?;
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
		pub fn rings(self, pid: u32, sampler: Sampler) -> Result<Rings, String> {
			let rings = self.receive()?.into_iter().map(Ring::map).collect::<Result<_, _>>()?;
			Ok(Rings { rings, pid, sampler })
		}

		/// Every event the process, now started, handed over, in the order it opened them.
		pub fn receive(self) -> Result<Vec<OwnedFd>, String> {
			let Self { socket, sender, count } = self;
			drop(sender);
			let mut fds = Vec::with_capacity(count);
			let mut control = vec![0u64; space(CHUNK) / 8];
			while fds.len() < count {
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
				let buffer = control.as_ptr().cast::<u8>();
				// SAFETY: the kernel wrote one header of this kind and its descriptors, as sent.
				let header = unsafe { buffer.cast::<CmsgHdr>().read() };
				if message.controllen < HEADER || header.level != SOL_SOCKET || header.kind != SCM_RIGHTS {
					return Err("the benchmark handed over no perf events".to_owned());
				}
				for i in 0..(header.len - HEADER) / 4 {
					// SAFETY: as above; each is a new descriptor, which nothing else owns.
					let fd = unsafe { buffer.add(HEADER + 4 * i).cast::<i32>().read_unaligned() };
					fds.push(unsafe { OwnedFd::from_raw_fd(fd) });
				}
			}
			Ok(fds)
		}
	}

	/// What `run` returns, run on a thread of its own while this one calls `read` each time one of
	/// the ring buffers whose descriptors are `fds` passes its watermark, and once more as `run`
	/// returns. `whose` names the rings in its errors, as "a profile's".
	pub fn watch<T: Send>(
		whose: &str,
		fds: &[i32],
		run: impl FnOnce() -> T + Send,
		mut read: impl FnMut() -> Result<(), String>,
	) -> Result<T, String> {
		let (wake, done) = std::io::pipe().map_err(|e| format!("cannot open a pipe: {e}"))?;
		// Drop the read callback before the scope joins the worker, even when a read fails.
		std::thread::scope(move |scope| {
			// Its end of the pipe closes as it returns, which wakes the reader one last time.
			let worker = scope.spawn(move || {
				let out = run();
				drop(done);
				out
			});
			let mut polled: Vec<PollFd> = fds
				.iter()
				.copied()
				.chain([wake.as_raw_fd()])
				.map(|fd| PollFd {
					fd,
					events: POLLIN,
					revents: 0,
				})
				.collect();
			loop {
				// SAFETY: `polled` holds `polled.len()` entries the call writes the events of.
				if unsafe { poll(polled.as_mut_ptr(), polled.len() as u64, -1) } < 0 {
					let err = std::io::Error::last_os_error();
					if err.kind() == std::io::ErrorKind::Interrupted {
						continue;
					}
					return Err(format!("cannot wait on {whose} ring buffers: {err}"));
				}
				read()?;
				let (rings, wake) = polled.split_at(polled.len() - 1);
				if rings.iter().any(|fd| fd.revents & (POLLERR | POLLHUP | POLLNVAL) != 0) {
					return Err(format!("{whose} ring buffer closed while it was read"));
				}
				if wake[0].revents != 0 {
					break;
				}
			}
			Ok(worker.join().unwrap_or_else(|panic| std::panic::resume_unwind(panic)))
		})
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
		/// The process whose samples count, of all that ran on the CPUs.
		pid: u32,
		sampler: Sampler,
	}

	impl Rings {
		/// What `run` returns, and every sample of the process taken meanwhile, read as each ring
		/// fills past its watermark, so a call of any length fits in rings sized for the locked
		/// memory a user may have. A ring still fills, and counts in [`Samples::filled`], when the
		/// reader falls behind.
		pub fn during<T: Send>(&mut self, run: impl FnOnce() -> T + Send) -> Result<(T, Samples), String> {
			let fds: Vec<i32> = self.rings.iter().map(|ring| ring.fd().as_raw_fd()).collect();
			let mut samples = Samples::new(self.sampler);
			let out = watch("a profile's", &fds, run, || {
				for ring in &mut self.rings {
					ring.drain(self.pid, &mut samples)?;
				}
				Ok(())
			})?;
			Ok((out, samples))
		}

		/// How long each event has been enabled and running so far, to pass [`Rings::scheduled`]
		/// as where its check starts.
		pub fn times(&self) -> Result<Vec<Times>, String> {
			use std::io::Read;
			self.rings
				.iter()
				.map(|ring| {
					let mut bytes = [0u8; 24];
					let file = ring
						.fd()
						.try_clone()
						.map_err(|e| format!("cannot read a sampling event: {e}"))?;
					std::fs::File::from(file)
						.read_exact(&mut bytes)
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
				Sampler::Ibs | Sampler::Pebs => MOST_RECORD,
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
				Sampler::Ibs | Sampler::Pebs => None,
			};
			let user = misc & PERF_RECORD_MISC_CPUMODE_MASK == PERF_RECORD_MISC_USER;
			self.record(ip, user, period, raw)
		}
	}

	/// A sampling event's ring buffer, mapped: a header page, then the data the kernel writes.
	pub struct Ring {
		fd: OwnedFd,
		base: *mut u8,
		len: usize,
		/// Where the data starts past the header, and its size.
		offset: usize,
		size: usize,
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
			let len = (1 + pages) * page;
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
				return Err(format!(
					"cannot map a {} KiB ring buffer for samples: {}, as past what the kernel lets a user lock \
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
			Ok(Self {
				fd,
				base,
				len,
				offset,
				size,
			})
		}

		/// The event whose ring buffer it is.
		pub fn fd(&self) -> &OwnedFd {
			&self.fd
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
		pub fn records(
			&mut self,
			most: usize,
			mut each: impl FnMut(u32, u16, &[u8]) -> Result<(), String>,
		) -> Result<bool, String> {
			let head = self.word(DATA_HEAD).load(Ordering::Acquire);
			let mut tail = self.word(DATA_TAIL).load(Ordering::Relaxed);
			// Without room for another record, the kernel dropped what came next, and says so only
			// in a record it writes once there is room again, which may never come. It keeps a
			// byte of the ring free, so a record fits only in less than the rest.
			let filled = head - tail >= (self.size - most) as u64;
			while tail < head {
				let header = self.copy(tail, 8);
				let kind = u32::from_ne_bytes(header[0..4].try_into().expect("4 bytes"));
				let misc = u16::from_ne_bytes(header[4..6].try_into().expect("2 bytes"));
				let size = u16::from_ne_bytes(header[6..8].try_into().expect("2 bytes")) as u64;
				if size < 8 || tail + size > head {
					return Err(format!(
						"a perf ring buffer holds a record of {size} bytes, which no kernel writes"
					));
				}
				each(kind, misc, &self.copy(tail, size as usize))?;
				tail += size;
			}
			self.word(DATA_TAIL).store(tail, Ordering::Release);
			Ok(filled)
		}

		/// `len` bytes of data from `at`, which may wrap around the data's end.
		fn copy(&self, at: u64, len: usize) -> Vec<u8> {
			(0..len)
				.map(|i| {
					let index = self.offset + (at as usize + i) % self.size;
					// SAFETY: the index lies within the mapped data.
					unsafe { self.base.add(index).read_volatile() }
				})
				.collect()
		}
	}

	impl Drop for Ring {
		fn drop(&mut self) {
			// SAFETY: the mapping made in `map`, of this length.
			unsafe { munmap(self.base.cast(), self.len) };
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
			let capacity = ring.size / MOST_RECORD;
			let head = ring.word(DATA_HEAD);
			let samples = std::thread::scope(|scope| {
				let (stop, running) = mpsc::channel::<()>();
				let (drained, progress) = mpsc::channel();
				let reader = scope.spawn(move || {
					let mut ring = Ring::map_pages(reader_fd, 1).unwrap();
					let fds = [ring.fd().as_raw_fd()];
					let mut samples = Samples::new(Sampler::Pebs);
					watch(
						"a profile's",
						&fds,
						move || {
							let _ = running.recv();
						},
						{
							let (ring, samples) = (&mut ring, &mut samples);
							move || {
								ring.drain(std::process::id(), samples)?;
								let _ = drained.send(ring.word(DATA_TAIL).load(Ordering::Relaxed));
								Ok(())
							}
						},
					)
					.unwrap();
					samples
				});
				let deadline = Instant::now() + WATCHDOG;
				// Linux wakes the reader when the head moves past each watermark. Wait for its
				// tail before producing more, so descheduling the reader cannot fill this ring.
				// Read past three rings since throttle and unthrottle records also move the head.
				for mark in (watermark as u64..=3 * ring.size as u64).step_by(watermark as usize) {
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
	}
}
