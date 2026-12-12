//! `swole inspect`: where a benchmark's simulated cost falls inside its hot functions, by source
//! line and by instruction, and what each function's code weighs, beside a base commit's when
//! given, from one run of the benchmark under Callgrind dumping every line and instruction; or with
//! `--native`, where its sampled cycles fall on this host's hardware.

pub(crate) mod native;

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::callgrind::{Benchmark, Costs, Function, Instr};
use crate::compare::Checkout;
use crate::{Dump, Job, Mode, Options, cargo, inputs};

/// The most hot functions tabled, and the most of them disassembled.
const FUNCTIONS: usize = 5;
const DISASSEMBLED: usize = 3;

/// The most source lines tabled.
const LINES: usize = 10;

/// The most executed instructions one function lists, hottest first, and the most instructions of
/// either side's function a diff compares, since its table grows with their product.
const LISTED: usize = 120;
const DIFFED: usize = 4000;

/// The most copies of a function that are tried against one of the other side's, and how much of
/// the two a copy's instructions must share to be the same code.
const COPIES: usize = 8;
const RESEMBLANCE: f64 = 0.5;

/// What `swole inspect` runs to disassemble, which binutils ships.
const OBJDUMP: &str = "objdump";

const USAGE: &str = "usage: swole inspect [--native] <benchmark> [<base>] [-- cargo bench args...]";

/// The flag that samples the benchmark on this host's hardware rather than simulating it.
const NATIVE: &str = "--native";

/// Runs `swole inspect`: `args` follow the subcommand.
pub fn inspect(args: &[String]) -> Result<(), String> {
	let Arguments {
		query,
		base,
		native,
		options,
	} = arguments(args)?;
	if native {
		return native::inspect(&query, &options);
	}
	disassembler()?;
	let simulator = Simulator::select()?;
	if matches!(simulator, Simulator::Valgrind) {
		crate::valgrind_version()?;
		crate::fits(
			&std::fs::read_to_string("/proc/self/limits").map_err(|e| format!("cannot read /proc/self/limits: {e}"))?,
			crate::LAUNCH + crate::VALGRIND_ROOM,
		)?;
	}
	let checkout = base.map(|base| Checkout::new(base, &options)).transpose()?;
	let (before, head) = match &checkout {
		Some(checkout) => {
			let sides = checkout.select(&options)?;
			(sides.base, sides.head)
		}
		None => (None, Some(options.cargo.clone())),
	};
	let head = head.ok_or("the working tree has nothing the cargo args select")?;
	eprintln!("swole: building the working tree");
	let (name, after) = measure(simulator, Path::new("."), &head, Name::Part(&query))?;
	let before = match (&checkout, before) {
		(Some(checkout), Some(cargo)) => {
			eprintln!(
				"swole: building {} ({}) in {}",
				checkout.base,
				checkout.short(),
				checkout.dir.display()
			);
			Some(measure(simulator, &checkout.dir, &cargo, Name::Whole(&name))?.1)
		}
		(Some(checkout), None) => {
			return Err(format!(
				"{} has nothing the cargo args select, so no {name}",
				checkout.base
			));
		}
		(None, _) => None,
	};
	print!("{}", render(simulator.name(), &name, before.as_ref(), &after)?);
	Ok(())
}

/// What `swole inspect` was asked.
struct Arguments<'a> {
	/// The benchmark to inspect, the commit to inspect it against, and whether to sample it natively.
	query: String,
	base: Option<&'a str>,
	native: bool,
	/// What builds it.
	options: Options,
}

/// Reads `swole inspect`'s arguments.
fn arguments(args: &[String]) -> Result<Arguments<'_>, String> {
	let split = args.iter().position(|arg| arg == "--").unwrap_or(args.len());
	let (names, cargo) = args.split_at(split);
	let native = names.iter().any(|name| name == NATIVE);
	let mut names = names.iter().filter(|name| *name != NATIVE);
	let query = names.next().filter(|name| !name.starts_with('-')).ok_or(USAGE)?;
	let base = names.next().map(String::as_str);
	if names.next().is_some() || base.is_some_and(|base| base.starts_with('-')) {
		return Err(USAGE.to_owned());
	}
	if native && let Some(base) = base {
		return Err(format!(
			"swole inspect --native samples one tree, so it takes no <base> ({base}): compare natively with swole bench \
			 {base}, or by line and instruction, simulated, with swole inspect <benchmark> {base}"
		));
	}
	// The same parser every mode reads `-- cargo args` with: a native sample builds as bench does.
	let mode = if native { Mode::Bench } else { Mode::Sim };
	let options = Options::parse(cargo, mode, base.is_some())?;
	Ok(Arguments {
		query: query.clone(),
		base,
		native,
		options,
	})
}

/// Fails unless `objdump` runs, before a build or a profile is spent on a run that cannot finish.
pub(crate) fn disassembler() -> Result<(), String> {
	match Command::new(OBJDUMP).arg("--version").output() {
		Ok(out) if out.status.success() => Ok(()),
		_ => Err(format!(
			"swole inspect disassembles with {OBJDUMP}, which binutils ships, and none runs on PATH"
		)),
	}
}

/// A benchmark by the name a user typed, which may be part of one, or by a name already resolved.
#[derive(Clone, Copy)]
enum Name<'a> {
	Part(&'a str),
	Whole(&'a str),
}

/// The only job named `query`, or for a part of a name, else the only one whose name holds it.
fn pick(jobs: Vec<Job>, name: Name, tree: &Path) -> Result<Job, String> {
	let (Name::Part(query) | Name::Whole(query)) = name;
	let mut jobs: Vec<Job> = jobs.into_iter().filter(|job| job.expect.is_some()).collect();
	let holds: Vec<usize> = (0..jobs.len())
		.filter(|&i| jobs[i].expect.as_deref().is_some_and(|name| name.contains(query)))
		.filter(|_| matches!(name, Name::Part(_)))
		.collect();
	let exact = jobs.iter().position(|job| job.expect.as_deref() == Some(query));
	match (exact, holds.as_slice()) {
		(Some(i), _) | (None, &[i]) => Ok(jobs.swap_remove(i)),
		(None, []) => Err(format!("{} has no benchmark {query}", tree.display())),
		(None, many) => Err(format!(
			"{} benchmarks of {} hold {query}, so name one:\n{}",
			many.len(),
			tree.display(),
			many.iter()
				.take(10)
				.filter_map(|&i| jobs[i].expect.as_deref())
				.map(|name| format!("  {name}\n"))
				.collect::<String>()
		)),
	}
}

/// Everything one side's profile gives.
struct Side {
	tree: Tree,
	benchmark: Benchmark,
	/// Whether another thread ran beside the benchmark, which Valgrind counts too.
	threaded: bool,
	/// The unpinned reads and whether the preload saw a measured call.
	measured: BTreeSet<String>,
	window: bool,
	/// The benchmark's own executable, which holds the code that disassembles.
	elf: Elf,
	/// What functions of that executable are called in the profile.
	object: String,
}

/// The simulator `sim` counts under, which `swole inspect` profiles with too.
#[derive(Clone, Copy)]
enum Simulator {
	Valgrind,
	#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
	SwoleSim,
}

impl Simulator {
	fn select() -> Result<Self, String> {
		if !crate::fingerprint::swolesim()? {
			return Ok(Self::Valgrind);
		}
		#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
		return Ok(Self::SwoleSim);
		#[cfg(not(all(target_os = "linux", target_arch = "x86_64")))]
		Err("SwoleSim requires x86-64 Linux".to_owned())
	}

	fn name(self) -> &'static str {
		match self {
			Self::Valgrind => "Valgrind",
			#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
			Self::SwoleSim => "SwoleSim",
		}
	}
}

/// What one profile of a benchmark found, either simulator's.
struct Profiled {
	benchmark: Benchmark,
	threaded: bool,
	trace: inputs::Trace,
}

