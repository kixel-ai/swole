//! `swole inspect --native`: where a benchmark's cycles fall on this host's hardware, by function,
//! source line, and instruction, from precise cycle samples (`cycles:pp`) that Intel's PEBS or
//! AMD's IBS op takes of its timed calls on one pinned performance core, 20,000 of them.
//!
//! PEBS records the instruction that was retiring when its counter overflowed, so a stall's
//! samples land on the stalled instruction rather than the next, and each stands for its period's
//! cycles. IBS tags the next op the core dispatches instead, which spreads a stall's samples over
//! the loop around it, so each IBS sample weighs its op's tag-to-complete latency: where ops wait,
//! not a share of cycles, since ops in flight together each count the wait they share. Any other
//! host is refused, as is one whose PMU takes no precise samples: imprecise cycles land samples on
//! the wrong instruction, and a PMU such as Arm's opens `cycles:pp` as imprecise cycles without a
//! word.

use std::collections::{BTreeMap, HashMap, btree_map::Entry};
use std::fmt::Write as _;
use std::path::Path;
use std::time::Duration;

use serde_json::{Value, json};

use super::{DISASSEMBLED, Elf, FUNCTIONS, Insn, LINES, LISTED, Name, Tree, find, group};
use crate::perf::Sampler;
use crate::profile::Function;
use crate::sampling::{Object, Site};
use crate::{Options, cargo, perf};

#[cfg(test)]
struct TestPath(std::path::PathBuf);

#[cfg(test)]
impl Drop for TestPath {
	fn drop(&mut self) {
		let _ = std::fs::remove_dir_all(&self.0);
	}
}

/// The PMU of AMD's instruction-based sampling.
const IBS: &str = "ibs_op";

/// Whether this host lets `swole inspect --native` sample, and with what, as `swole doctor` reports it.
pub(crate) fn probe() -> Result<Sampler, perf::Unsampled> {
	// Off Linux, the sampler's own probe says sampling is Linux's, which no CPU check should hide.
	if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
		supported(Path::new(perf::PMUS), vendor().as_deref()).map_err(perf::Unsampled::Unsupported)?;
	}
	perf::Sampling::precise().map(|(_, sampling)| sampling.sampler)
}

/// The function a sample in the kernel counts as.
const KERNEL: &str = "[kernel]";

/// Samples the benchmark `query` names, or holds part of, and prints where its cycles fall.
pub(super) fn inspect(query: &str, options: &Options) -> Result<(), String> {
	if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
		supported(Path::new(perf::PMUS), vendor().as_deref())?;
	}
	let (pmu, sampling) = precise(perf::Sampling::precise().map_err(perf::Unsampled::why))?;
	let periods = perf::periods_for(perf::max_sample_rate(), perf::cpu_max_hz(&pmu.cpus));
	if periods.len() > 1 {
		eprintln!(
			"swole: sampling with {} by {} on PMU {}{}, every {} cycles, or {} while the kernel throttles it",
			perf::Sampling::NAME,
			sampling.sampler.name(),
			pmu.name,
			weighted(sampling.sampler),
			periods[0],
			periods[1..]
				.iter()
				.map(u64::to_string)
				.collect::<Vec<_>>()
				.join(" then ")
		);
	} else {
		eprintln!(
			"swole: sampling with {} by {} on PMU {}{}, every {} cycles",
			perf::Sampling::NAME,
			sampling.sampler.name(),
			pmu.name,
			weighted(sampling.sampler),
			periods[0],
		);
	}
	let preload = crate::preload::threads()?;
	eprintln!("swole: building the working tree");
	let dir = Path::new(".")
		.canonicalize()
		.map_err(|e| format!("cannot resolve the working tree: {e}"))?;
	let found = cargo::discover(&dir, &options.build_args(&options.cargo, true))?;
	let job = find(&found, Name::Part(query), &dir)?;
	let name = job.expect.clone().expect("a picked job names its benchmark");
	let tree = Tree::find(&dir, &options.cargo, false)?;
	// Locked once the build is done, and released once the samples are read, so the run holds the
	// host's bench lock only while it samples.
	let (sampled, cpu) = {
		let reservation = crate::cores::reserve(Some(&pmu))?
			.ok_or("swole inspect --native samples on a pinned CPU, which swole pins on Linux alone")?;
		eprintln!("swole: {}", reservation.describe());
		let cpu = reservation.cpu();
		eprintln!(
			"swole: timing {name}, then sampling its calls, aiming for {} samples within {} s",
			group(crate::bench::INSPECTED),
			crate::bench::INSPECT_WALL.as_secs()
		);
		let work = crate::work(&dir)?;
		let sampled = crate::bench::inspect(&job, &sampling, periods, cpu, &preload, &work, |taken| {
			let (sites, objects) = taken.samples.locate_with_objects(taken.maps)?;
			Profile::new_with_objects(sites, Some(&objects), taken, &tree).map_err(|why| format!("{name}: {why}"))
		})?;
		work.remove()?;
		(sampled, cpu)
	};
	let how = How {
		by: sampling.sampler.name(),
		pmu: &pmu.name,
		cpu,
	};
	if options.json {
		crate::print_json(&sampled.document(&name, &how, &tree))
	} else {
		crate::write_stdout(&sampled.render(&name, &how, &tree))
	}
}

