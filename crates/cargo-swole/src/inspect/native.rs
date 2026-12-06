//! `swole inspect --native`: where a benchmark's cycles fall on this host's hardware, by function,
//! source line, and instruction, from precise cycle samples (`cycles:pp`) that Intel's PEBS takes
//! over a second of its timed calls on one leased performance core.
//!
//! PEBS records the instruction that was retiring when its counter overflowed, so a stall's
//! samples land on the stalled instruction rather than the next. AMD's IBS tags the next op the
//! core dispatches instead, which spreads a stall's samples over the loop around it, so an AMD host
//! is refused until its samples are weighted by their latency. Any other host is refused too, as is
//! an Intel one whose PMU takes no precise samples: imprecise cycles land samples on the wrong
//! instruction, and a PMU such as Arm's opens `cycles:pp` as imprecise cycles without a word.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::Path;
use std::time::Duration;

use super::{DISASSEMBLED, FUNCTIONS, Insn, LINES, LISTED, Name, Tree, disassembler, group, objdump, pick};
use crate::callgrind::Function;
use crate::profile::Site;
use crate::{Options, cargo, perf};

/// The PMU of AMD's instruction-based sampling, whose presence names an AMD host.
const IBS: &str = "ibs_op";

/// The function a sample in the kernel counts as.
const KERNEL: &str = "[kernel]";