/// Builds the benchmarks in `dir`, and profiles the one `query` names, returning its name.
fn measure(simulator: Simulator, dir: &Path, cargo: &[String], query: Name) -> Result<(String, Side), String> {
	let dir = dir
		.canonicalize()
		.map_err(|e| format!("cannot resolve {}: {e}", dir.display()))?;
	// Listed under the simulator, as `sim` lists, so a name its report holds is one this profiles.
	let mut found = cargo::discover(&dir, &cargo::Build { args: cargo }, |_| Ok(()))?;
	let skipped = match simulator {
		Simulator::Valgrind => found.under_valgrind()?,
		#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
		Simulator::SwoleSim => crate::swolesim::relist(&mut found, &crate::swolesim::cpu())?,
	};
	// A whole name only the host lists, before any that holds it could be picked in its place.
	let (Name::Part(whole) | Name::Whole(whole)) = query;
	if skipped.contains(whole) {
		return Err(crate::vanished(
			simulator.name(),
			&[whole],
			&crate::hidden_cpu_features()?,
		));
	}
	let job = pick(found.jobs(), query, &dir)?;
	let name = job.expect.clone().expect("a picked job names its benchmark");
	let exe = PathBuf::from(job.command.get_program());
	let elf = Elf::load(&exe)?;
	let work = crate::work(&dir)?;
	let run = work.join("0");
	eprintln!("swole: profiling {name} by line and instruction");
	let Profiled {
		benchmark,
		threaded,
		trace,
	} = match simulator {
		Simulator::Valgrind => {
			let preload = crate::preload::sim()?;
			let profiled = crate::profile(&job, &run, &preload, Dump::Instruction, crate::sim_cpu()?)?;
			let pids: Vec<&str> = profiled.pids.iter().map(String::as_str).collect();
			let trace = inputs::Trace::read(&run, &pids, &job.label)?;
			let benchmark = profiled
				.benchmarks
				.into_iter()
				.find(|benchmark| benchmark.name == name)
				.ok_or(format!("{name} measured nothing"))?;
			let threaded = crate::perf::threads(&profiled.stdout).contains(&name);
			Profiled {
				benchmark,
				threaded,
				trace,
			}
		}
		#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
		Simulator::SwoleSim => {
			let [(found, costs, detail)] =
				crate::swolesim::measure(&job, &run, crate::sim_cpu()?, &crate::swolesim::cpu(), true)?
					.try_into()
					.map_err(|_| "expected one benchmark for inspect")?;
			Profiled {
				benchmark: Benchmark {
					costs,
					name: found.name,
					functions: found.functions,
					callers: found.callers,
					stacks: found.stacks,
					detail,
				},
				threaded: found.threaded,
				trace: found.inputs,
			}
		}
	};
	std::fs::remove_dir_all(&work).map_err(|e| format!("cannot remove {}: {e}", work.display()))?;
	let side = Side {
		tree: Tree::find(&dir, cargo)?,
		benchmark,
		threaded,
		measured: trace.measured,
		window: trace.window,
		object: crate::callgrind::object(exe.to_str().ok_or("an executable's path is not UTF-8")?),
		elf,
	};
	// Without line tables, every hot line is `???` and the tables below would say nothing.
	let known: u64 = side
		.benchmark
		.detail
		.values()
		.flat_map(|hot| &hot.lines)
		.filter(|((file, _), _)| file != UNKNOWN)
		.map(|(_, costs)| costs.ir())
		.sum();
	if known == 0 {
		return Err(format!(
			"{name}'s profile names no source file, since {} has no line tables",
			exe.display()
		));
	}
	Ok((name, side))
}

/// Where a benchmark's sources are: the Cargo workspace's root, which a build records as a
/// placeholder, and the git repository's top, which a source outside the workspace's remap, such
/// as C's, is named by, and Cargo's registry root, which a build that remaps it records as a
/// placeholder too.
struct Tree {
	workspace: PathBuf,
	repo: PathBuf,
	registry: Option<PathBuf>,
}

impl Tree {
	/// The sources of the workspace in `dir` that `cargo` selects.
	fn find(dir: &Path, cargo: &[String]) -> Result<Self, String> {
		let workspace = cargo::workspace_root(dir, cargo)?
			.canonicalize()
			.map_err(|e| format!("cannot resolve the workspace's root: {e}"))?;
		// The repository holds the workspace, which may be a directory of it; outside one, the
		// workspace is it.
		let repo = Command::new("git")
			.args(["rev-parse", "--show-toplevel"])
			.current_dir(&workspace)
			.output()
			.ok()
			.filter(|out| out.status.success())
			.and_then(|out| {
				PathBuf::from(String::from_utf8_lossy(&out.stdout).trim())
					.canonicalize()
					.ok()
			})
			.filter(|repo| workspace.starts_with(repo))
			.unwrap_or_else(|| workspace.clone());
		Ok(Self {
			workspace,
			repo,
			registry: cargo::registry(dir),
		})
	}

	/// What `path` is called in the tables: relative to the repository, or under Rust's library or
	/// a registry's crate, so a base's worktree and the working tree name a file alike.
	fn shown(&self, path: &str) -> String {
		if let Some(rest) = registry(path) {
			return crate_file(rest).unwrap_or(rest).to_owned();
		}
		// Relative to the repository, whichever way the file is named: through the workspace
		// placeholder, or by an absolute path a remap of rustc's does not reach, as C code built
		// with debuginfo records.
		let real = match path.strip_prefix(cargo::WORKSPACE) {
			Some(rest) => self.workspace.join(rest.trim_start_matches('/')),
			None => PathBuf::from(path),
		};
		if let Ok(rest) = real.strip_prefix(&self.repo) {
			return rest.to_string_lossy().replace(std::path::MAIN_SEPARATOR, "/");
		}
		if let Some((_, rest)) = path.split_once("/lib/rustlib/src/rust/") {
			return rest.to_owned();
		}
		if let Some(rest) = path.strip_prefix("/rustc/") {
			return rest.split_once('/').map_or(rest, |(_, rest)| rest).to_owned();
		}
		if let Some((_, rest)) = path.split_once("/registry/src/") {
			return rest.split_once('/').map_or(rest, |(_, rest)| rest).to_owned();
		}
		path.to_owned()
	}

	/// The file a profile names `file`, where it can be read: a placeholder expanded to the root it
	/// stands for, or nothing when it is the registry's and Cargo has no home.
	fn path(&self, file: &str) -> Option<PathBuf> {
		if let Some(rest) = registry(file) {
			return Some(self.registry.as_ref()?.join(rest));
		}
		Some(match file.strip_prefix(cargo::WORKSPACE) {
			Some(rest) => self.workspace.join(rest.trim_start_matches('/')),
			None => PathBuf::from(file),
		})
	}

	/// The source text of line `line` of the file a profile names `file`, trimmed, or nothing when
	/// it cannot be read.
	fn source(&self, cache: &mut BTreeMap<PathBuf, Option<Vec<String>>>, file: &str, line: u64) -> String {
		// Keyed by where the file is, since the base's and the head's name theirs alike.
		let Some(path) = self.path(file) else {
			return String::new();
		};
		let text = cache
			.entry(path.clone())
			.or_insert_with(|| Some(std::fs::read_to_string(path).ok()?.lines().map(str::to_owned).collect()));
		let text = text
			.as_ref()
			.and_then(|lines| lines.get((line as usize).checked_sub(1)?))
			.map_or("", |text| text.trim());
		let mut cut: String = text.chars().take(70).collect();
		if text.chars().count() > 70 {
			cut.push('…');
		}
		cut
	}
}

/// The path under Cargo's registry root that `path` names through [`cargo::REGISTRY`], such as
/// `src/<index>/<crate>-<version>/<file>`. A C or assembly unit whose directory and file name are
/// both remapped joins them, as the placeholder is no absolute path, so the last one names it.
fn registry(path: &str) -> Option<&str> {
	let (_, rest) = path.rsplit_once(cargo::REGISTRY)?;
	Some(rest.trim_start_matches('/'))
}

/// `<crate>-<version>/<file>` of a registry's `src/<index>/<crate>-<version>/<file>`, alike
/// whichever index or home it came from.
fn crate_file(rest: &str) -> Option<&str> {
	rest.strip_prefix("src/")?.split_once('/').map(|(_, file)| file)
}

/// An executable's function symbols and `.text`.
struct Elf {
	path: PathBuf,
	/// Each function symbol's address and size, by address.
	symbols: Vec<(u64, u64)>,
	/// The size of the `.text` section, all the code.
	text: u64,
}