/// This CPU's vendor, as CPUID names it, such as `GenuineIntel`; none off x86_64.
fn vendor() -> Option<String> {
	#[cfg(target_arch = "x86_64")]
	{
		let id = std::arch::x86_64::__cpuid(0);
		let bytes: Vec<u8> = [id.ebx, id.edx, id.ecx]
			.iter()
			.flat_map(|word| word.to_le_bytes())
			.collect();
		Some(String::from_utf8_lossy(&bytes).into_owned())
	}
	#[cfg(not(target_arch = "x86_64"))]
	None
}

/// Fails unless the host samples precisely, by its PMUs under `pmus` and its CPU's `vendor`: one
/// with AMD's IBS op, whose raw data weighs each sample, or an Intel one, whose PEBS lands each.
fn supported(pmus: &Path, vendor: Option<&str>) -> Result<(), String> {
	if pmus.join(IBS).exists() || vendor == Some(INTEL) {
		return Ok(());
	}
	Err(format!(
		"swole inspect --native samples Intel's PEBS or AMD's IBS op alone, and this host's CPU is {}, with no {IBS} \
		 PMU: another PMU may open {} as imprecise cycles, whose samples land past the instruction that took them. \
		 Inspect it simulated with swole inspect <benchmark>",
		vendor.unwrap_or("not x86_64"),
		perf::Sampling::NAME
	))
}

/// How `sampler`'s samples are weighed, past the period's cycles each stands for.
fn weighted(sampler: Sampler) -> &'static str {
	match sampler {
		Sampler::IbsLatency => ", each weighted by its op's tag-to-complete latency",
		Sampler::Pebs => "",
	}
}

/// What CPUID names Intel's CPUs.
const INTEL: &str = "GenuineIntel";

/// The precise sampling a probe found, or why it found none: `inspect --native` never falls back to
/// imprecise cycles, whose samples land past the instruction that took them.
fn precise<T>(probed: Result<T, String>) -> Result<T, String> {
	probed.map_err(|why| {
		format!(
			"swole inspect --native samples precise cycles ({}) alone, never imprecise ones: {why}",
			perf::Sampling::NAME
		)
	})
}

/// What sampled the benchmark, for the report's first line.
struct How<'a> {
	by: &'a str,
	pmu: &'a str,
	cpu: usize,
}

/// What a benchmark's samples say, each share of everything they weigh, so samples no line or
/// instruction holds still count against those that one does.
struct Profile {
	/// What took the samples, and so what each weighs: PEBS's its period's cycles, IBS's its op's
	/// latency in cycles.
	sampler: Sampler,
	/// How many samples, over how many calls, what those took, what the samples weigh in all, and
	/// the cycles each one stands for.
	samples: u64,
	calls: u64,
	timed: Duration,
	cycles: u64,
	period: u64,
	/// The IBS samples that weigh nothing, since the hardware recorded no address or no consistent
	/// latency for their op.
	unweighed: u64,
	/// Whether another thread ran beside the benchmark, and whether its clock brackets each call
	/// alone, so the `prctl`s that start and stop the sampling around every call put kernel cycles
	/// of their own in it.
	threaded: bool,
	each_call: bool,
	/// Each function's cycles, the most first.
	functions: Vec<(Function, u64)>,
	/// Each source line's cycles, by its shown file and line, with the file as the debug info names
	/// it, the most first.
	lines: Vec<((String, u64), (u64, String))>,
	/// The cycles of samples with no source line.
	unlined: u64,
	/// The hottest symbols' annotated disassembly.
	listings: Vec<Listing>,
}