/// Samples the benchmark `query` names, or holds part of, and prints where its cycles fall.
pub(super) fn inspect(query: &str, options: &Options) -> Result<(), String> {
	intel(Path::new(perf::PMUS), vendor().as_deref())?;
	disassembler()?;
	let (pmu, sampling) = precise(perf::Sampling::precise())?;
	eprintln!(
		"swole: sampling with {} by {} on PMU {}, every {} cycles, or {} while the kernel throttles it",
		perf::Sampling::NAME,
		sampling.sampler.name(),
		pmu.name,
		perf::PERIODS[0],
		perf::PERIODS[1..]
			.iter()
			.map(u64::to_string)
			.collect::<Vec<_>>()
			.join(" then ")
	);
	let preload = crate::preload::threads()?;
	eprintln!("swole: building the working tree");
	let dir = Path::new(".")
		.canonicalize()
		.map_err(|e| format!("cannot resolve the working tree: {e}"))?;
	let jobs = cargo::jobs(&dir, &cargo::Build { args: &options.cargo })?;
	let job = pick(jobs, Name::Part(query), &dir)?;
	if job.codspeed {
		return Err(format!(
			"{} is a benchmark of CodSpeed's crates, whose calls swole's clock does not bracket: write it with swole",
			job.label
		));
	}
	let name = job.expect.clone().expect("a picked job names its benchmark");
	let tree = Tree::find(&dir, &options.cargo)?;
	let work = crate::work(&dir)?;
	// Leased once the build is done, and released once the samples are read, so the run holds its
	// core only while it samples.
	let (sampled, cpu) = {
		let reservation = crate::cores::reserve(Some(&pmu))?
			.ok_or("swole inspect --native samples on a leased core, which swole leases on Linux alone")?;
		eprintln!("swole: {}", reservation.describe());
		let cpu = reservation.cpu();
		eprintln!("swole: timing {name}, then sampling a second of its calls");
		let sampled = crate::bench::inspect(&job, &sampling, cpu, &preload, &work, |taken| {
			let located = taken.samples.locate(taken.maps)?;
			Profile::new(located.sites, taken, &tree)
		})?;
		(sampled, cpu)
	};
	std::fs::remove_dir_all(&work).map_err(|e| format!("cannot remove {}: {e}", work.display()))?;
	let how = How {
		by: sampling.sampler.name(),
		pmu: &pmu.name,
		cpu,
	};
	print!("{}", sampled.render(&name, &how, &tree));
	Ok(())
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

/// Fails unless the host is Intel's, by its CPU's `vendor`: an AMD host, whose PMUs under `pmus`
/// include IBS, is refused with why.
fn intel(pmus: &Path, vendor: Option<&str>) -> Result<(), String> {
	if pmus.join(IBS).exists() {
		return Err(
			"swole inspect --native samples Intel's PEBS alone for now: AMD's IBS tags the op dispatched after \
			 a stall rather than the stalled one, so its unweighted samples would misplace cycles. \
			 Latency-weighted IBS samples are tracked in https://github.com/kixel-ai/swole/issues/211; until then, \
			 inspect under Valgrind with swole inspect <benchmark>"
				.to_owned(),
		);
	}
	if vendor != Some(INTEL) {
		return Err(format!(
			"swole inspect --native samples Intel's PEBS alone, and this host's CPU is {}: another PMU may open \
			 {} as imprecise cycles, whose samples land past the instruction that took them. Inspect under \
			 Valgrind with swole inspect <benchmark>",
			vendor.unwrap_or("not x86_64"),
			perf::Sampling::NAME
		));
	}
	Ok(())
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

/// What a benchmark's samples say, each share of every sampled cycle, so samples no line or
/// instruction holds still count against those that one does.
struct Profile {
	/// How many samples, over how many calls, what those took, the cycles the samples stand for, and
	/// the cycles each one stands for.
	samples: u64,
	calls: u64,
	timed: Duration,
	cycles: u64,
	period: u64,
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

impl Profile {
	/// Rolls `sites` up by function, line, and symbol, and disassembles the hottest symbols, while
	/// the files `taken` ran are there to read.
	fn new(sites: Vec<Site>, taken: &crate::bench::Taken, tree: &Tree) -> Result<Self, String> {
		let cycles: u64 = sites.iter().map(|site| site.cycles).sum();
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
		for (cycles, held) in hottest.into_iter().take(DISASSEMBLED) {
			let (path, start, size) = held;
			let sites = &symbols[held];
			let insns = objdump(Path::new(path), *start, *size)?;
			// By address, which two mappings of one file share.
			let mut sampled: BTreeMap<u64, (u64, Option<(String, u64)>)> = BTreeMap::new();
			for site in sites {
				if let Some(address) = site.address {
					sampled.entry(address).or_insert_with(|| (0, site.line.clone())).0 += site.cycles;
				}
			}
			// A sample's address that starts no instruction objdump lists was misread.
			if let Some(stray) = sampled
				.keys()
				.find(|&&address| !insns.iter().any(|insn| insn.address == address))
			{
				return Err(format!(
					"a sample of {} lies at {stray:#x}, where {} lists no instruction of {path}",
					sites[0].function.name,
					super::OBJDUMP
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
			samples: taken.samples.count(),
			calls: taken.calls,
			timed: taken.timed,
			cycles,
			period: taken.period,
			threaded: taken.threaded,
			each_call: taken.window == "call",
			functions,
			lines,
			unlined,
			listings,
		})
	}

	/// `cycles` as a share of every sampled cycle.
	fn share(&self, cycles: u64) -> String {
		format!("{:.2}%", cycles as f64 / self.cycles as f64 * 100.0)
	}

	/// Everything `swole inspect --native` prints about the benchmark `name`, sampled as `how` says.
	fn render(&self, name: &str, how: &How, tree: &Tree) -> String {
		let mut out = String::new();
		let _ = writeln!(
			out,
			"{name}: {} samples of {} by {}, every {} cycles, over {:.2} s of {} calls on CPU {} (PMU {})\n",
			group(self.samples),
			perf::Sampling::NAME,
			how.by,
			group(self.period),
			self.timed.as_secs_f64(),
			group(self.calls),
			how.cpu,
			how.pmu,
		);
		out.push_str(
			"Each share is of every sampled cycle, sampled on this host's hardware: shares move with the host's load \
			 and with whatever runs on the core's other hardware thread, so they are one run's, not exact.\n",
		);
		if self.threaded {
			out.push_str(
				"Another thread ran beside the benchmark, pinned to the same CPU, whose cycles these shares hold too.\n",
			);
		}
		let _ = writeln!(
			out,
			"\nHottest functions by sampled self cycles, each sample at its innermost inlined frame outside Rust's \
			 standard library:\n\n| function | object | share |\n|---|---|---:|"
		);
		let shown = self
			.functions
			.iter()
			.filter(|(function, _)| !(self.each_call && function.name == KERNEL));
		for (function, cycles) in shown.take(FUNCTIONS) {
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
				 call put cycles of their own in the kernel: no {KERNEL} row shows, though each share still divides by \
				 its cycles."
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
				"\n{} of samples have no source line, such as code with no line table (`global_asm!`), a library's \
				 without debug info, or the kernel's.",
				self.share(self.unlined)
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
			"\n{} in {} ({} code bytes, {} of samples):\n\n```",
			listing.name,
			listing.object,
			group(listing.size),
			self.share(listing.cycles)
		);
		let sampled = |i: usize| listing.sampled.get(&listing.insns[i].address);
		let mut kept: Vec<usize> = (0..listing.insns.len()).filter(|&i| sampled(i).is_some()).collect();
		if kept.len() > LISTED {
			kept.sort_by_key(|&i| std::cmp::Reverse(sampled(i).map_or(0, |(cycles, _)| *cycles)));
			kept.truncate(LISTED);
			kept.sort_unstable();
		}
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
		let (bare, library) = crate::profile::tests::bare_and_library();
		let maps = std::fs::read_to_string("/proc/self/maps").unwrap();
		let period = perf::PERIODS[0];
		let samples = crate::profile::Samples::of(&[(bare, 3 * period), (library, period)], period);
		let located = samples.locate(&maps).unwrap();
		let taken = crate::bench::Taken {
			samples: &samples,
			maps: &maps,
			window: "sample",
			calls: 1000,
			timed: Duration::from_millis(1000),
			period,
			executable: None,
			threaded: false,
		};
		let tree = Tree {
			workspace: "/nowhere".into(),
			repo: "/nowhere".into(),
		};
		// The assembly's samples as two mappings of one file take them, at one address apiece.
		let mut sites = located.sites;
		let at = sites
			.iter()
			.position(|site| site.function.name == "swole_profile_bare")
			.unwrap();
		sites[at].cycles = 2 * period;
		sites.push(crate::profile::Site {
			cycles: period,
			..sites[at].clone()
		});
		let profile = Profile::new(sites, &taken, &tree).unwrap();
		let how = How {
			by: "PEBS",
			pmu: "cpu_core",
			cpu: 2,
		};
		let out = profile.render("a.rs::b", &how, &tree);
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
			out.contains("100.00% of samples have no source line")
				|| out.contains("80.00% of samples have no source line"),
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
		let located = samples.locate(&maps).unwrap();
		let out = Profile::new(located.sites, &each_call, &tree)
			.unwrap()
			.render("a.rs::b", &how, &tree);
		assert!(!out.contains("| [kernel] |"), "{out}");
		assert!(out.contains("no [kernel] row shows"), "{out}");
		assert!(out.contains("| swole_profile_bare | cargo_swole | 60.00% |"), "{out}");
	}

	#[test]
	fn refuses_every_host_but_intels() {
		let dir = std::env::temp_dir().join(format!("swole-native-pmus-{}", std::process::id()));
		std::fs::create_dir_all(dir.join("cpu")).unwrap();
		intel(&dir, Some(INTEL)).unwrap();
		// Arm's PMU, among others, opens `cycles:pp` as imprecise cycles.
		for vendor in [None, Some("HygonGenuine")] {
			let refused = intel(&dir, vendor).unwrap_err();
			assert!(
				refused.starts_with("swole inspect --native samples Intel's PEBS alone, and this host's CPU is "),
				"{refused}"
			);
		}
		// An AMD host is refused until its IBS samples are weighted by latency.
		std::fs::create_dir_all(dir.join(IBS)).unwrap();
		let refused = intel(&dir, Some("AuthenticAMD")).unwrap_err();
		assert!(
			refused.starts_with("swole inspect --native samples Intel's PEBS alone for now")
				&& refused.contains("https://github.com/kixel-ai/swole/issues/211"),
			"{refused}"
		);
		std::fs::remove_dir_all(&dir).unwrap();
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