impl Elf {
	fn load(path: &Path) -> Result<Self, String> {
		use object::{Object as _, ObjectSection as _, ObjectSymbol as _};
		let data = std::fs::read(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
		let file = object::File::parse(&*data).map_err(|e| format!("{} is not an executable: {e}", path.display()))?;
		let mut symbols: Vec<(u64, u64)> = file
			.symbols()
			.filter(|symbol| symbol.kind() == object::SymbolKind::Text && symbol.size() > 0)
			.map(|symbol| (symbol.address(), symbol.size()))
			.collect();
		symbols.sort();
		let text = file.section_by_name(".text").map_or(0, |section| section.size());
		Ok(Self {
			path: path.to_owned(),
			symbols,
			text,
		})
	}

	/// The symbol whose bytes hold `address`: its address and size.
	fn symbol(&self, address: u64) -> Option<(u64, u64)> {
		let i = self.symbols.partition_point(|&(start, _)| start <= address);
		let &(start, size) = self.symbols.get(i.checked_sub(1)?)?;
		(address < start + size).then_some((start, size))
	}
}

/// The size of the `.text` of each executable a set of jobs runs, read once each: a target's
/// benchmarks share one. A set is of one build, since a later build may replace an executable at
/// the same path.
#[derive(Default)]
pub struct Texts(BTreeMap<PathBuf, Option<u64>>);

impl Texts {
	/// The size of the `.text` of the executable `job` runs, all its code, or none for a job that is
	/// no ELF file, such as a `--program`'s shell command. Read after a run, so it never touches
	/// a count.
	pub fn of(&mut self, job: &Job) -> Option<u64> {
		let path = Path::new(job.command.get_program());
		*self.0.entry(path.to_owned()).or_insert_with(|| {
			use object::{Object as _, ObjectSection as _};
			// Reads the headers and not the whole file, which a build with debug info makes large.
			let cache = object::read::ReadCache::new(std::fs::File::open(path).ok()?);
			let file = object::File::parse(&cache).ok()?;
			Some(file.section_by_name(".text")?.size())
		})
	}
}

/// One function of a profile, or one of its copies in the executable: the self cost of the code at
/// one symbol, and where it is when it is the executable's.
struct Spot<'a> {
	function: &'a Function,
	/// Which copy of the function this is, the hottest first: a generic function monomorphized
	/// more than once is one function to a profile and several symbols to the executable.
	copy: usize,
	costs: Costs,
	/// The instructions that ran at this symbol, which a symbol nested inside another keeps from it.
	instrs: BTreeMap<u64, &'a Instr>,
	/// The symbol the code is in: its address and size.
	symbol: Option<(u64, u64)>,
}

impl Spot<'_> {
	/// The function's name, and which copy it is when there is another.
	fn name(&self) -> String {
		match self.copy {
			0 => self.function.name.clone(),
			copy => format!("{} (copy {})", self.function.name, copy + 1),
		}
	}
}

impl Side {
	/// Each function that ran, a spot for each symbol of the executable it ran in, the most cycles
	/// first, ties by name.
	fn spots(&self) -> Vec<Spot<'_>> {
		let mut spots = Vec::new();
		for (function, hot) in &self.benchmark.detail {
			let Some(&whole) = self.benchmark.functions.get(function) else {
				continue;
			};
			if function.object != self.object {
				spots.push(Spot {
					function,
					copy: 0,
					costs: whole,
					instrs: hot.instrs.iter().map(|(&at, instr)| (at, instr)).collect(),
					symbol: None,
				});
				continue;
			}
			// Each instruction belongs to the innermost symbol holding it, which grouping, the
			// disassembly's check, and its annotations all go by.
			let mut copies: BTreeMap<Option<(u64, u64)>, BTreeMap<u64, &Instr>> = BTreeMap::new();
			for (&at, instr) in &hot.instrs {
				copies.entry(self.elf.symbol(at)).or_default().insert(at, instr);
			}
			let mut copies: Vec<Spot> = copies
				.into_iter()
				.map(|(symbol, instrs)| {
					let mut costs = Costs::default();
					instrs.values().for_each(|instr| costs.add(&instr.costs));
					Spot {
						function,
						copy: 0,
						costs,
						instrs,
						symbol,
					}
				})
				.collect();
			copies.sort_by_key(|spot| std::cmp::Reverse(spot.costs.cycles()));
			for (copy, spot) in copies.iter_mut().enumerate() {
				spot.copy = copy;
			}
			spots.extend(copies);
		}
		spots.sort_by(|a, b| {
			b.costs
				.cycles()
				.cmp(&a.costs.cycles())
				.then_with(|| (a.function, a.copy).cmp(&(b.function, b.copy)))
		});
		spots
	}

	/// Each source line's cost, summed over functions that share it, by shown path and line, with
	/// the file as the profile names it; code with no source location is left out.
	fn lines(&self) -> BTreeMap<(String, u64), Line<'_>> {
		let mut lines: BTreeMap<(String, u64), Line> = BTreeMap::new();
		for hot in self.benchmark.detail.values() {
			for ((file, line), costs) in hot.lines.iter().filter(|((file, _), _)| file != UNKNOWN) {
				let entry = lines.entry((self.tree.shown(file), *line)).or_insert_with(|| Line {
					costs: Costs::default(),
					file,
				});
				entry.costs.add(costs);
			}
		}
		lines
	}

	/// The cost of code Callgrind knows no source file of, such as a library without debug info.
	fn unlocated(&self) -> Costs {
		let mut sum = Costs::default();
		for ((file, _), costs) in self.benchmark.detail.values().flat_map(|hot| &hot.lines) {
			if file == UNKNOWN {
				sum.add(costs);
			}
		}
		sum
	}
}

/// What one source line cost, over every function that ran it.
struct Line<'a> {
	costs: Costs,
	file: &'a str,
}

/// What Callgrind names the file of code with no debug info.
const UNKNOWN: &str = "???";

/// `value` with a comma between each three digits.
fn group(value: u64) -> String {
	let digits = value.to_string();
	let mut out = String::new();
	for (i, digit) in digits.chars().enumerate() {
		if i > 0 && (digits.len() - i).is_multiple_of(3) {
			out.push(',');
		}
		out.push(digit);
	}
	out
}

/// `base` and `head` side by side with the change, or `head` alone.
fn moved(base: Option<u64>, head: u64) -> String {
	let Some(base) = base else {
		return group(head);
	};
	let change = if base == 0 {
		String::new()
	} else {
		format!(" ({:+.1}%)", (head as f64 - base as f64) / base as f64 * 100.0)
	};
	format!("{} → {}{change}", group(base), group(head))
}

/// Everything `swole inspect` prints about the benchmark `name`.
fn render(simulator: &str, name: &str, base: Option<&Side>, head: &Side) -> Result<String, String> {
	let mut out = String::new();
	let (cycles, instructions) = (head.benchmark.costs.cycles(), head.benchmark.costs.ir());
	let _ = writeln!(
		out,
		"{name}: {} cycles, {} instructions, simulated by one run under {simulator}\n",
		moved(base.map(|base| base.benchmark.costs.cycles()), cycles),
		moved(base.map(|base| base.benchmark.costs.ir()), instructions)
	);
	let sides = std::iter::once(head).chain(base);
	if sides.clone().any(|side| side.threaded) {
		let _ = write!(
			out,
			"Another thread ran beside the benchmark, whose work {simulator} counts too: these costs can move between runs.\n\n",
		);
	}
	for (side, label) in [
		(base, " (base)"),
		(Some(head), if base.is_some() { " (working tree)" } else { "" }),
	] {
		let Some(side) = side.filter(|side| !side.threaded) else {
			continue;
		};
		if !side.window {
			let _ = writeln!(
				out,
				"Warning{label}: these counts may be input-dependent. The harness never said which call it measured, so swole cannot tell whether the call read the host's environment or files.\n",
			);
		}
		if !side.measured.is_empty() {
			let _ = writeln!(
				out,
				"Warning{label}: these counts are input-dependent and can move between runs. The measured call made these reads of the host's environment or files:",
			);
			for read in &side.measured {
				let _ = writeln!(out, "- {read}");
			}
			out.push('\n');
		}
	}
	let mut cache: BTreeMap<PathBuf, Option<Vec<String>>> = BTreeMap::new();
	let spots = head.spots();
	let base_spots = base.map(Side::spots);
	let pairs = match (base, &base_spots) {
		(Some(base), Some(base_spots)) => {
			// What the report shows: its hottest functions on either side, and what it disassembles.
			let shown: BTreeSet<&Function> = spots
				.iter()
				.take(FUNCTIONS)
				.chain(base_spots.iter().take(FUNCTIONS))
				.chain(spots.iter().filter(|spot| spot.symbol.is_some()).take(DISASSEMBLED))
				.map(|spot| spot.function)
				.collect();
			pairs(base, base_spots, head, &spots, &shown)?
		}
		_ => Pairs::new(),
	};
	functions(&mut out, base, head, &pairs);
	if base.is_some() {
		out.push_str("\nLines compare by number, so lines the change moved read as changed.\n");
	}
	source(&mut out, base, head, &mut cache);
	let (now, was) = (head.unlocated(), base.map(Side::unlocated));
	if now.ir() > 0 || was.is_some_and(|was| was.ir() > 0) {
		let _ = writeln!(
			out,
			"\nCode with no known source file, such as a library's, cost {} cycles and {} instructions, \
			 which no line above counts.",
			moved(was.map(|was| was.cycles()), now.cycles()),
			moved(was.map(|was| was.ir()), now.ir()),
		);
	}
	for spot in spots.iter().filter(|spot| spot.symbol.is_some()).take(DISASSEMBLED) {
		let after = disassemble(head, spot)?;
		let pair = base_spots.as_ref().and_then(|base_spots| {
			let copy = pairs.get(&(spot.function, spot.copy))?;
			base_spots
				.iter()
				.find(|other| other.function == spot.function && other.copy == *copy && other.symbol.is_some())
		});
		match (base, pair) {
			(Some(base), Some(before)) => {
				let was = disassemble(base, before)?;
				diff(&mut out, (base, before, was), (head, spot, after));
			}
			(Some(_), None) => {
				let runs = base_spots.iter().flatten().any(|other| other.function == spot.function);
				listing(
					&mut out,
					head,
					spot,
					after,
					if runs { ", no counterpart in the base" } else { ", new" },
				);
			}
			(None, _) => listing(&mut out, head, spot, after, ""),
		}
	}
	if spots.iter().all(|spot| spot.symbol.is_none()) {
		out.push_str("\nNo hot function is in the benchmark's own executable, so there is no code to disassemble.\n");
	}
	Ok(out)
}

