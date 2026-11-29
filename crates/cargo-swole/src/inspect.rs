//! `swole inspect`: where a benchmark's simulated cost falls inside its hot functions, by source
//! line and by instruction, and what each function's code weighs, beside a base commit's when
//! given, from one run of the benchmark under Callgrind dumping every line and instruction.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::callgrind::{Benchmark, Costs, Function, Hot};
use crate::compare::Checkout;
use crate::{Dump, Job, Mode, Options, cargo};

/// The most hot functions tabled, and the most of them disassembled.
const FUNCTIONS: usize = 5;
const DISASSEMBLED: usize = 3;

/// The most source lines tabled.
const LINES: usize = 10;

/// The most executed instructions one function lists, hottest first, and the most instructions of
/// either side's function a diff compares, since its table grows with their product.
const LISTED: usize = 120;
const DIFFED: usize = 4000;

/// What `swole inspect` runs to disassemble, which binutils ships.
const OBJDUMP: &str = "objdump";

const USAGE: &str = "usage: swole inspect <benchmark> [<base>] [-- cargo bench args...]";

/// Runs `swole inspect`: `args` follow the subcommand.
pub fn inspect(args: &[String]) -> Result<(), String> {
	let (query, base, options) = arguments(args)?;
	disassembler()?;
	crate::fits(
		&std::fs::read_to_string("/proc/self/limits").map_err(|e| format!("cannot read /proc/self/limits: {e}"))?,
	)?;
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
	let (name, after) = measure(Path::new("."), &head, &query)?;
	let before = match (&checkout, before) {
		(Some(checkout), Some(cargo)) => {
			eprintln!(
				"swole: building {} ({}) in {}",
				checkout.base,
				checkout.short(),
				checkout.dir.display()
			);
			Some(measure(&checkout.dir, &cargo, &name)?.1)
		}
		(Some(checkout), None) => {
			return Err(format!(
				"{} has nothing the cargo args select, so no {name}",
				checkout.base
			));
		}
		(None, _) => None,
	};
	print!("{}", render(&name, before.as_ref(), &after)?);
	Ok(())
}

/// The benchmark to inspect, the commit to inspect it against, and the options that build it.
fn arguments(args: &[String]) -> Result<(String, Option<&str>, Options), String> {
	let split = args.iter().position(|arg| arg == "--").unwrap_or(args.len());
	let (names, cargo) = args.split_at(split);
	let mut names = names.iter();
	let query = names.next().filter(|name| !name.starts_with('-')).ok_or(USAGE)?;
	let base = names.next().map(String::as_str);
	if names.next().is_some() || base.is_some_and(|base| base.starts_with('-')) {
		return Err(USAGE.to_owned());
	}
	// The same parser every mode reads `-- cargo args` with.
	let options = Options::parse(cargo, Mode::Sim, base.is_some())?;
	Ok((query.clone(), base, options))
}

/// Fails unless `objdump` runs, before a build or a profile is spent on a run that cannot finish.
fn disassembler() -> Result<(), String> {
	match Command::new(OBJDUMP).arg("--version").output() {
		Ok(out) if out.status.success() => Ok(()),
		_ => Err(format!(
			"swole inspect disassembles with {OBJDUMP}, which binutils ships, and none runs on PATH"
		)),
	}
}

/// The only job named `query`, or else the only one whose name holds it.
fn pick(jobs: Vec<Job>, query: &str, tree: &Path) -> Result<Job, String> {
	let mut jobs: Vec<Job> = jobs.into_iter().filter(|job| job.expect.is_some()).collect();
	let holds: Vec<usize> = (0..jobs.len())
		.filter(|&i| jobs[i].expect.as_deref().is_some_and(|name| name.contains(query)))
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
	/// The repository's top, which the sources' paths are within.
	top: PathBuf,
	benchmark: Benchmark,
	/// Whether another thread ran beside the benchmark, which Valgrind counts too.
	threaded: bool,
	/// The benchmark's own executable, which holds the code that disassembles.
	elf: Elf,
	/// What functions of that executable are called in the profile.
	object: String,
}