/// A symbol of an ELF file: the file, as the kernel maps it, and the symbol's address and size.
type Held = (String, u64, u64);

/// One symbol's disassembly, with each instruction's sampled cycles and source line.
struct Listing {
	name: String,
	object: String,
	size: u64,
	cycles: u64,
	insns: Vec<Insn>,
	/// Each sampled instruction's cycles and line, by address.
	sampled: BTreeMap<u64, (u64, Option<(String, u64)>)>,
}

impl Listing {
	fn hottest(&self) -> Vec<usize> {
		super::hottest(&self.insns, |at| self.sampled.get(&at).map(|(cycles, _)| *cycles))
	}
}

impl Profile {
	/// Rolls `sites` up by function, line, and symbol, and disassembles the hottest symbols, while
	/// the files `taken` ran are there to read.
	#[cfg(all(test, target_os = "linux", target_arch = "x86_64"))]
	fn new(sites: Vec<Site>, taken: &crate::bench::Taken, tree: &Tree) -> Result<Self, String> {
		Self::new_with_objects(sites, None, taken, tree)
	}

	fn new_with_objects(
		sites: Vec<Site>,
		objects: Option<&HashMap<String, Object>>,
		taken: &crate::bench::Taken,
		tree: &Tree,
	) -> Result<Self, String> {
		let cycles: u64 = sites.iter().map(|site| site.cycles).sum();
		// Every sample weighed nothing, as IBS ops that all completed as they were tagged would.
		if cycles == 0 {
			return Err(format!(
				"its {} samples weigh nothing in all, so they place nothing",
				taken.samples.count()
			));
		}
		let mut functions: BTreeMap<Function, u64> = BTreeMap::new();
		// By the path the report shows, which one file named two ways in two units' debug info shares.
		let mut lines: BTreeMap<(String, u64), (u64, String)> = BTreeMap::new();
		let mut unlined = 0;
		// Each symbol's sites, by the file that holds it and its address and size.
		let mut symbols: BTreeMap<Held, Vec<&Site>> = BTreeMap::new();
		for site in &sites {
			*functions.entry(site.function.clone()).or_default() += site.cycles;
			match &site.line {
				Some((file, line)) => {
					lines
						.entry((tree.shown(file), *line))
						.or_insert_with(|| (0, file.clone()))
						.0 += site.cycles;
				}
				None => unlined += site.cycles,
			}
			if let (Some(path), Some((start, size, _))) = (&site.path, &site.symbol) {
				symbols.entry((path.clone(), *start, *size)).or_default().push(site);
			}
		}
		let mut hottest: Vec<(u64, &Held)> = symbols
			.iter()
			.map(|(held, sites)| (sites.iter().map(|site| site.cycles).sum(), held))
			.collect();
		hottest.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(b.1)));
		let mut listings = Vec::new();
		let mut files = BTreeMap::new();
		for (cycles, held) in hottest.into_iter().take(DISASSEMBLED) {
			let (path, start, size) = held;
			let sites = &symbols[held];
			let elf = match files.entry(path) {
				Entry::Occupied(entry) => entry.into_mut(),
				Entry::Vacant(entry) => {
					let loaded = match objects.and_then(|map| map.get(path)) {
						Some(object) => Elf::from_object(object)?,
						None => Elf::load(Path::new(path))?,
					};
					entry.insert(loaded)
				}
			};
			let insns = elf.decode(*start, *size)?;
			// By address, which two mappings of one file share.
			let mut sampled: BTreeMap<u64, (u64, Option<(String, u64)>)> = BTreeMap::new();
			for site in sites {
				if let Some(address) = site.address {
					sampled.entry(address).or_insert_with(|| (0, site.line.clone())).0 += site.cycles;
				}
			}
			// A sample that starts no decoded instruction was misread.
			if let Some(stray) = sampled
				.keys()
				.find(|&&address| insns.binary_search_by_key(&address, |insn| insn.address).is_err())
			{
				return Err(format!(
					"a sample of {} lies at {stray:#x}, where no instruction of {path} starts",
					sites[0].function.name
				));
			}
			let (_, _, name) = sites[0].symbol.as_ref().expect("grouped by symbol");
			listings.push(Listing {
				name: name.clone(),
				object: sites[0].function.object.clone(),
				size: *size,
				cycles,
				insns,
				sampled,
			});
		}
		let mut functions: Vec<(Function, u64)> = functions.into_iter().collect();
		functions.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
		let mut lines: Vec<_> = lines.into_iter().collect();
		lines.sort_by(|a, b| b.1.0.cmp(&a.1.0).then(a.0.cmp(&b.0)));
		Ok(Self {
			sampler: taken.samples.sampler(),
			samples: taken.samples.count(),
			calls: taken.calls,
			timed: taken.timed,
			cycles,
			period: taken.period,
			unweighed: taken.samples.unweighed,
			threaded: taken.threaded,
			each_call: taken.window == "call",
			functions,
			lines,
			unlined,
			listings,
		})
	}

	fn hot_functions(&self) -> impl Iterator<Item = &(Function, u64)> {
		self.functions
			.iter()
			.filter(|(function, _)| !(self.each_call && function.name == KERNEL))
			.take(FUNCTIONS)
	}

	/// The denominator includes every sample, even the kernel's when its row is hidden.
	fn fraction(&self, weight: u64) -> f64 {
		weight as f64 / self.cycles as f64
	}

	/// `cycles` as a share of everything the samples weigh.
	fn share(&self, cycles: u64) -> String {
		format!("{:.2}%", self.fraction(cycles) * 100.0)
	}

	/// What its samples weigh, as its report names it.
	fn measure(&self) -> &'static str {
		match self.sampler {
			Sampler::IbsLatency => "latency",
			Sampler::Pebs => "cycles",
		}
	}

	/// What a share is of, after "{share} of".
	fn whole(&self) -> &'static str {
		match self.sampler {
			Sampler::IbsLatency => "sampled latency",
			Sampler::Pebs => "samples",
		}
	}

	/// Keep sampled weights separate from simulated counts. IBS weighs overlapping latencies.
	fn document(&self, name: &str, how: &How, tree: &Tree) -> Value {
		let functions: Vec<_> = self
			.hot_functions()
			.map(|(function, weight)| {
				json!({
					"function": function.name, "object": function.object,
					"weight": weight, "share": self.fraction(*weight),
				})
			})
			.collect();
		let mut cache = BTreeMap::new();
		let lines: Vec<_> = self
			.lines
			.iter()
			.take(LINES)
			.map(|((shown, line), (weight, file))| {
				json!({
					"file": shown, "line": line, "source": tree.source(&mut cache, file, *line),
					"weight": weight, "share": self.fraction(*weight),
				})
			})
			.collect();
		let disassembly: Vec<_> = self
			.listings
			.iter()
			.map(|listing| {
				let entries: Vec<_> = listing
					.hottest()
					.into_iter()
					.map(|i| {
						let insn = &listing.insns[i];
						let (weight, at) = &listing.sampled[&insn.address];
						json!({
							"address": format!("{:#x}", insn.address), "text": insn.text,
							"file": at.as_ref().map(|(file, _)| tree.shown(file)),
							"line": at.as_ref().map(|(_, line)| line),
							"weight": weight, "share": self.fraction(*weight),
						})
					})
					.collect();
				json!({
					"function": listing.name, "object": listing.object, "code_bytes": listing.size,
					"weight": listing.cycles, "share": self.fraction(listing.cycles),
					"truncated": listing.sampled.len() > LISTED, "entries": entries,
				})
			})
			.collect();
		json!({
			"schema_version": 1, "mode": "native", "benchmark": name,
			"head": {
				"cpu": how.cpu, "pmu": how.pmu, "sampler": how.by, "event": perf::Sampling::NAME,
				"measure": self.measure(), "period_cycles": self.period, "samples": self.samples,
				"target_samples": crate::bench::INSPECTED, "unweighed": self.unweighed,
				"calls": self.calls, "timed_ns": self.timed.as_nanos(), "threaded": self.threaded,
				"each_call": self.each_call, "weight": self.cycles, "unlocated_weight": self.unlined,
			},
			"functions": functions, "lines": lines, "disassembly": disassembly,
		})
	}

	/// Everything `swole inspect --native` prints about the benchmark `name`, sampled as `how` says.
	fn render(&self, name: &str, how: &How, tree: &Tree) -> String {
		let mut out = String::new();
		let _ = writeln!(
			out,
			"{name}: {} samples of {} by {}, every {} cycles{}, over {:.2} s of {} calls on CPU {} (PMU {})\n",
			group(self.samples),
			perf::Sampling::NAME,
			how.by,
			group(self.period),
			weighted(self.sampler),
			self.timed.as_secs_f64(),
			group(self.calls),
			how.cpu,
			how.pmu,
		);
		out.push_str(match self.sampler {
			Sampler::IbsLatency => {
				"Each share is of the sampled ops' latency, each op's cycles from dispatch until its result was ready, \
				 not of cycles: ops in flight together each count the wait they share, so an op waiting on a stalled \
				 one's result takes part of its stall. Shares find where ops wait, such as on a load that misses the \
				 cache. Sampled on this host's hardware, they move with the host's load and with whatever runs on the \
				 core's other hardware thread, so they are one run's, not exact.\n"
			}
			Sampler::Pebs => {
				"Each share is of every sampled cycle, sampled on this host's hardware: shares move with the host's \
				 load and with whatever runs on the core's other hardware thread, so they are one run's, not exact.\n"
			}
		});
		if self.samples < crate::bench::INSPECTED {
			let _ = writeln!(
				out,
				"Sampling stopped at its {} s limit with {} of the {} samples it aims for, so shares can move further \
				 between runs.",
				crate::bench::INSPECT_WALL.as_secs(),
				group(self.samples),
				group(crate::bench::INSPECTED)
			);
		}
		if self.unweighed > 0 {
			let _ = writeln!(
				out,
				"{} of the samples ({:.2}%) weigh nothing, since the hardware recorded no address or no consistent \
				 latency for their op.",
				group(self.unweighed),
				self.unweighed as f64 / self.samples as f64 * 100.0
			);
		}
		if self.threaded {
			let _ = writeln!(
				out,
				"Another thread ran beside the benchmark, pinned to the same CPU, whose {} these shares hold too.",
				self.measure()
			);
		}
		let _ = writeln!(
			out,
			"\nHottest functions by sampled self {}, each sample at its innermost inlined frame outside Rust's \
			 standard library:\n\n| function | object | share |\n|---|---|---:|",
			self.measure()
		);
		for (function, cycles) in self.hot_functions() {
			let _ = writeln!(
				out,
				"| {} | {} | {} |",
				function.name.replace('|', "\\|"),
				function.object.replace('|', "\\|"),
				self.share(*cycles)
			);
		}
		if self.each_call {
			let _ = writeln!(
				out,
				"\nIts clock brackets each call alone, so the syscalls that start and stop its sampling around each \
				 call put {} of their own in the kernel: no {KERNEL} row shows, though each share still divides by \
				 its {}.",
				self.measure(),
				self.measure()
			);
		}
		let mut cache = BTreeMap::new();
		if self.lines.is_empty() {
			out.push_str("\nNo sample has a source line.\n");
		} else {
			let _ = writeln!(
				out,
				"\nHottest source lines:\n\n| line | source | share |\n|---|---|---:|"
			);
			for ((shown, line), (cycles, file)) in self.lines.iter().take(LINES) {
				let text = tree.source(&mut cache, file, *line);
				let _ = writeln!(
					out,
					"| {shown}:{line} | `{}` | {} |",
					text.replace('|', "\\|").replace('`', "'"),
					self.share(*cycles)
				);
			}
		}
		if self.unlined > 0 {
			let _ = writeln!(
				out,
				"\n{} of {} is in code with no source line, such as code with no line table (`global_asm!`), a \
				 library's without debug info, or the kernel's.",
				self.share(self.unlined),
				self.whole()
			);
		}
		for listing in &self.listings {
			self.listing(&mut out, listing, tree);
		}
		if self.listings.is_empty() {
			out.push_str("\nNo sample is in a symbol of an ELF file, so there is no code to disassemble.\n");
		}
		out
	}

	/// `listing`'s sampled instructions with each one's share, address order, the hottest
	/// [`LISTED`] when more were sampled, and where in the source each is.
	fn listing(&self, out: &mut String, listing: &Listing, tree: &Tree) {
		let _ = writeln!(
			out,
			"\n{} in {} ({} code bytes, {} of {}):\n\n```",
			listing.name,
			listing.object,
			group(listing.size),
			self.share(listing.cycles),
			self.whole()
		);
		let sampled = |i: usize| listing.sampled.get(&listing.insns[i].address);
		let kept = listing.hottest();
		let _ = writeln!(out, "{:>8} {:>8}  instruction  (source)", "address", "share");
		let mut skipped = 0;
		let gap = |out: &mut String, skipped: &mut usize| {
			if *skipped > 0 {
				let _ = writeln!(
					out,
					"{:>8} … {skipped} instruction(s) not sampled, or not among the hottest",
					""
				);
				*skipped = 0;
			}
		};
		for (i, insn) in listing.insns.iter().enumerate() {
			let Some((cycles, line)) = sampled(i).filter(|_| kept.binary_search(&i).is_ok()) else {
				skipped += 1;
				continue;
			};
			gap(out, &mut skipped);
			let source = line.as_ref().map_or("no line".to_owned(), |(file, line)| {
				format!("{}:{line}", tree.shown(file))
			});
			let _ = writeln!(
				out,
				"{:>8x} {:>8}  {}  ({source})",
				insn.address,
				self.share(*cycles),
				insn.text
			);
		}
		gap(out, &mut skipped);
		out.push_str("```\n");
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
	#[test]
	fn disassembles_code_with_no_line_table_and_a_shared_objects() {
		let (bare, library) = crate::sampling::tests::bare_and_library();
		let maps = std::fs::read_to_string("/proc/self/maps").unwrap();
		let period = perf::PERIODS[0];
		let samples = crate::sampling::Samples::of(Sampler::Pebs, &[(bare, 3 * period), (library, period)], period);
		let mut sites = samples.locate(&maps).unwrap();
		let taken = crate::bench::Taken {
			samples: &samples,
			maps: &maps,
			window: "sample",
			calls: 1000,
			timed: Duration::from_millis(1000),
			period,
			threaded: false,
		};
		let tree = Tree {
			workspace: "/nowhere".into(),
			repo: "/nowhere".into(),
			registry: None,
		};
		// The assembly's samples as two mappings of one file take them, at one address apiece.
		let at = sites
			.iter()
			.position(|site| site.function.name == "swole_profile_bare")
			.unwrap();
		// The byte before ret is inside the four-byte lea. A sample there cannot be attributed.
		let mut stray = sites[at].clone();
		*stray.address.as_mut().unwrap() -= 1;
		assert!(Profile::new(vec![stray], &taken, &tree).is_err_and(|e| e.contains("where no instruction")));
		sites[at].cycles = 2 * period;
		sites.push(crate::sampling::Site {
			cycles: period,
			..sites[at].clone()
		});
		// Fix the line table independently of whether libc debug info is installed.
		let sample = crate::sampling::Site {
			line: Some(("a.rs".into(), 1)),
			cycles: period,
			..sites[at].clone()
		};
		let profile = Profile::new(sites, &taken, &tree).unwrap();
		let how = How {
			by: "PEBS",
			pmu: "cpu_core",
			cpu: 2,
		};
		let located = Profile::new(vec![sample], &taken, &tree).unwrap();
		crate::schema::assert_contract(
			&located.document("a.rs::b", &how, &tree),
			"inspect-native",
			include_str!("../schema/inspect-native.json"),
		);
		let out = profile.render("a.rs::b", &how, &tree);
		let doc = profile.document("a.rs::b", &how, &tree);
		assert_eq!(doc["schema_version"], 1);
		assert_eq!(doc["mode"], "native");
		assert_eq!(doc["benchmark"], "a.rs::b");
		let head = &doc["head"];
		assert_eq!(head["sampler"], "PEBS");
		assert_eq!(head["event"], "cycles:pp");
		assert_eq!(head["measure"], "cycles");
		assert_eq!(head["period_cycles"], period);
		assert_eq!(head["samples"], 3);
		assert_eq!(head["weight"], 5 * period);
		assert_eq!(head["timed_ns"], 1_000_000_000);
		assert_eq!(head["cpu"], 2);
		assert_eq!(head["pmu"], "cpu_core");
		assert_eq!(doc["functions"][0]["share"], 0.6);
		let bare = &doc["disassembly"][0];
		assert_eq!(bare["function"], "swole_profile_bare");
		assert_eq!(bare["code_bytes"], 5);
		let entry = &bare["entries"][0];
		assert_eq!(entry["text"], "ret");
		assert_eq!(entry["share"], 0.6);
		assert_eq!(entry["weight"], 3 * period);
		assert!(entry["file"].is_null() && entry["line"].is_null());
		assert!(
			out.starts_with(
				"a.rs::b: 3 samples of cycles:pp by PEBS, every 250,007 cycles, over 1.00 s of 1,000 calls on CPU 2 \
				 (PMU cpu_core)\n"
			),
			"{out}"
		);
		assert!(out.contains("so they are one run's, not exact."), "{out}");
		// Every share is of all the samples, the kernel's among them, which with the assembly's at
		// least have no line, as libc's has none unless its debug info is installed.
		assert!(out.contains("| swole_profile_bare | cargo_swole | 60.00% |"), "{out}");
		assert!(out.contains("| [kernel] | kernel | 20.00% |"), "{out}");
		assert!(
			out.contains("100.00% of samples is in code with no source line")
				|| out.contains("80.00% of samples is in code with no source line"),
			"{out}"
		);
		assert!(!out.contains("no [kernel] row"), "{out}");
		// The kernel with no line table disassembles, its sampled `ret` annotated.
		let asm = out
			.split("\nswole_profile_bare in cargo_swole (5 code bytes, 60.00% of samples):")
			.nth(1)
			.unwrap_or_else(|| panic!("{out}"));
		let ret = asm
			.lines()
			.find(|line| line.contains("ret"))
			.unwrap_or_else(|| panic!("{out}"));
		assert!(ret.contains(" 60.00%  ret") && ret.ends_with("(no line)"), "{ret}");
		assert!(asm.contains("1 instruction(s) not sampled"), "{asm}");
		// So does the shared object's symbol, by its address in the library's file.
		assert!(out.contains(" in libc.so.6 ("), "{out}");
		assert!(out.contains("20.00% of samples):"), "{out}");
		// A clock that brackets each call alone puts the sampling's own toggles in the kernel, whose
		// row is left out while its cycles still divide every share.
		let each_call = crate::bench::Taken {
			window: "call",
			..taken
		};
		let sites = samples.locate(&maps).unwrap();
		let profile = Profile::new(sites, &each_call, &tree).unwrap();
		let doc = profile.document("a.rs::b", &how, &tree);
		assert_eq!(doc["head"]["each_call"], true);
		assert!(
			doc["functions"]
				.as_array()
				.unwrap()
				.iter()
				.all(|f| f["function"] != KERNEL)
		);
		assert_eq!(doc["functions"][0]["share"], 0.6);
		let out = profile.render("a.rs::b", &how, &tree);
		assert!(!out.contains("| [kernel] |"), "{out}");
		assert!(out.contains("no [kernel] row shows"), "{out}");
		assert!(out.contains("| swole_profile_bare | cargo_swole | 60.00% |"), "{out}");
	}

	#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
	#[test]
	fn labels_ibs_shares_as_sampled_latency_and_fails_on_none() {
		let (bare, library) = crate::sampling::tests::bare_and_library();
		let maps = std::fs::read_to_string("/proc/self/maps").unwrap();
		// Each sample its op's latency in cycles, one at no address the hardware recorded, which
		// weighs nothing.
		let mut samples = crate::sampling::Samples::of(Sampler::IbsLatency, &[(bare, 900), (library, 100)], 0);
		samples.unweighed = 1;
		let taken = crate::bench::Taken {
			samples: &samples,
			maps: &maps,
			window: "call",
			calls: 1000,
			timed: Duration::from_millis(1000),
			period: perf::PERIODS[0],
			threaded: true,
		};
		let tree = Tree {
			workspace: "/nowhere".into(),
			repo: "/nowhere".into(),
			registry: None,
		};
		let how = How {
			by: "AMD IBS op",
			pmu: "cpu",
			cpu: 2,
		};
		let sites = samples.locate(&maps).unwrap();
		let profile = Profile::new(sites, &taken, &tree).unwrap();
		let doc = profile.document("a.rs::b", &how, &tree);
		assert_eq!(doc["head"]["measure"], "latency");
		assert_eq!(doc["head"]["sampler"], "AMD IBS op");
		assert_eq!(doc["head"]["threaded"], true);
		assert_eq!(doc["head"]["unweighed"], 1);
		assert_eq!(doc["head"]["weight"], 1000);
		assert_eq!(doc["functions"][0]["share"], 0.9);
		let out = profile.render("a.rs::b", &how, &tree);
		assert!(
			out.starts_with(
				"a.rs::b: 2 samples of cycles:pp by AMD IBS op, every 250,007 cycles, each weighted by its op's \
				 tag-to-complete latency, over 1.00 s of 1,000 calls on CPU 2 (PMU cpu)\n"
			),
			"{out}"
		);
		// Never a share of cycles, as ops in flight together count their wait more than once.
		assert!(out.contains("Each share is of the sampled ops' latency"), "{out}");
		assert!(out.contains("not of cycles"), "{out}");
		assert!(out.contains("so they are one run's, not exact."), "{out}");
		assert!(!out.contains("of every sampled cycle"), "{out}");
		assert!(
			out.contains("1 of the samples (50.00%) weigh nothing, since the hardware recorded no address"),
			"{out}"
		);
		assert!(out.contains("whose latency these shares hold too"), "{out}");
		assert!(
			out.contains("Sampling stopped at its 10 s limit with 2 of the 20,000 samples it aims for"),
			"{out}"
		);
		assert!(out.contains("Hottest functions by sampled self latency"), "{out}");
		assert!(out.contains("| swole_profile_bare | cargo_swole | 90.00% |"), "{out}");
		assert!(out.contains("90.00% of sampled latency):"), "{out}");
		assert!(
			out.contains("of sampled latency is in code with no source line"),
			"{out}"
		);
		assert!(out.contains("put latency of their own in the kernel"), "{out}");
		// Samples that all weigh nothing place nothing, which fails rather than divide by none.
		let mut none = crate::sampling::Samples::of(Sampler::IbsLatency, &[], 0);
		none.unweighed = 3;
		let taken = crate::bench::Taken {
			samples: &none,
			..taken
		};
		let sites = none.locate(&maps).unwrap();
		let failed = Profile::new(sites, &taken, &tree).err().unwrap();
		assert!(
			failed.ends_with(" samples weigh nothing in all, so they place nothing"),
			"{failed}"
		);
	}

	#[test]
	fn refuses_every_host_but_intels_and_ibs_ones() {
		let dir = std::env::temp_dir().join(format!("swole-native-pmus-{}", std::process::id()));
		let _dir_guard = TestPath(dir.clone());
		std::fs::create_dir_all(dir.join("cpu")).unwrap();
		supported(&dir, Some(INTEL)).unwrap();
		// Arm's PMU, among others, opens `cycles:pp` as imprecise cycles, as an AMD one with no IBS
		// op, such as a VM's, takes none.
		for vendor in [None, Some("HygonGenuine"), Some("AuthenticAMD")] {
			let refused = supported(&dir, vendor).unwrap_err();
			assert!(
				refused.starts_with(
					"swole inspect --native samples Intel's PEBS or AMD's IBS op alone, and this host's CPU is "
				),
				"{refused}"
			);
		}
		// A host with IBS op weighs each sample by its op's latency.
		std::fs::create_dir_all(dir.join(IBS)).unwrap();
		supported(&dir, Some("AuthenticAMD")).unwrap();
	}

	#[test]
	fn refuses_a_host_without_precise_sampling() {
		// A PMU with no precise sampling, as Sampling::probe finds it.
		let refused = precise::<()>(Err("PMU cpu takes no precise samples".to_owned())).unwrap_err();
		assert_eq!(
			refused,
			"swole inspect --native samples precise cycles (cycles:pp) alone, never imprecise ones: PMU cpu takes no \
			 precise samples"
		);
		assert_eq!(precise(Ok(7)), Ok(7));
	}
}