/// The pairs of a base copy and a head copy, by their indexes in `scores[base][head]`, that are each
/// the other's single greatest score, and at least [`RESEMBLANCE`]: one to one, with ties unpaired.
fn mutual(scores: &[Vec<f64>]) -> Vec<(usize, usize)> {
	// The index of the single greatest of `scores`, when it is at least `RESEMBLANCE`.
	let closest = |scores: &[f64]| -> Option<usize> {
		let (best, most) = scores.iter().copied().enumerate().max_by(|a, b| a.1.total_cmp(&b.1))?;
		let alone = scores.iter().enumerate().all(|(i, &score)| i == best || score < most);
		(alone && most >= RESEMBLANCE).then_some(best)
	};
	let heads = scores.first().map_or(0, Vec::len);
	(0..heads)
		.filter_map(|h| {
			let column: Vec<f64> = scores.iter().map(|row| row[h]).collect();
			let b = closest(&column)?;
			(closest(&scores[b]) == Some(h)).then_some((b, h))
		})
		.collect()
}

/// Which copy of each function on the base's side is the same code as each copy on the head's,
/// by function and head copy.
type Pairs<'a> = BTreeMap<(&'a Function, usize), usize>;

/// Pairs each function's copies across sides, one to one. A function with one spot on each side is
/// the same function. Of several copies, a head copy and a base copy are paired only when each
/// is the other's single closest in code, by the instructions they share, and at least
/// [`RESEMBLANCE`] alike: ties, and copies past [`COPIES`], stay unpaired, since a copy's heat or
/// first-found order cannot say which code it is. Only the functions `shown` are paired this way,
/// since each pairing disassembles; the rest of the several-copy ones stay unpaired, and they are
/// not in the report.
fn pairs<'a>(
	base: &Side,
	base_spots: &'a [Spot<'a>],
	head: &Side,
	head_spots: &'a [Spot<'a>],
	shown: &BTreeSet<&Function>,
) -> Result<Pairs<'a>, String> {
	let mut by_function: BTreeMap<&Function, (Vec<&Spot>, Vec<&Spot>)> = BTreeMap::new();
	for spot in base_spots {
		by_function.entry(spot.function).or_default().0.push(spot);
	}
	for spot in head_spots {
		by_function.entry(spot.function).or_default().1.push(spot);
	}
	let mut pairs = Pairs::new();
	for (function, (was, is)) in by_function {
		if let ([was], [is]) = (&was[..], &is[..]) {
			pairs.insert((function, is.copy), was.copy);
			continue;
		}
		// Only a function the report shows is worth disassembling to pair, and only one both sides run.
		if was.is_empty() || is.is_empty() || !shown.contains(function) {
			continue;
		}
		// Each side's hottest copies that have code, whose spots are sorted hottest first.
		let tried = |side: &Side, spots: &[&'a Spot<'a>]| -> Result<Vec<(usize, Vec<String>)>, String> {
			let mut tried = Vec::new();
			for spot in spots.iter().filter(|spot| spot.symbol.is_some()).take(COPIES) {
				let insns = disassemble(side, spot)?;
				tried.push((
					spot.copy,
					if insns.len() > DIFFED {
						Vec::new()
					} else {
						normal_of(&insns)
					},
				));
			}
			Ok(tried)
		};
		let (was, is) = (tried(base, &was)?, tried(head, &is)?);
		let resemblance = |a: &[String], b: &[String]| -> f64 {
			if a.is_empty() || b.is_empty() {
				return 0.0;
			}
			let same = lcs(a, b).iter().filter(|step| matches!(step, Step::Same(..))).count();
			2.0 * same as f64 / (a.len() + b.len()) as f64
		};
		let scores: Vec<Vec<f64>> = was
			.iter()
			.map(|(_, was)| is.iter().map(|(_, is)| resemblance(was, is)).collect())
			.collect();
		for (b, h) in mutual(&scores) {
			pairs.insert((function, is[h].0), was[b].0);
		}
	}
	Ok(pairs)
}

/// Tables the hottest functions, by self cost, with each one's code size. A copy with no
/// counterpart on the other side is a row of its own, marked as unpaired when the other side still
/// runs the function, and as new or gone only when it does not.
fn functions(out: &mut String, base: Option<&Side>, head: &Side, pairs: &Pairs) {
	struct Row<'a> {
		label: String,
		was: Option<&'a Spot<'a>>,
		is: Option<&'a Spot<'a>>,
		/// What a side with no value says: none, `gone`, `new`, or `unpaired`.
		missing: &'static str,
	}
	let spots = head.spots();
	let base_spots = base.map(Side::spots).unwrap_or_default();
	let mut by_function: BTreeMap<&Function, (Vec<&Spot>, Vec<&Spot>)> = BTreeMap::new();
	for spot in &base_spots {
		by_function.entry(spot.function).or_default().0.push(spot);
	}
	for spot in &spots {
		by_function.entry(spot.function).or_default().1.push(spot);
	}
	let mut rows: Vec<Row> = Vec::new();
	for (function, (was, is)) in by_function {
		let both = !was.is_empty() && !is.is_empty();
		let mut taken = BTreeSet::new();
		for spot in &is {
			let pair = pairs
				.get(&(function, spot.copy))
				.and_then(|&copy| was.iter().find(|other| other.copy == copy));
			if let Some(pair) = pair {
				taken.insert(pair.copy);
				rows.push(Row {
					label: spot.name(),
					was: Some(pair),
					is: Some(spot),
					missing: "",
				});
			} else if both {
				rows.push(Row {
					label: format!("{} (head copy {})", function.name, spot.copy + 1),
					was: None,
					is: Some(spot),
					missing: "unpaired",
				});
			} else {
				rows.push(Row {
					label: spot.name(),
					was: None,
					is: Some(spot),
					missing: "new",
				});
			}
		}
		for spot in was.iter().filter(|spot| !taken.contains(&spot.copy)) {
			rows.push(if both {
				Row {
					label: format!("{} (base copy {})", function.name, spot.copy + 1),
					was: Some(spot),
					is: None,
					missing: "unpaired",
				}
			} else {
				Row {
					label: spot.name(),
					was: Some(spot),
					is: None,
					missing: "gone",
				}
			});
		}
	}
	let cycles = |spot: Option<&Spot>| spot.map_or(0, |spot| spot.costs.cycles());
	rows.sort_by(|a, b| {
		let heat = |row: &Row| cycles(row.is).max(cycles(row.was));
		heat(b).cmp(&heat(a)).then_with(|| a.label.cmp(&b.label))
	});
	rows.truncate(FUNCTIONS);
	let _ = writeln!(
		out,
		"Hottest functions by self cost, and their code size in the benchmark's executable:\n\n\
		 | function | cycles | instructions | code bytes |\n|---|---:|---:|---:|"
	);
	for row in rows {
		let side = |pick: &dyn Fn(&Spot) -> Option<u64>| -> String {
			match (row.was, row.is) {
				// A pair, either side of which may have no size to give.
				(Some(was), Some(is)) => match (pick(was), pick(is)) {
					(Some(was), Some(now)) => moved(Some(was), now),
					(Some(was), None) => format!("{} → n/a", group(was)),
					(None, Some(now)) => format!("n/a → {}", group(now)),
					(None, None) => "n/a".to_owned(),
				},
				(Some(was), None) => pick(was).map_or("n/a".to_owned(), |was| {
					format!("{} (base, {})", group(was), row.missing)
				}),
				(None, Some(is)) if base.is_some() => pick(is).map_or("n/a".to_owned(), |now| {
					format!("{} (head, {})", group(now), row.missing)
				}),
				(None, Some(is)) => pick(is).map_or("n/a".to_owned(), group),
				(None, None) => "n/a".to_owned(),
			}
		};
		let _ = writeln!(
			out,
			"| {} | {} | {} | {} |",
			row.label.replace('|', "\\|"),
			side(&|spot| Some(spot.costs.cycles())),
			side(&|spot| Some(spot.costs.ir())),
			side(&|spot| spot.symbol.map(|(_, size)| size)),
		);
	}
	let text = |side: &Side| side.elf.text;
	let _ = writeln!(
		out,
		"\nWhole executable `.text`: {} bytes.",
		moved(base.map(text), text(head))
	);
}