/// Builds the benchmarks in `dir`, and profiles the one `query` names, returning its name.
fn measure(dir: &Path, cargo: &[String], query: &str) -> Result<(String, Side), String> {
	let dir = dir
		.canonicalize()
		.map_err(|e| format!("cannot resolve {}: {e}", dir.display()))?;
	let jobs = cargo::jobs(
		&dir,
		&cargo::Build {
			args: cargo,
			rustflags: crate::bench::SYMBOLS,
		},
	)?;
	let job = pick(jobs, query, &dir)?;
	let name = job.expect.clone().expect("a picked job names its benchmark");
	let exe = PathBuf::from(job.command.get_program());
	let elf = Elf::load(&exe)?;
	let preload = crate::preload::install()?;
	let work = crate::work(&dir)?;
	eprintln!("swole: profiling {name} by line and instruction");
	let profiled = crate::profile(&job, &work.join("0"), &preload, Dump::Instruction)?;
	std::fs::remove_dir_all(&work).map_err(|e| format!("cannot remove {}: {e}", work.display()))?;
	let benchmark = profiled
		.benchmarks
		.into_iter()
		.find(|benchmark| benchmark.name == name)
		.ok_or(format!("{name} measured nothing"))?;
	let threaded = crate::perf::threads(&profiled.stdout).get(&name) == Some(&true);
	let top = Command::new("git")
		.args(["rev-parse", "--show-toplevel"])
		.current_dir(&dir)
		.output()
		.ok()
		.filter(|out| out.status.success())
		.map_or(dir.clone(), |out| {
			PathBuf::from(String::from_utf8_lossy(&out.stdout).trim())
		});
	let side = Side {
		top,
		benchmark,
		threaded,
		object: crate::callgrind::object(exe.to_str().ok_or("an executable's path is not UTF-8")?),
		elf,
	};
	// Without line tables, every hot line is `???` and the tables below would say nothing.
	let known: u64 = side
		.benchmark
		.detail
		.values()
		.flat_map(|hot| &hot.lines)
		.filter(|((file, _), _)| file != "???")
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

/// An executable's function symbols and `.text`.
struct Elf {
	path: PathBuf,
	/// Each function symbol's address, size, and demangled name, by address.
	symbols: Vec<(u64, u64, String)>,
	/// The size of the `.text` section, all the code.
	text: u64,
}

impl Elf {
	fn load(path: &Path) -> Result<Self, String> {
		use object::{Object as _, ObjectSection as _, ObjectSymbol as _};
		let data = std::fs::read(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
		let file = object::File::parse(&*data).map_err(|e| format!("{} is not an executable: {e}", path.display()))?;
		let mut symbols: Vec<(u64, u64, String)> = file
			.symbols()
			.filter(|symbol| symbol.kind() == object::SymbolKind::Text && symbol.size() > 0)
			.filter_map(|symbol| {
				Some((
					symbol.address(),
					symbol.size(),
					crate::profile::demangle(symbol.name().ok()?),
				))
			})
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
		let i = self.symbols.partition_point(|&(start, _, _)| start <= address);
		let &(start, size, _) = self.symbols.get(i.checked_sub(1)?)?;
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
			let data = std::fs::read(path).ok()?;
			let file = object::File::parse(&*data).ok()?;
			Some(file.section_by_name(".text")?.size())
		})
	}
}

/// One function of a profile: its self cost, and where its code is when it is the executable's.
struct Spot<'a> {
	function: &'a Function,
	costs: Costs,
	hot: &'a Hot,
	/// The function's symbol in the executable: its address and size.
	symbol: Option<(u64, u64)>,
}

