//! `swole inspect --native`: where a benchmark's cycles fall on this host's hardware, by function,
//! source line, and instruction, from precise cycle samples (`cycles:pp`) that Intel's PEBS takes
//! over a second of its timed calls on one leased performance core.
//!
//! PEBS records the instruction that was retiring when its counter overflowed, so a stall's
//! samples land on the stalled instruction rather than the next. AMD's IBS tags the next op the
//! core dispatches instead, which spreads a stall's samples over the loop around it, so an AMD host
//! is refused until its samples are weighted by their latency. A host whose PMU takes no precise
//! samples is refused too: imprecise cycles land samples on the wrong instruction.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::Path;
use std::time::Duration;

use super::{DISASSEMBLED, FUNCTIONS, Insn, LINES, LISTED, Name, Tree, disassembler, group, objdump, pick};
use crate::callgrind::Function;
use crate::profile::Site;
use crate::{Mode, Options, cargo, perf};

/// The PMU of AMD's instruction-based sampling, whose presence names an AMD host.
const IBS: &str = "ibs_op";

/// Samples the benchmark `query` names, or holds part of, and prints where its cycles fall.
pub(super) fn inspect(query: &str, options: &Options) -> Result<(), String> {
	amd(Path::new(perf::PMUS))?;
	disassembler()?;
	let host = perf::Host::probe(Mode::Bench)?;
	let (perf, sampling) = precise(&host)?;
	eprintln!(
		"swole: sampling with {} by {} on PMU {}, every {} cycles",
		perf::Sampling::NAME,
		sampling.by,
		perf.pmu.name,
		perf::PERIOD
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
		let reservation = crate::cores::reserve(Some(&perf.pmu))?
			.ok_or("swole inspect --native samples on a leased core, which swole leases on Linux alone")?;
		eprintln!("swole: {}", reservation.describe());
		let cpu = reservation.cpu();
		eprintln!("swole: timing {name}, then sampling a second of its calls");
		let sampled = crate::bench::inspect(&job, sampling, cpu, &preload, &work, |taken| {
			let located = taken.samples.locate(taken.maps)?;
			Profile::new(located.sites, taken)
		})?;
		(sampled, cpu)
	};
	std::fs::remove_dir_all(&work).map_err(|e| format!("cannot remove {}: {e}", work.display()))?;
	let how = How {
		by: sampling.by,
		pmu: &perf.pmu.name,
		cpu,
	};
	print!("{}", sampled.render(&name, &how, &tree));
	Ok(())
}

/// Fails on an AMD host, whose PMUs under `pmus` include IBS.
fn amd(pmus: &Path) -> Result<(), String> {
	if pmus.join(IBS).exists() {
		return Err(
			"swole inspect --native samples Intel's PEBS alone for now: AMD's IBS tags the op dispatched after \
			 a stall rather than the stalled one, so its unweighted samples would misplace cycles. \
			 Latency-weighted IBS samples are tracked in https://github.com/kixel-ai/swole/issues/211; until then, \
			 inspect under Valgrind with swole inspect <benchmark>"
				.to_owned(),
		);
	}
	Ok(())
}

/// The precise sampling this host lets swole take, or why it takes none.
fn precise(host: &perf::Host) -> Result<(&perf::Perf, &perf::Sampling), String> {
	let perf = host
		.perf
		.as_ref()
		.map_err(|why| format!("swole inspect --native samples with perf events, and {why}"))?;
	Ok((perf, sampled(&perf.sampling)?))
}