/// Tables the source lines whose cost is greatest, or that moved most from the base.
fn source(out: &mut String, base: Option<&Side>, head: &Side, cache: &mut BTreeMap<PathBuf, Option<Vec<String>>>) {
	type Lines<'a> = BTreeMap<(String, u64), Line<'a>>;
	let now = head.lines();
	let was = base.map(Side::lines);
	let cost = |lines: &Lines, key: &(String, u64)| lines.get(key).map_or(0, |line| line.costs.cycles());
	let keys: BTreeSet<&(String, u64)> = now.keys().chain(was.iter().flat_map(|was| was.keys())).collect();
	let mut keys: Vec<&(String, u64)> = keys.into_iter().collect();
	if let Some(was) = &was {
		keys.retain(|key| cost(&now, key) != cost(was, key));
		keys.sort_by_key(|key| std::cmp::Reverse(cost(&now, key).abs_diff(cost(was, key))));
	} else {
		keys.sort_by_key(|key| std::cmp::Reverse(cost(&now, key)));
	}
	keys.truncate(LINES);
	if keys.is_empty() {
		out.push_str("\nNo source line's cost moved.\n");
		return;
	}
	let _ = writeln!(
		out,
		"\n{}:\n\n| line | source | cycles | instructions |\n|---|---|---:|---:|",
		if was.is_some() {
			"Source lines whose cost moved most"
		} else {
			"Hottest source lines"
		}
	);
	for key in keys {
		let (file, line) = key;
		// Where the line is, and what is there.
		let found = match now.get(key) {
			Some(found) => Some((head, found)),
			None => base.zip(was.as_ref().and_then(|was| was.get(key))),
		};
		let text = found.map_or(String::new(), |(side, found)| {
			side.tree.source(cache, found.file, *line)
		});
		let show = |pick: fn(&Costs) -> u64| {
			let of = |lines: &Lines| lines.get(key).map_or(0, |line| pick(&line.costs));
			match &was {
				Some(was) => moved(Some(of(was)), of(&now)),
				None => group(of(&now)),
			}
		};
		let _ = writeln!(
			out,
			"| {file}{} | `{}` | {} | {} |",
			if *line == 0 { String::new() } else { format!(":{line}") },
			text.replace('|', "\\|").replace('`', "'"),
			show(Costs::cycles),
			show(Costs::ir),
		);
	}
}

/// One instruction of a function's disassembly.
struct Insn {
	address: u64,
	text: String,
}

/// `spot`'s instructions as objdump disassembles its symbol in `side`'s executable.
fn disassemble(side: &Side, spot: &Spot) -> Result<Vec<Insn>, String> {
	let (start, size) = spot.symbol.expect("only a function with a symbol is disassembled");
	let insns = objdump(&side.elf.path, start, size)?;
	// Every instruction the profile costs is one the disassembly has, or one of them was misread.
	let ran: u64 = insns
		.iter()
		.filter_map(|insn| spot.instrs.get(&insn.address))
		.map(|instr| instr.costs.ir())
		.sum();
	if ran != spot.costs.ir() {
		return Err(format!(
			"the profile of {} ran {} instructions at addresses {OBJDUMP} lists {ran} of",
			spot.name(),
			spot.costs.ir()
		));
	}
	Ok(insns)
}

/// The instructions objdump disassembles in the `size` bytes at address `start` of the ELF file `path`.
fn objdump(path: &Path, start: u64, size: u64) -> Result<Vec<Insn>, String> {
	let out = Command::new(OBJDUMP)
		.args(["--disassemble", "--demangle", "--no-show-raw-insn", "--wide"])
		.arg(format!("--start-address={start:#x}"))
		.arg(format!("--stop-address={:#x}", start + size))
		.arg(path)
		.output()
		.map_err(|e| format!("cannot run {OBJDUMP}: {e}"))?;
	if !out.status.success() {
		return Err(format!(
			"{OBJDUMP} failed ({}): {}",
			out.status,
			String::from_utf8_lossy(&out.stderr).trim()
		));
	}
	let insns: Vec<Insn> = String::from_utf8_lossy(&out.stdout)
		.lines()
		.filter_map(|line| {
			let (address, text) = line.split_once(":\t")?;
			Some(Insn {
				address: u64::from_str_radix(address.trim(), 16).ok()?,
				text: shown(text.trim()),
			})
		})
		.collect();
	if insns.is_empty() {
		return Err(format!(
			"{OBJDUMP} listed no instruction at {start:#x} in {}",
			path.display()
		));
	}
	Ok(insns)
}

/// An instruction without objdump's `<symbol+offset>` after a jump inside its own function, which
/// its address already says. A `#` before the symbol starts objdump's comment on an operand, while
/// one inside it is the symbol's, as a closure's `{closure#0}` is.
fn shown(text: &str) -> String {
	match text.find(" <") {
		Some(at) if text[at..].contains("+0x") && text.ends_with('>') && !text[..at].contains('#') => {
			text[..at].to_owned()
		}
		_ => text.to_owned(),
	}
}

/// The symbol objdump names in `text`, `<name+0x10>` as `name`, which another build moves the
/// offset of but not the name.
fn symbol(text: &str) -> Option<&str> {
	let (start, end) = (text.find('<')?, text.rfind('>')?);
	let name = text.get(start + 1..end)?;
	Some(match name.rsplit_once("+0x") {
		Some((name, offset)) if offset.bytes().all(|b| b.is_ascii_hexdigit()) => name,
		_ => name,
	})
}

/// An instruction as the same instruction reads wherever it sits: its absolute addresses and
/// displacements removed, which a function's moving shifts, but the functions it calls and the
/// symbols it loads kept, which a change of either is.
fn normal(text: &str) -> String {
	let (body, comment) = text.split_once('#').unwrap_or((text, ""));
	let body = body.trim_end();
	let operands = body.split(" <").next().unwrap_or(body).trim_end();
	let mut parts = operands.splitn(2, char::is_whitespace);
	let mnemonic = parts.next().unwrap_or_default();
	let rest = parts.next().unwrap_or_default().trim();
	// A branch's or call's target is a bare address, a place in this function when it names none.
	if !rest.is_empty() && rest.chars().all(|c| c.is_ascii_hexdigit()) {
		return format!("{mnemonic} <{}>", symbol(body).unwrap_or("here"));
	}
	// A displacement from the instruction pointer moves with whatever the function moved past.
	let operands = match operands.find("(%rip)") {
		Some(end) => {
			let start = operands[..end]
				.rfind(|c: char| !(c.is_ascii_hexdigit() || c == 'x' || c == '-'))
				.map_or(0, |at| at + 1);
			format!("{}{}", &operands[..start], &operands[end..])
		}
		None => operands.to_owned(),
	};
	match symbol(comment) {
		Some(name) => format!("{operands} # <{name}>"),
		None => operands,
	}
}

/// The address a branch's or call's bare target operand names.
fn target(text: &str) -> Option<u64> {
	let body = text.split(['#', '<']).next()?;
	let operand = body.split_whitespace().nth(1)?;
	operand
		.chars()
		.all(|c| c.is_ascii_hexdigit())
		.then(|| u64::from_str_radix(operand, 16).ok())
		.flatten()
}