impl Side {
	/// Each function that ran, the most cycles first, ties by name.
	fn spots(&self) -> Vec<Spot<'_>> {
		let mut spots: Vec<Spot> = self
			.benchmark
			.functions
			.iter()
			.filter_map(|(function, &costs)| {
				let hot = self.benchmark.detail.get(function)?;
				let symbol = (function.object == self.object)
					.then(|| hot.instrs.keys().next().and_then(|&at| self.elf.symbol(at)))
					.flatten();
				Some(Spot {
					function,
					costs,
					hot,
					symbol,
				})
			})
			.collect();
		spots.sort_by(|a, b| {
			b.costs
				.cycles()
				.cmp(&a.costs.cycles())
				.then_with(|| a.function.cmp(b.function))
		});
		spots
	}

	/// What `path` is called in the tables: within the repository, or under Rust's library or
	/// a registry's crate, so a base's worktree and the working tree name a file alike.
	fn shown(&self, path: &str) -> String {
		if let Some(rest) = path.strip_prefix(self.top.to_str().unwrap_or_default()) {
			return rest.trim_start_matches('/').to_owned();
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

	/// Each source line's cost, summed over functions that share it, by shown path and line, with
	/// the file as the profile names it and the first function that ran it.
	fn lines(&self) -> BTreeMap<(String, u64), Line<'_>> {
		let mut lines: BTreeMap<(String, u64), Line> = BTreeMap::new();
		for (function, hot) in &self.benchmark.detail {
			for ((file, line), costs) in &hot.lines {
				let entry = lines.entry((self.shown(file), *line)).or_insert_with(|| Line {
					costs: Costs::default(),
					file,
					function: &function.name,
				});
				entry.costs.add(costs);
			}
		}
		lines
	}

	/// The source text of line `line` of the file at `path`, trimmed, or nothing when it cannot be read.
	fn source(cache: &mut BTreeMap<String, Option<Vec<String>>>, path: &str, line: u64) -> String {
		let text = cache
			.entry(path.to_owned())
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

/// What one source line cost, over every function that ran it.
struct Line<'a> {
	costs: Costs,
	file: &'a str,
	function: &'a str,
}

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
fn render(name: &str, base: Option<&Side>, head: &Side) -> Result<String, String> {
	let mut out = String::new();
	let (cycles, instructions) = (head.benchmark.costs.cycles(), head.benchmark.costs.ir());
	let _ = writeln!(
		out,
		"{name}: {} cycles, {} instructions, simulated by one run under Valgrind\n",
		moved(base.map(|base| base.benchmark.costs.cycles()), cycles),
		moved(base.map(|base| base.benchmark.costs.ir()), instructions)
	);
	if head.threaded || base.is_some_and(|base| base.threaded) {
		out.push_str(
			"Another thread ran beside the benchmark, whose work Valgrind counts too: these costs can move between runs.\n\n",
		);
	}
	let mut cache: BTreeMap<String, Option<Vec<String>>> = BTreeMap::new();
	functions(&mut out, base, head);
	if base.is_some() {
		out.push_str("\nLines compare by number, so lines the change moved read as changed.\n");
	}
	source(&mut out, base, head, &mut cache);
	let spots = head.spots();
	let base_spots = base.map(Side::spots);
	for spot in spots.iter().filter(|spot| spot.symbol.is_some()).take(DISASSEMBLED) {
		let after = disassemble(head, spot)?;
		let before = base_spots
			.as_ref()
			.and_then(|spots| spots.iter().find(|other| other.function == spot.function));
		match (base, before) {
			(Some(base), Some(before)) => {
				let was = disassemble(base, before)?;
				diff(&mut out, (base, before, was), (head, spot, after));
			}
			_ => listing(&mut out, head, spot, after, base.is_some()),
		}
	}
	if spots.iter().all(|spot| spot.symbol.is_none()) {
		out.push_str("\nNo hot function is in the benchmark's own executable, so there is no code to disassemble.\n");
	}
	Ok(out)
}

/// Tables the hottest functions, by self cost, with each one's code size.
fn functions(out: &mut String, base: Option<&Side>, head: &Side) {
	let spots = head.spots();
	let base_spots = base.map(Side::spots);
	let find = |spots: &[Spot], function: &Function| -> Option<(Costs, Option<u64>)> {
		spots
			.iter()
			.find(|spot| spot.function == function)
			.map(|spot| (spot.costs, spot.symbol.map(|(_, size)| size)))
	};
	// The hottest of either side.
	let mut rows: Vec<&Function> = spots.iter().map(|spot| spot.function).collect();
	if let Some(base_spots) = &base_spots {
		for spot in base_spots.iter().take(FUNCTIONS) {
			if !rows.contains(&spot.function) {
				rows.push(spot.function);
			}
		}
	}
	let cycles_of = |function: &Function| {
		let head = find(&spots, function).map_or(0, |(costs, _)| costs.cycles());
		let base = base_spots
			.as_ref()
			.and_then(|spots| find(spots, function))
			.map_or(0, |(costs, _)| costs.cycles());
		head.max(base)
	};
	rows.sort_by_key(|function| std::cmp::Reverse(cycles_of(function)));
	rows.truncate(FUNCTIONS);
	let _ = writeln!(
		out,
		"Hottest functions by self cost, and their code size in the benchmark's executable:\n\n\
		 | function | cycles | instructions | code bytes |\n|---|---:|---:|---:|"
	);
	for function in rows {
		let now = find(&spots, function);
		let was = base_spots.as_ref().and_then(|spots| find(spots, function));
		let side = |pick: &dyn Fn((Costs, Option<u64>)) -> Option<u64>| -> String {
			match (was.and_then(pick), now.and_then(pick)) {
				(was, Some(now)) if base.is_some() => moved(was, now),
				(Some(was), None) => format!("{} → gone", group(was)),
				(_, Some(now)) => group(now),
				(None, None) => "n/a".to_owned(),
			}
		};
		let _ = writeln!(
			out,
			"| {} | {} | {} | {} |",
			function.name.replace('|', "\\|"),
			side(&|(costs, _)| Some(costs.cycles())),
			side(&|(costs, _)| Some(costs.ir())),
			side(&|(_, size)| size),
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
fn source(out: &mut String, base: Option<&Side>, head: &Side, cache: &mut BTreeMap<String, Option<Vec<String>>>) {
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
		// Where the line is, and what is there: its file's text, or for code with none, its function.
		let found = now.get(key).or_else(|| was.as_ref().and_then(|was| was.get(key)));
		let text = match found {
			Some(found) if file == "???" => format!("in {}", found.function),
			Some(found) => Side::source(cache, found.file, *line),
			None => String::new(),
		};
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
	let out = Command::new(OBJDUMP)
		.args(["--disassemble", "--demangle", "--no-show-raw-insn", "--wide"])
		.arg(format!("--start-address={start:#x}"))
		.arg(format!("--stop-address={:#x}", start + size))
		.arg(&side.elf.path)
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
		return Err(format!("{OBJDUMP} listed no instruction at {start:#x}"));
	}
	Ok(insns)
}

/// An instruction without objdump's `<symbol+offset>` after a jump inside its own function, which
/// its address already says.
fn shown(text: &str) -> String {
	match text.find(" <") {
		Some(at) if text[at..].contains("+0x") && text.ends_with('>') && !text.contains('#') => text[..at].to_owned(),
		_ => text.to_owned(),
	}
}

/// An instruction as the same instruction reads wherever it sits: its absolute targets and
/// symbols removed, which a function's moving shifts.
fn normal(text: &str) -> String {
	let text = text.split(['#', '<']).next().unwrap_or(text).trim_end();
	let mut parts = text.splitn(2, char::is_whitespace);
	let mnemonic = parts.next().unwrap_or_default();
	let operands = parts.next().unwrap_or_default().trim();
	// A branch's or call's target is a bare address.
	let target = !operands.is_empty() && operands.chars().all(|c| c.is_ascii_hexdigit());
	if target {
		return format!("{mnemonic} <target>");
	}
	// A displacement from the instruction pointer moves with whatever the function moved past.
	match text.find("(%rip)") {
		Some(end) => {
			let start = text[..end]
				.rfind(|c: char| !(c.is_ascii_hexdigit() || c == 'x' || c == '-'))
				.map_or(0, |at| at + 1);
			format!("{}{}", &text[..start], &text[end..])
		}
		None => text.to_owned(),
	}
}

/// What `spot` cost each instruction of the disassembly `insns`, as its profile has it.
fn costs<'a>(spot: &'a Spot, insns: &[Insn]) -> Vec<Option<&'a crate::callgrind::Instr>> {
	insns.iter().map(|insn| spot.hot.instrs.get(&insn.address)).collect()
}

/// `spot`'s executed instructions with the cycles each cost, address order, the hottest
/// [`LISTED`] when more ran, and where in the source each is.
fn listing(out: &mut String, side: &Side, spot: &Spot, insns: Vec<Insn>, new: bool) {
	let size = spot.symbol.map_or(0, |(_, size)| size);
	let _ = writeln!(
		out,
		"\n{} ({} code bytes{}):\n\n```",
		spot.function.name,
		group(size),
		if new { ", new" } else { "" }
	);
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
			side.shown(file),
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

/// What one step of turning one disassembly into another does.
#[derive(Debug, PartialEq)]
enum Step {
	Same(usize, usize),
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
		spot.function.name,
		moved(Some(sizes(base_spot)), sizes(spot)),
		moved(Some(before.len() as u64), after.len() as u64),
		moved(Some(base_spot.costs.cycles()), spot.costs.cycles()),
	);
	if before.len() > DIFFED || after.len() > DIFFED {
		let _ = writeln!(out, "Too many instructions to diff: more than {DIFFED} on a side.");
		return;
	}
	let normal_of = |insns: &[Insn]| insns.iter().map(|insn| normal(&insn.text)).collect::<Vec<_>>();
	let steps = lcs(&normal_of(&before), &normal_of(&after));
	if steps.iter().all(|step| matches!(step, Step::Same(..))) {
		out.push_str("The instructions are the same.\n");
		return;
	}
	let (was, now) = (costs(base_spot, &before), costs(spot, &after));
	out.push_str("\n```diff\n");
	let (mut same, mut changed) = (0, 0);
	for step in steps {
		let (mark, insn, instr, side) = match step {
			Step::Same(..) => {
				same += 1;
				continue;
			}
			Step::Del(i) => ('-', &before[i], was[i], base),
			Step::Add(j) => ('+', &after[j], now[j], head),
		};
		if same > 0 {
			let _ = writeln!(out, "  … {same} unchanged instruction(s)");
			same = 0;
		}
		let note = instr.map_or("not run".to_owned(), |instr| {
			format!(
				"{} cycles, {}:{}",
				group(instr.costs.cycles()),
				side.shown(&instr.at.0),
				instr.at.1
			)
		});
		let _ = writeln!(out, "{mark} {}  ; {note}", insn.text);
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
	fn reads_an_instruction_alike_wherever_it_sits() {
		assert_eq!(normal("jmp    1c4a0 <loops::sum+0xb0>"), "jmp <target>");
		assert_eq!(normal("call   1d400 <__rust_alloc>"), "call <target>");
		assert_eq!(normal("jne    1c4a0"), "jne <target>");
		assert_eq!(
			normal("lea    0x2f6e(%rip),%rax        # 4f3a0 <x>"),
			"lea    (%rip),%rax"
		);
		assert_eq!(normal("movdqa -0x157fc(%rip),%xmm0"), "movdqa (%rip),%xmm0");
		assert_eq!(normal("call   *0x562f5(%rip)"), "call   *(%rip)");
		assert_eq!(normal("mov    %rax,%rbx"), "mov    %rax,%rbx");
		assert_eq!(normal("ret"), "ret");
		// An immediate is no target.
		assert_eq!(normal("mov    $0xdead,%eax"), "mov    $0xdead,%eax");
		// But a bare `add` of hex digits would read as one: objdump prints no such operand.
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
			symbols: vec![
				(0x100, 0x20, "a".into()),
				(0x120, 0x10, "b".into()),
				(0x200, 0x8, "c".into()),
			],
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
		let (query, base, options) = arguments(&given).unwrap();
		assert_eq!((query.as_str(), base), ("a::b", Some("main")));
		assert_eq!(options.cargo, ["-p", "x"]);
		assert_eq!(arguments(&args(&["a::b"])).unwrap().1, None);
		assert!(arguments(&args(&[])).is_err());
		assert!(arguments(&args(&["--out", "x"])).is_err());
		assert!(arguments(&args(&["a", "b", "c"])).is_err());
	}
}