/// The precise sampling a probe found, or why it found none: `inspect --native` never falls back to
/// imprecise cycles, whose samples land past the instruction that took them.
fn sampled(sampling: &Result<perf::Sampling, String>) -> Result<&perf::Sampling, String> {
	sampling.as_ref().map_err(|why| {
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
	/// How many samples, over how many calls, what those took, and the cycles the samples stand for.
	samples: u64,
	calls: u64,
	timed: Duration,
	cycles: u64,
	/// Whether another thread ran beside the benchmark.
	threaded: bool,
	/// Each function's cycles, the most first.
	functions: Vec<(Function, u64)>,
	/// Each source line's cycles, by file as the debug info names it and line, the most first.
	lines: Vec<((String, u64), u64)>,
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
	fn new(sites: Vec<Site>, taken: &crate::bench::Taken) -> Result<Self, String> {
		let cycles: u64 = sites.iter().map(|site| site.cycles).sum();
		let mut functions: BTreeMap<Function, u64> = BTreeMap::new();
		let mut lines: BTreeMap<(String, u64), u64> = BTreeMap::new();
		let mut unlined = 0;
		// Each symbol's sites, by the file that holds it and its address and size.
		let mut symbols: BTreeMap<Held, Vec<&Site>> = BTreeMap::new();
		for site in &sites {
			*functions.entry(site.function.clone()).or_default() += site.cycles;
			match &site.line {
				Some(line) => *lines.entry(line.clone()).or_default() += site.cycles,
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
			let sampled: BTreeMap<u64, (u64, Option<(String, u64)>)> = sites
				.iter()
				.filter_map(|site| Some((site.address?, (site.cycles, site.line.clone()))))
				.collect();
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
		fn ranked<K: Ord>(map: BTreeMap<K, u64>) -> Vec<(K, u64)> {
			let mut ranked: Vec<(K, u64)> = map.into_iter().collect();
			ranked.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
			ranked
		}
		Ok(Self {
			samples: taken.samples.count(),
			calls: taken.calls,
			timed: taken.timed,
			cycles,
			threaded: taken.threaded,
			functions: ranked(functions),
			lines: ranked(lines),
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
			group(perf::PERIOD),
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
		for (function, cycles) in self.functions.iter().take(FUNCTIONS) {
			let _ = writeln!(
				out,
				"| {} | {} | {} |",
				function.name.replace('|', "\\|"),
				function.object.replace('|', "\\|"),
				self.share(*cycles)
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
			for ((file, line), cycles) in self.lines.iter().take(LINES) {
				let text = tree.source(&mut cache, file, *line);
				let _ = writeln!(
					out,
					"| {}:{line} | `{}` | {} |",
					tree.shown(file),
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
		let period = perf::PERIOD;
		let samples = crate::profile::Samples::of(&[(bare, 3 * period), (library, period)], period);
		let located = samples.locate(&maps).unwrap();
		let taken = crate::bench::Taken {
			samples: &samples,
			maps: &maps,
			calls: 1000,
			timed: Duration::from_millis(1000),
			executable: None,
			threaded: false,
		};
		let profile = Profile::new(located.sites, &taken).unwrap();
		let tree = Tree {
			workspace: "/nowhere".into(),
			repo: "/nowhere".into(),
		};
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
		// Every share is of all the samples, the kernel's among them, none of which has a line.
		assert!(out.contains("| swole_profile_bare | cargo_swole | 60.00% |"), "{out}");
		assert!(out.contains("| [kernel] | kernel | 20.00% |"), "{out}");
		assert!(out.contains("No sample has a source line."), "{out}");
		assert!(out.contains("100.00% of samples have no source line"), "{out}");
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
	}

	#[test]
	fn refuses_an_amd_host_until_ibs_is_weighted() {
		let dir = std::env::temp_dir().join(format!("swole-native-pmus-{}", std::process::id()));
		std::fs::create_dir_all(dir.join("cpu")).unwrap();
		amd(&dir).unwrap();
		std::fs::create_dir_all(dir.join(IBS)).unwrap();
		let refused = amd(&dir).unwrap_err();
		assert!(
			refused.starts_with("swole inspect --native samples Intel's PEBS alone for now")
				&& refused.contains("https://github.com/kixel-ai/swole/issues/211"),
			"{refused}"
		);
		std::fs::remove_dir_all(&dir).unwrap();
	}

	#[test]
	fn refuses_a_host_without_precise_sampling() {
		let host = |perf: Result<perf::Perf, String>| perf::Host {
			paranoid: Some(2),
			perfmon: false,
			pmus: Vec::new(),
			perf,
		};
		let none = host(Err("this kernel has no perf events".to_owned()));
		let refused = precise(&none).err().unwrap();
		assert_eq!(
			refused,
			"swole inspect --native samples with perf events, and this kernel has no perf events"
		);
		// A PMU that opens counters but no precise sampling, as Sampling::probe finds it.
		let refused = sampled(&Err("PMU cpu takes no precise samples".to_owned())).unwrap_err();
		assert_eq!(
			refused,
			"swole inspect --native samples precise cycles (cycles:pp) alone, never imprecise ones: PMU cpu takes no \
			 precise samples"
		);
		let found = perf::Sampling {
			by: "PEBS",
			attr: Default::default(),
		};
		assert_eq!(sampled(&Ok(found)).unwrap().by, "PEBS");
	}
}