/// The instruction a branch within the function lands on, by its index in `insns`.
fn landing(insns: &[Insn], i: usize) -> Option<usize> {
	let address = target(&insns[i].text)?;
	insns.iter().position(|insn| insn.address == address)
}

/// `steps` with each pair of equal branches to places in the function turned into a
/// [`Step::Retargeted`] unless the alignment pairs where they land: a branch's destination is
/// the instruction at its index in the aligned sequences, which no text of it could name uniquely.
fn settle(steps: Vec<Step>, before: &[Insn], after: &[Insn]) -> Vec<Step> {
	let aligned: BTreeMap<usize, usize> = steps
		.iter()
		.filter_map(|step| match step {
			Step::Same(i, j) => Some((*i, *j)),
			_ => None,
		})
		.collect();
	steps
		.into_iter()
		.map(|step| match step {
			Step::Same(i, j) => match (landing(before, i), landing(after, j)) {
				(None, None) => step,
				(Some(was), Some(now)) if aligned.get(&was) == Some(&now) => step,
				_ => Step::Retargeted(i, j),
			},
			step => step,
		})
		.collect()
}

/// What `spot` cost each instruction of the disassembly `insns`, as its profile has it.
fn costs<'a>(spot: &Spot<'a>, insns: &[Insn]) -> Vec<Option<&'a Instr>> {
	insns
		.iter()
		.map(|insn| spot.instrs.get(&insn.address).copied())
		.collect()
}

/// `spot`'s executed instructions with the cycles each cost, address order, the hottest
/// [`LISTED`] when more ran, and where in the source each is.
fn listing(out: &mut String, side: &Side, spot: &Spot, insns: Vec<Insn>, note: &str) {
	let size = spot.symbol.map_or(0, |(_, size)| size);
	let _ = writeln!(out, "\n{} ({} code bytes{note}):\n\n```", spot.name(), group(size),);
	let costs = costs(spot, &insns);
	let mut executed: Vec<usize> = (0..insns.len()).filter(|&i| costs[i].is_some()).collect();
	if executed.len() > LISTED {
		executed.sort_by_key(|&i| std::cmp::Reverse(costs[i].map_or(0, |instr| instr.costs.cycles())));
		executed.truncate(LISTED);
		executed.sort_unstable();
	}
	let keep: BTreeSet<usize> = executed.iter().copied().collect();
	let _ = writeln!(
		out,
		"{:>8} {:>10} {:>10}  instruction  (source)",
		"address", "executed", "cycles"
	);
	let mut skipped = 0;
	for (i, insn) in insns.iter().enumerate() {
		let Some(instr) = costs[i].filter(|_| keep.contains(&i)) else {
			skipped += 1;
			continue;
		};
		if skipped > 0 {
			let _ = writeln!(
				out,
				"{:>8} … {skipped} instruction(s) not run, or not among the hottest",
				""
			);
			skipped = 0;
		}
		let (file, line) = &instr.at;
		let _ = writeln!(
			out,
			"{:>8x} {:>10} {:>10}  {}  ({}:{})",
			insn.address,
			group(instr.costs.ir()),
			group(instr.costs.cycles()),
			insn.text,
			side.tree.shown(file),
			line
		);
	}
	if skipped > 0 {
		let _ = writeln!(
			out,
			"{:>8} … {skipped} instruction(s) not run, or not among the hottest",
			""
		);
	}
	out.push_str("```\n");
}

/// Each instruction as [`normal`] reads it.
fn normal_of(insns: &[Insn]) -> Vec<String> {
	insns.iter().map(|insn| normal(&insn.text)).collect()
}

/// What one step of turning one disassembly into another does.
#[derive(Debug, PartialEq)]
enum Step {
	Same(usize, usize),
	/// A pair of equal instructions that are branches to code the alignment does not pair.
	Retargeted(usize, usize),
	Del(usize),
	Add(usize),
}

/// The edits that turn `a` into `b`, by their longest common subsequence.
fn lcs(a: &[String], b: &[String]) -> Vec<Step> {
	let (n, m) = (a.len(), b.len());
	// `table[i][j]` is the length of the longest common subsequence of `a[i..]` and `b[j..]`.
	let mut table = vec![0u16; (n + 1) * (m + 1)];
	let at = |i: usize, j: usize| i * (m + 1) + j;
	for i in (0..n).rev() {
		for j in (0..m).rev() {
			table[at(i, j)] = if a[i] == b[j] {
				table[at(i + 1, j + 1)] + 1
			} else {
				table[at(i + 1, j)].max(table[at(i, j + 1)])
			};
		}
	}
	let (mut i, mut j) = (0, 0);
	let mut steps = Vec::new();
	while i < n || j < m {
		if i < n && j < m && a[i] == b[j] {
			steps.push(Step::Same(i, j));
			i += 1;
			j += 1;
		} else if j == m || (i < n && table[at(i + 1, j)] >= table[at(i, j + 1)]) {
			steps.push(Step::Del(i));
			i += 1;
		} else {
			steps.push(Step::Add(j));
			j += 1;
		}
	}
	steps
}

/// Prints how a function's disassembly changed from the base's to the head's, each a side, the
/// function there, and its instructions.
fn diff(
	out: &mut String,
	(base, base_spot, before): (&Side, &Spot, Vec<Insn>),
	(head, spot, after): (&Side, &Spot, Vec<Insn>),
) {
	let sizes = |spot: &Spot| spot.symbol.map_or(0, |(_, size)| size);
	let _ = writeln!(
		out,
		"\n{}: {} code bytes, {} instructions, {} cycles",
		spot.name(),
		moved(Some(sizes(base_spot)), sizes(spot)),
		moved(Some(before.len() as u64), after.len() as u64),
		moved(Some(base_spot.costs.cycles()), spot.costs.cycles()),
	);
	if before.len() > DIFFED || after.len() > DIFFED {
		let _ = writeln!(out, "Too many instructions to diff: more than {DIFFED} on a side.");
		return;
	}
	let steps = settle(lcs(&normal_of(&before), &normal_of(&after)), &before, &after);
	if steps.iter().all(|step| matches!(step, Step::Same(..))) {
		out.push_str("The instructions are the same.\n");
		return;
	}
	let (was, now) = (costs(base_spot, &before), costs(spot, &after));
	out.push_str("\n```diff\n");
	let (mut same, mut changed) = (0, 0);
	for step in steps {
		let shown: Vec<_> = match step {
			Step::Same(..) => {
				same += 1;
				continue;
			}
			Step::Del(i) => vec![('-', &before[i], was[i], base, "")],
			Step::Add(j) => vec![('+', &after[j], now[j], head, "")],
			Step::Retargeted(i, j) => vec![
				('-', &before[i], was[i], base, ", branches elsewhere than the head's"),
				('+', &after[j], now[j], head, ", branches elsewhere than the base's"),
			],
		};
		if same > 0 {
			let _ = writeln!(out, "  … {same} unchanged instruction(s)");
			same = 0;
		}
		for (mark, insn, instr, side, why) in shown {
			let note = instr.map_or("not run".to_owned(), |instr| {
				format!(
					"{} cycles, {}:{}",
					group(instr.costs.cycles()),
					side.tree.shown(&instr.at.0),
					instr.at.1
				)
			});
			let _ = writeln!(out, "{mark} {}  ; {note}{why}", insn.text);
		}
		changed += 1;
		if changed == LISTED {
			let _ = writeln!(out, "… more changes follow, which this lists no further");
			break;
		}
	}
	if same > 0 && changed < LISTED {
		let _ = writeln!(out, "  … {same} unchanged instruction(s)");
	}
	out.push_str("```\n");
}

#[cfg(test)]
mod tests {
	use super::*;

	fn strings(list: &[&str]) -> Vec<String> {
		list.iter().map(|s| (*s).to_owned()).collect()
	}

	#[test]
	fn groups_digits_by_three() {
		assert_eq!(group(0), "0");
		assert_eq!(group(999), "999");
		assert_eq!(group(1000), "1,000");
		assert_eq!(group(1234567), "1,234,567");
	}

	#[test]
	fn shows_a_change_beside_its_base() {
		assert_eq!(moved(None, 1500), "1,500");
		assert_eq!(moved(Some(1000), 1500), "1,000 → 1,500 (+50.0%)");
		assert_eq!(moved(Some(0), 4), "0 → 4");
	}

	#[test]
	fn drops_the_symbol_of_a_jump_within_its_function() {
		assert_eq!(shown("jne    1c4a0 <loops::sum+0xb0>"), "jne    1c4a0");
		assert_eq!(
			shown("jne    1eff0 <<a::Fresh<b::{closure#0}> as a::Sampler>::time+0x240>"),
			"jne    1eff0"
		);
		// A call names its callee, and a comment the symbol an operand reads.
		assert_eq!(shown("call   1d400 <__rust_alloc>"), "call   1d400 <__rust_alloc>");
		assert_eq!(
			shown("lea    0x2f6e(%rip),%rax        # 4f3a0 <x+0x10>"),
			"lea    0x2f6e(%rip),%rax        # 4f3a0 <x+0x10>"
		);
	}

	#[test]
	fn reads_an_instruction_alike_wherever_it_sits() {
		// A place in the function has no name; a callee keeps its own, less any offset.
		assert_eq!(normal("jmp    1c4a0 <loops::sum+0xb0>"), "jmp <loops::sum>");
		assert_eq!(normal("jne    1c4a0"), "jne <here>");
		assert_eq!(normal("call   1d400 <__rust_alloc>"), "call <__rust_alloc>");
		assert_ne!(normal("call   1d400 <a::grow>"), normal("call   1e200 <b::sort>"));
		assert_eq!(normal("call   1d400 <a::grow>"), normal("call   1f990 <a::grow>"));
		// A load keeps the symbol it reads, but not where it is or how far.
		assert_eq!(
			normal("lea    0x2f6e(%rip),%rax        # 4f3a0 <x+0x10>"),
			"lea    (%rip),%rax # <x>"
		);
		assert_ne!(
			normal("lea    0x2f6e(%rip),%rax        # 4f3a0 <x>"),
			normal("lea    0x2f6e(%rip),%rax        # 4f3a0 <y>")
		);
		assert_eq!(normal("movdqa -0x157fc(%rip),%xmm0"), "movdqa (%rip),%xmm0");
		assert_eq!(
			normal("call   *0x562f5(%rip)        # 726f0 <_DYNAMIC+0x250>"),
			"call   *(%rip) # <_DYNAMIC>"
		);
		assert_eq!(normal("mov    %rax,%rbx"), "mov    %rax,%rbx");
		assert_eq!(normal("ret"), "ret");
		// An immediate is no target.
		assert_eq!(normal("mov    $0xdead,%eax"), "mov    $0xdead,%eax");
		assert_eq!(normal("nop"), "nop");
	}

	#[test]
	fn finds_the_edits_between_two_listings() {
		let a = strings(&["push", "mov", "add", "ret"]);
		let b = strings(&["push", "mov", "xor", "add", "ret"]);
		assert_eq!(
			lcs(&a, &b),
			[
				Step::Same(0, 0),
				Step::Same(1, 1),
				Step::Add(2),
				Step::Same(2, 3),
				Step::Same(3, 4)
			]
		);
		assert_eq!(lcs(&b, &a)[2], Step::Del(2));
		assert_eq!(lcs(&[], &a).len(), 4);
		assert!(lcs(&[], &[]).is_empty());
	}

	#[test]
	fn finds_the_symbol_holding_an_address() {
		let elf = Elf {
			path: PathBuf::new(),
			symbols: vec![(0x100, 0x20), (0x120, 0x10), (0x200, 0x8)],
			text: 0,
		};
		assert_eq!(elf.symbol(0x100), Some((0x100, 0x20)));
		assert_eq!(elf.symbol(0x12f), Some((0x120, 0x10)));
		// Past the last byte of `b`, and before every symbol.
		assert_eq!(elf.symbol(0x130), None);
		assert_eq!(elf.symbol(0xff), None);
	}

	#[test]
	fn takes_a_benchmark_and_a_base() {
		let args = |list: &[&str]| strings(list);
		let given = args(&["a::b", "main", "--", "-p", "x"]);
		let parsed = arguments(&given).unwrap();
		assert_eq!(
			(parsed.query.as_str(), parsed.base, parsed.native),
			("a::b", Some("main"), false)
		);
		assert_eq!(parsed.options.cargo, ["-p", "x"]);
		assert_eq!(arguments(&args(&["a::b"])).unwrap().base, None);
		assert!(arguments(&args(&[])).is_err());
		assert!(arguments(&args(&["--out", "x"])).is_err());
		assert!(arguments(&args(&["a", "b", "c"])).is_err());
		// Sampled natively, the flag before or after the name, with cargo's args.
		for given in [
			&["--native", "a::b", "--", "-p", "x"][..],
			&["a::b", "--native", "--", "-p", "x"],
		] {
			let given = args(given);
			let parsed = arguments(&given).unwrap();
			assert_eq!(
				(parsed.query.as_str(), parsed.base, parsed.native),
				("a::b", None, true)
			);
			assert_eq!(parsed.options.cargo, ["-p", "x"]);
		}
		assert!(arguments(&args(&["--native"])).is_err());
		// A native sample of one tree takes no base.
		let based = args(&["--native", "a::b", "main"]);
		let based = arguments(&based).err().unwrap();
		assert!(
			based.starts_with("swole inspect --native samples one tree, so it takes no <base> (main)"),
			"{based}"
		);
	}

	#[test]
	fn splits_a_function_monomorphized_twice_into_a_spot_each() {
		use crate::callgrind::Hot;
		let function = Function {
			name: "fold".to_owned(),
			object: "bench".to_owned(),
		};
		let ir = |n: u64| {
			let mut costs = Costs::default();
			costs.0[0] = n;
			costs
		};
		let instr = |n: u64| Instr {
			costs: ir(n),
			at: ("a.rs".to_owned(), 1),
		};
		// Two copies at 0x100 and 0x200, the later hotter; one more address in no symbol.
		let hot = Hot {
			instrs: [(0x100, instr(5)), (0x204, instr(9)), (0x900, instr(1))].into(),
			lines: BTreeMap::new(),
		};
		let side = Side {
			tree: Tree {
				workspace: PathBuf::new(),
				repo: PathBuf::new(),
				registry: None,
			},
			benchmark: Benchmark {
				name: "b".to_owned(),
				costs: ir(15),
				functions: [(function.clone(), ir(15))].into(),
				callers: Default::default(),
				stacks: Default::default(),
				detail: [(function, hot)].into(),
			},
			threaded: false,
			measured: BTreeSet::new(),
			window: true,
			elf: Elf {
				path: PathBuf::new(),
				symbols: vec![(0x100, 0x20), (0x200, 0x20)],
				text: 0,
			},
			object: "bench".to_owned(),
		};
		let spots = side.spots();
		let seen: Vec<_> = spots
			.iter()
			.map(|spot| (spot.copy, spot.symbol, spot.costs.ir()))
			.collect();
		assert_eq!(
			seen,
			[(0, Some((0x200, 0x20)), 9), (1, Some((0x100, 0x20)), 5), (2, None, 1)]
		);
		assert_eq!(spots[1].name(), "fold (copy 2)");
	}

	fn insns(list: &[(u64, &str)]) -> Vec<Insn> {
		list.iter()
			.map(|&(address, text)| Insn {
				address,
				text: text.to_owned(),
			})
			.collect()
	}

	#[test]
	fn reads_a_branch_by_where_the_alignment_lands_it() {
		let settled =
			|before: &[Insn], after: &[Insn]| settle(lcs(&normal_of(before), &normal_of(after)), before, after);
		let retargeted = |steps: &[Step]| steps.iter().filter(|step| matches!(step, Step::Retargeted(..))).count();
		let base = insns(&[
			(0x10, "cmp    %rax,%rbx"),
			(0x13, "jne    18"),
			(0x15, "inc    %rax"),
			(0x18, "ret"),
		]);
		// The same jump, retargeted to the `inc`.
		let moved_to = insns(&[
			(0x10, "cmp    %rax,%rbx"),
			(0x13, "jne    15"),
			(0x15, "inc    %rax"),
			(0x18, "ret"),
		]);
		assert_eq!(retargeted(&settled(&base, &moved_to)), 1);
		// The same jump after code is added ahead of both: its target moved with it.
		let shifted = insns(&[
			(0x10, "nop"),
			(0x11, "cmp    %rax,%rbx"),
			(0x14, "jne    19"),
			(0x16, "inc    %rax"),
			(0x19, "ret"),
		]);
		assert_eq!(retargeted(&settled(&base, &shifted)), 0);
		// Two blocks that start alike: only where the jump lands tells them apart.
		let blocks = |to: u64| {
			insns(&[
				(0x10, &*format!("jne    {to:x}")),
				(0x12, "mov    %rax,%rbx"),
				(0x14, "add    %rax,%rcx"),
				(0x16, "mov    %rax,%rbx"),
				(0x18, "sub    %rax,%rcx"),
			])
		};
		assert_eq!(retargeted(&settled(&blocks(0x12), &blocks(0x16))), 1);
		assert_eq!(retargeted(&settled(&blocks(0x12), &blocks(0x12))), 0);
	}

	#[test]
	fn keeps_the_instructions_of_a_symbol_nested_in_another_with_the_inner_one() {
		use crate::callgrind::Hot;
		let function = Function {
			name: "f".to_owned(),
			object: "bench".to_owned(),
		};
		let ir = |n: u64| {
			let mut costs = Costs::default();
			costs.0[0] = n;
			costs
		};
		let instr = |n: u64| Instr {
			costs: ir(n),
			at: ("a.rs".to_owned(), 1),
		};
		// An alternate entry at 0x120, sized inside the symbol at 0x100.
		let hot = Hot {
			instrs: [(0x104, instr(5)), (0x124, instr(7))].into(),
			lines: BTreeMap::new(),
		};
		let side = Side {
			tree: Tree {
				workspace: PathBuf::new(),
				repo: PathBuf::new(),
				registry: None,
			},
			benchmark: Benchmark {
				name: "b".to_owned(),
				costs: ir(12),
				functions: [(function.clone(), ir(12))].into(),
				callers: Default::default(),
				stacks: Default::default(),
				detail: [(function, hot)].into(),
			},
			threaded: false,
			measured: BTreeSet::new(),
			window: true,
			elf: Elf {
				path: PathBuf::new(),
				symbols: vec![(0x100, 0x40), (0x120, 0x10)],
				text: 0,
			},
			object: "bench".to_owned(),
		};
		let spots = side.spots();
		let owned: Vec<_> = spots
			.iter()
			.map(|spot| (spot.symbol, spot.instrs.keys().copied().collect()))
			.collect();
		assert_eq!(
			owned,
			[(Some((0x120, 0x10)), vec![0x124]), (Some((0x100, 0x40)), vec![0x104])]
		);
	}

	#[test]
	fn pairs_copies_one_to_one_and_leaves_ties_and_strangers_unpaired() {
		// Each is the other's closest: paired, whatever order they are in.
		assert_eq!(mutual(&[vec![0.1, 0.9], vec![0.8, 0.2]]), [(1, 0), (0, 1)]);
		// Two head copies equally alike one base copy: neither pairs with it.
		assert_eq!(mutual(&[vec![0.9, 0.9]]), []);
		// Two head copies, the nearer taking the base copy, leaves the other without one.
		assert_eq!(mutual(&[vec![0.9, 0.7]]), [(0, 0)]);
		// Too unlike anything to be the same code.
		assert_eq!(mutual(&[vec![0.4]]), []);
		assert_eq!(mutual(&[]), []);
	}

	#[test]
	fn picks_a_resolved_name_only_whole() {
		let jobs = || {
			["a.rs::sum_wide", "a.rs::mean"]
				.map(|name| Job {
					label: name.to_owned(),
					command: Command::new("true"),
					expect: Some(name.to_owned()),
					rustflags: Default::default(),
					valgrind_only: false,
					build: Default::default(),
					owned: Default::default(),
					scratch: Default::default(),
				})
				.into()
		};
		let tree = Path::new("base");
		// What a user types may be part of one name.
		assert_eq!(
			pick(jobs(), Name::Part("sum"), tree).map(|job| job.label).as_deref(),
			Ok("a.rs::sum_wide")
		);
		// A name the head resolved is not a part of another benchmark's on the base.
		assert!(pick(jobs(), Name::Whole("a.rs::sum"), tree).is_err_and(|e| e.contains("no benchmark a.rs::sum")));
		assert_eq!(
			pick(jobs(), Name::Whole("a.rs::mean"), tree)
				.map(|job| job.label)
				.as_deref(),
			Ok("a.rs::mean")
		);
	}

	#[test]
	fn names_a_source_alike_in_every_checkout() {
		let ir = {
			let mut costs = Costs::default();
			costs.0[0] = 1;
			costs
		};
		let side = |workspace: &str, repo: &str| Side {
			tree: Tree {
				workspace: PathBuf::from(workspace),
				repo: PathBuf::from(repo),
				registry: None,
			},
			benchmark: Benchmark {
				name: "b".to_owned(),
				costs: ir,
				functions: BTreeMap::new(),
				callers: Default::default(),
				stacks: Default::default(),
				detail: BTreeMap::new(),
			},
			threaded: false,
			measured: BTreeSet::new(),
			window: true,
			elf: Elf {
				path: PathBuf::new(),
				symbols: Vec::new(),
				text: 0,
			},
			object: String::new(),
		};
		// The base's worktree and the working tree, each a repository whose workspace is its `rs/`.
		let (base, head) = (
			side("/cache/worktree/rs", "/cache/worktree"),
			side("/home/me/repo/rs", "/home/me/repo"),
		);
		// A file of the workspace by its placeholder, and one outside the workspace's remap, such as
		// C a build script compiled in the repository beside it, read alike on both sides.
		for side in [&base, &head] {
			assert_eq!(side.tree.shown("${workspace}/src/a.rs"), "rs/src/a.rs");
			assert_eq!(
				side.tree.shown(&format!("{}/src/a.rs", side.tree.workspace.display())),
				"rs/src/a.rs"
			);
			assert_eq!(
				side.tree.shown(&format!("{}/native/b.c", side.tree.repo.display())),
				"native/b.c"
			);
		}
		// Whole path components only.
		assert_eq!(head.tree.shown("/home/me/repo-utils/a.c"), "/home/me/repo-utils/a.c");
	}

	#[test]
	fn names_and_reads_a_remapped_registry_file() {
		let home = cargo::Scratch::create().unwrap();
		let registry = home.0.join("registry");
		let index = "index.crates.io-1949cf8c6b5b557f";
		let dir = registry.join(format!("src/{index}/ring-0.17.14/pregenerated"));
		std::fs::create_dir_all(&dir).unwrap();
		std::fs::write(dir.join("x86_64-mont5-elf.S"), "first\n  second line  \n").unwrap();
		let tree = Tree {
			workspace: "/home/me/repo".into(),
			repo: "/home/me/repo".into(),
			registry: Some(registry),
		};
		let single = format!("${{cargo_registry}}/src/{index}/ring-0.17.14/pregenerated/x86_64-mont5-elf.S");
		// An assembly unit's remapped directory and remapped file name, joined.
		let doubled = format!("${{cargo_registry}}/src/{index}/ring-0.17.14/{single}");
		let mut cache = BTreeMap::new();
		for path in [&single, &doubled] {
			assert_eq!(tree.shown(path), "ring-0.17.14/pregenerated/x86_64-mont5-elf.S");
			assert_eq!(tree.source(&mut cache, path, 2), "second line");
		}
		// Another version of the crate is not this one, even beside it.
		let other = format!("${{cargo_registry}}/src/{index}/ring-0.17.15/pregenerated/x86_64-mont5-elf.S");
		assert_eq!(tree.shown(&other), "ring-0.17.15/pregenerated/x86_64-mont5-elf.S");
		assert_eq!(tree.source(&mut cache, &other, 2), "");
		// The base's and the head's checkouts name a workspace file alike, yet each reads its own.
		let checkouts = ["base", "head"].map(|name| {
			let dir = home.0.join(name);
			std::fs::create_dir_all(&dir).unwrap();
			std::fs::write(dir.join("a.rs"), format!("{name}\n")).unwrap();
			Tree {
				workspace: dir.clone(),
				repo: dir,
				registry: None,
			}
		});
		for tree in &checkouts {
			let name = tree.workspace.file_name().unwrap().to_str().unwrap();
			assert_eq!(tree.source(&mut cache, "${workspace}/a.rs", 1), name);
		}
		// Without Cargo's home, nothing reads.
		let homeless = Tree { registry: None, ..tree };
		assert_eq!(homeless.source(&mut BTreeMap::new(), &single, 2), "");
		// The workspace's own, an absolute registry path, and any other path read as before.
		assert_eq!(homeless.shown("${workspace}/src/a.rs"), "src/a.rs");
		assert_eq!(
			homeless.shown(&format!("/home/me/.cargo/registry/src/{index}/ring-0.17.14/src/lib.rs")),
			"ring-0.17.14/src/lib.rs"
		);
		assert_eq!(homeless.shown("src/lib.rs"), "src/lib.rs");
		assert_eq!(homeless.shown("/usr/include/stdio.h"), "/usr/include/stdio.h");
	}
}
