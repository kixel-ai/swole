//! `swole inspect`: where a benchmark's simulated cost falls inside its hot functions, by source
//! line and by instruction, and what each function's code weighs, beside a base tree's when
//! given, from one run of the benchmark under SwoleSim costing every line and instruction; or with
//! `--native`, where its sampled cycles fall on this host's hardware.

mod diff;
mod disasm;
mod json;
pub(crate) mod native;
#[cfg(test)]
mod test;

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::rc::Rc;

use diff::{DIFFED, lcs, pair_scores};

use crate::compare::{Checkout, Sides};
use crate::elf::PagedFile;
use crate::lifecycle::Capture as _;
use crate::profile::{Benchmark, Costs, Function, Instr};
use crate::{Job, Options, args, cargo, usage};

/// The most hot functions tabled, and the most of them disassembled.
const FUNCTIONS: usize = 5;
const DISASSEMBLED: usize = 3;

/// The most source lines tabled.
const LINES: usize = 10;

/// The most executed instructions one function lists, hottest first.
const LISTED: usize = 120;

/// The most copies of a function that are tried against one of the other side's, and how much of
/// the two a copy's instructions must share to be the same code.
const COPIES: usize = 8;
const RESEMBLANCE: f64 = 0.5;

/// Why `inspect` cannot simulate on this host, whose hardware `--native` cannot sample either.
#[cfg(not(swole_sim))]
const HOST: &str = "swole inspect needs x86_64 or aarch64 Linux with glibc, where SwoleSim runs: swole bench times benchmarks by wall clock on this \
                    host, paired with <base>'s when given one";

/// The flag that samples the benchmark on this host's hardware rather than simulating it.
const NATIVE: &str = "--native";

/// Runs `swole inspect`: `args` follow the subcommand.
pub fn inspect(args: &[String]) -> Result<(), String> {
	let Arguments {
		query,
		base,
		base_dir,
		native,
		options,
	} = arguments(args)?;
	// Before a checkout and a build that could only end here.
	#[cfg(not(swole_sim))]
	if !native {
		return Err(HOST.to_owned());
	}
	if native {
		return native::inspect(&query, &options);
	}
	let checkout = base.map(|base| Checkout::new(base, &options)).transpose()?;
	let (before, head) = if let Some(folder) = base_dir {
		let sides = Sides::prepared(folder, &options)?;
		(Some((Path::new(folder), folder.to_owned(), sides.base)), sides.head)
	} else if let Some(checkout) = &checkout {
		let sides = checkout.select(&options)?;
		let label = format!("{} ({}) in {}", checkout.base, checkout.short(), checkout.dir.display());
		(Some((checkout.dir.as_path(), label, sides.base)), sides.head)
	} else {
		(None, Some(options.cargo.clone()))
	};
	let head = head.ok_or("the working tree has nothing the cargo args select")?;
	eprintln!("swole: building the working tree");
	let prepared = base_dir.is_some();
	let (name, after, exe) = measure(
		Path::new("."),
		options.build_args(&head, true),
		Name::Part(&query),
		prepared,
	)?;
	let before = if let Some((dir, label, cargo)) = before {
		let cargo = cargo.ok_or_else(|| format!("{label} has nothing the cargo args select, so no {name}"))?;
		// The caller might already build the head in the prepared directory's target, even via a symlink.
		if prepared
			&& let Ok(target) = dir.join("target").canonicalize()
			&& exe
				.canonicalize()
				.map_err(|e| format!("cannot resolve {}: {e}", exe.display()))?
				.starts_with(&target)
		{
			return Err(format!(
				"the working tree builds in --base-dir's {}: choose a separate --target-dir",
				target.display()
			));
		}
		eprintln!("swole: building {label}");
		Some(measure(dir, options.build_args(&cargo, false), Name::Whole(&name), prepared)?.1)
	} else {
		None
	};
	show(&name, before.as_ref(), &after, base_dir, options.json)
}

/// What `swole inspect` was asked.
struct Arguments<'a> {
	/// The benchmark, its optional comparison commit or prepared directory, and whether to sample it natively.
	query: String,
	base: Option<&'a str>,
	base_dir: Option<&'a str>,
	native: bool,
	/// What builds it.
	options: Options,
}

/// Whether `swole inspect` takes `args`.
#[cfg(test)]
pub(crate) fn parses(args: &[String]) -> bool {
	arguments(args).is_ok()
}

/// Reads `swole inspect`'s arguments.
fn arguments(args: &[String]) -> Result<Arguments<'_>, String> {
	let (mut query, mut base, mut base_dir, mut native) = (None, None, None, false);
	let mut options = Options::default();
	let mut args = args.iter();
	while let Some(arg) = args.next() {
		if arg == NATIVE {
			native = true;
		} else if arg == "--json" {
			options.json = true;
		} else if arg == "--base-dir" || arg.starts_with("--base-dir=") {
			let folder = arg
				.strip_prefix("--base-dir=")
				.or_else(|| args.next().map(String::as_str).filter(|path| !path.starts_with('-')))
				.filter(|path| !path.is_empty())
				.ok_or("--base-dir takes a folder")?;
			if base_dir.replace(folder).is_some() {
				return Err("swole inspect takes only one --base-dir".to_owned());
			}
		} else if args::take("inspect <benchmark>", arg, &mut args, &mut options.cargo)? {
		} else if arg.starts_with('-') || base.is_some() {
			return Err(format!("unknown argument {arg}\n\n{}", usage::INSPECT));
		} else if query.is_none() {
			query = Some(arg.clone());
		} else {
			base = Some(arg.as_str());
		}
	}
	let query = query.ok_or(usage::INSPECT)?;
	if base_dir.is_some() && (base.is_some() || native) {
		return Err("swole inspect cannot combine --base-dir with <base> or --native".to_owned());
	}
	if native && let Some(base) = base {
		return Err(format!(
			"swole inspect --native samples one tree, so it takes no <base> ({base}): compare natively with swole bench \
			 {base}, or by line and instruction, simulated, with swole inspect <benchmark> {base}"
		));
	}
	Ok(Arguments {
		query,
		base,
		base_dir,
		native,
		options,
	})
}

/// A benchmark by the name a user typed, which may be part of one, or by a name already resolved.
#[derive(Clone, Copy)]
enum Name<'a> {
	Part(&'a str),
	Whole(&'a str),
}

/// [`pick`]s one of the benchmarks `found` lists in `tree`, or says which targets left it none.
fn find(found: &cargo::Discovered, name: Name, tree: &Path) -> Result<Job, String> {
	let (Name::Part(query) | Name::Whole(query)) = name;
	match (name, found.foreign()) {
		// Nobody can fix the targets of the base, whose names are whole.
		(Name::Part(_), foreign @ [_, ..]) => Err(cargo::foreign(
			&format!("{} has no benchmark {query}", tree.display()),
			foreign,
		)),
		_ => pick(found.jobs(), name, tree),
	}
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

fn partial_vanished<'a>(
	runnable: impl Iterator<Item = &'a str>,
	skipped: &'a BTreeSet<String>,
	query: Name<'a>,
) -> Option<Vec<&'a str>> {
	let matches = |name: &str| match query {
		Name::Whole(query) => name == query,
		Name::Part(query) => name.contains(query),
	};
	if runnable.into_iter().any(matches) {
		return None;
	}
	let vanished: Vec<&str> = skipped
		.iter()
		.map(String::as_str)
		.filter(|name| matches(name))
		.collect();
	(!vanished.is_empty()).then_some(vanished)
}

/// Everything one side's profile gives.
struct Side {
	tree: Tree,
	benchmark: Benchmark,
	/// Whether another thread ran beside the benchmark, which SwoleSim counts too.
	threaded: bool,
	/// The benchmark's own executable, which holds the code that disassembles.
	elf: Elf,
	/// What functions of that executable are called in the profile.
	object: String,
}

/// Lists the harness targets `found` again under SwoleSim, as `sim` does, returning the benchmarks
/// only the host lists.
#[cfg(swole_sim)]
fn relist(found: &mut cargo::Discovered) -> Result<BTreeSet<String>, String> {
	crate::swolesim::relist(found, &crate::swolesim::cpu()?)
}

#[cfg(not(swole_sim))]
fn relist(_: &mut cargo::Discovered) -> Result<BTreeSet<String>, String> {
	Err(HOST.to_owned())
}

/// Runs `job` under SwoleSim, its output in `run`, costing each line and instruction.
#[cfg(swole_sim)]
fn profile(job: &Job, run: &crate::Work) -> Result<(crate::Found, Costs, crate::profile::Detail), String> {
	crate::swolesim::measure(
		job,
		run,
		&crate::cores::performance()?,
		&crate::swolesim::cpu()?,
		true,
		None,
	)?
	.try_into()
	.map(|[one]: [_; 1]| one)
	.map_err(|_| "expected one benchmark for inspect".to_owned())
}

#[cfg(not(swole_sim))]
fn profile(_: &Job, _: &crate::Work) -> Result<(crate::Found, Costs, crate::profile::Detail), String> {
	Err(HOST.to_owned())
}

/// Profile the benchmark `query` names, retaining its executable path to check for a shared target.
fn measure(
	dir: &Path,
	build: cargo::Build<'_>,
	query: Name,
	prepared: bool,
) -> Result<(String, Side, PathBuf), String> {
	let dir = dir
		.canonicalize()
		.map_err(|e| format!("cannot resolve {}: {e}", dir.display()))?;
	// Listed under SwoleSim, as `sim` lists, so a name its report holds is one this profiles.
	let mut found = cargo::discover(&dir, &build)?;
	let skipped = relist(&mut found)?;
	// A whole name only the host lists, before any that holds it could be picked in its place.
	let (Name::Part(whole) | Name::Whole(whole)) = query;
	if skipped.contains(whole) {
		return Err(crate::vanished(&[whole], &crate::hidden_cpu_features()?));
	}
	let job = match find(&found, query, &dir) {
		Ok(job) => job,
		Err(error) => {
			let runnable = found
				.jobs()
				.into_iter()
				.filter_map(|job| job.expect)
				.collect::<Vec<_>>();
			let Some(vanished) = partial_vanished(runnable.iter().map(String::as_str), &skipped, query) else {
				return Err(error);
			};
			return Err(crate::vanished(&vanished, &crate::hidden_cpu_features()?));
		}
	};
	let name = job.expect.clone().expect("a picked job names its benchmark");
	let exe = PathBuf::from(job.command.get_program());
	let elf = Elf::load(&exe)?;
	let work = crate::work(&dir)?;
	let run = work.job("0");
	eprintln!("swole: profiling {name} by line and instruction");
	let (found, costs, detail) = profile(&job, &run)?;
	let threaded = found.threaded;
	let benchmark = Benchmark {
		costs,
		name: found.name,
		functions: found.functions,
		callers: found.callers,
		stacks: found.stacks,
		detail,
	};
	work.remove()?;
	let side = Side {
		tree: Tree::find(&dir, build.args, prepared)?,
		benchmark,
		threaded,
		object: crate::profile::object(exe.to_str().ok_or("an executable's path is not UTF-8")?),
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
	Ok((name, side, exe))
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
	fn find(dir: &Path, cargo: &[String], prepared: bool) -> Result<Self, String> {
		let workspace = cargo::workspace_root(dir, cargo)?
			.canonicalize()
			.map_err(|e| format!("cannot resolve the workspace's root: {e}"))?;
		// Pair lines relative to the two directories the caller chose. A prepared copy
		// may have no Git root or be nested in an unrelated repository.
		let repo = if prepared {
			dir.to_owned()
		} else {
			Self::repository(&workspace)
		};
		Ok(Self {
			workspace,
			repo,
			registry: cargo::registry(dir),
		})
	}

	fn repository(workspace: &Path) -> PathBuf {
		// The repository holds the workspace, which may be a directory of it; outside one, the
		// workspace is it.
		Command::new("git")
			.args(["rev-parse", "--show-toplevel"])
			.current_dir(workspace)
			.capture()
			.ok()
			.filter(|out| out.status.success())
			.and_then(|out| {
				PathBuf::from(String::from_utf8_lossy(&out.stdout).trim())
					.canonicalize()
					.ok()
			})
			.filter(|repo| workspace.starts_with(repo))
			.unwrap_or_else(|| workspace.to_owned())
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

/// The ELF's text and data symbols, keyed by address. Used by disassembly unit tests.
#[cfg(all(test, swole_sim))]
type Names = BTreeMap<u64, (u64, Rc<str>)>;

/// Where executable section bytes come from: on-demand verified reads from an open descriptor, or
/// in-memory buffers for unit tests.
enum CodeSource {
	File {
		file: Rc<PagedFile>,
		/// Each executable section's `(file_offset, file_size)` keyed by virtual address.
		sections: BTreeMap<u64, (u64, u64)>,
	},
	#[cfg(test)]
	Memory(BTreeMap<u64, Vec<u8>>),
}

#[cfg(test)]
impl Default for CodeSource {
	fn default() -> Self {
		Self::Memory(BTreeMap::new())
	}
}

/// Keep an open descriptor to the executable with its symbol index: an atomic unlink+rename build
/// cannot replace our inode before the diff runs, while in-place truncation or modification fails
/// loudly on verified reads.
#[cfg_attr(test, derive(Default))]
struct Elf {
	/// Each sized function symbol's address and size, by address.
	symbols: Vec<(u64, u64)>,
	index: crate::sampling::SymbolIndex,
	table: Rc<disasm::Table>,
	/// The report measures `.text`, but a hot function can live in any executable section.
	text_size: u64,
	code: CodeSource,
}

impl Elf {
	#[cfg(all(test, swole_sim))]
	fn from_memory(sections: impl IntoIterator<Item = (u64, Vec<u8>)>) -> Self {
		Self {
			code: CodeSource::Memory(sections.into_iter().collect()),
			..Self::default()
		}
	}

	fn load(path: &Path) -> Result<Self, String> {
		let file = PagedFile::open(path)?;
		Self::from_paged(file)
	}

	fn from_paged(file: Rc<PagedFile>) -> Result<Self, String> {
		use object::{Object as _, ObjectSection as _, ObjectSymbol as _};
		let path = file.path().to_owned();
		let cache = file.read_cache();
		let parsed = object::File::parse(&cache).map_err(|e| {
			file.verify()
				.err()
				.unwrap_or_else(|| format!("{} is not an executable: {e}", path.display()))
		})?;
		if parsed.format() != object::BinaryFormat::Elf || parsed.architecture() != disasm::ARCHITECTURE.0 {
			return Err(format!(
				"{} is not an {} ELF file",
				path.display(),
				disasm::ARCHITECTURE.1
			));
		}
		let text_size = parsed
			.section_by_name(".text")
			.ok_or_else(|| format!("{} has no .text", path.display()))?
			.size();
		let mut symbols: Vec<_> = parsed
			.symbols()
			.filter(|symbol| symbol.kind() == object::SymbolKind::Text && symbol.size() > 0)
			.map(|symbol| (symbol.address(), symbol.size()))
			.collect();
		symbols.sort_unstable();
		let index = crate::sampling::symbol_index(&symbols);
		let (table, sections) = build_disasm_table(&parsed, &path)?;
		file.verify()?;
		Ok(Self {
			symbols,
			index,
			table: Rc::new(table),
			text_size,
			code: CodeSource::File { file, sections },
		})
	}

	fn from_object(object: &crate::sampling::Object) -> Result<Self, String> {
		let file = object.file();
		let path = file.path();
		if object.architecture() != disasm::ARCHITECTURE.0 {
			return Err(format!(
				"{} is not an {} ELF file",
				path.display(),
				disasm::ARCHITECTURE.1
			));
		}
		let text_size = object
			.text_size()
			.ok_or_else(|| format!("{} has no .text", path.display()))?;
		let table = table_from_object(object)?;
		file.verify()?;
		Ok(Self {
			symbols: Vec::new(),
			index: crate::sampling::SymbolIndex::default(),
			table: Rc::new(table),
			text_size,
			code: CodeSource::File {
				file,
				sections: object.executable_sections().clone(),
			},
		})
	}

	fn decode(&self, start: u64, size: u64) -> Result<Vec<Insn>, String> {
		if size == 0 {
			return Err(format!("no code for a {size}-byte function at {start:#x}"));
		}
		let owned;
		let bytes: &[u8] = match &self.code {
			CodeSource::File { file, sections } => {
				let (&section_addr, &(file_offset, section_size)) = sections
					.range(..=start)
					.next_back()
					.ok_or_else(|| format!("no code for a {size}-byte function at {start:#x}"))?;
				let rel = start - section_addr;
				let end = rel
					.checked_add(size)
					.ok_or_else(|| format!("no code for a {size}-byte function at {start:#x}"))?;
				if end > section_size {
					return Err(format!("no code for a {size}-byte function at {start:#x}"));
				}
				let len =
					usize::try_from(size).map_err(|_| format!("no code for a {size}-byte function at {start:#x}"))?;
				let read_off = file_offset
					.checked_add(rel)
					.ok_or_else(|| format!("no code for a {size}-byte function at {start:#x}"))?;
				owned = file.read_verified(read_off, len)?;
				&owned
			}
			#[cfg(test)]
			CodeSource::Memory(code) => {
				use object::read::ReadRef as _;
				code.range(..=start)
					.next_back()
					.and_then(|(&address, bytes)| bytes.as_slice().read_bytes_at(start - address, size).ok())
					.filter(|bytes| !bytes.is_empty())
					.ok_or_else(|| format!("no code for a {size}-byte function at {start:#x}"))?
			}
		};
		disasm::decode_with_table(bytes, start, &self.table)
	}

	/// The instructions of one profiled function.
	fn disassemble(&self, spot: &Spot) -> Result<Vec<Insn>, String> {
		let (start, size) = spot.symbol.expect("only a function with a symbol is disassembled");
		let insns = self.decode(start, size)?;
		// Every instruction the profile costs is one the disassembly has, or one of them was misread.
		let ran: u64 = insns
			.iter()
			.filter_map(|insn| spot.instrs.get(&insn.address))
			.map(|instr| instr.costs.ir())
			.sum();
		if ran != spot.costs.ir() {
			return Err(format!(
				"the profile of {} ran {} instructions but only {ran} match the disassembly",
				spot.name(),
				spot.costs.ir()
			));
		}
		Ok(insns)
	}

	/// The symbol whose bytes hold `address`: its address and size.
	fn symbol(&self, address: u64) -> Option<(u64, u64)> {
		if self.index.is_empty() && !self.symbols.is_empty() {
			let index = crate::sampling::symbol_index(&self.symbols);
			return crate::sampling::symbol(&self.symbols, &index, address).map(|&(start, size)| (start, size));
		}
		crate::sampling::symbol(&self.symbols, &self.index, address).map(|&(start, size)| (start, size))
	}
}

/// Imported GOT slot or PLT entry: `(address, name_offset, name_len, is_plt)`.
pub(crate) type ImportEntry = (u64, u32, u32, bool);

/// Executable section file ranges keyed by virtual address: `vaddr -> (file_offset, file_size)`.
pub(crate) type CodeSections = BTreeMap<u64, (u64, u64)>;

/// Collects imported GOT slot and PLT entry overrides from `parsed` without copying `.text`,
/// returning `(address, name_offset, name_len, is_plt)` sorted by address.
pub(crate) fn collect_imports<'data, R: object::ReadRef<'data>>(
	parsed: &object::File<'data, R>,
	path: &Path,
	strings: &mut String,
	symbol_map: &[(u64, u64, u32, u32)],
) -> Result<(Vec<ImportEntry>, CodeSections), String> {
	use object::{Object as _, ObjectSection as _, ObjectSymbol as _, ObjectSymbolTable as _};
	let mut overrides: BTreeMap<u64, (u32, u32, bool)> = BTreeMap::new();
	// Imported functions have no definition here. A call can read the relocated GOT slot
	// directly, or branch to a PLT stub that jumps through it.
	if let (Some(table), Some(relocations)) = (parsed.dynamic_symbol_table(), parsed.dynamic_relocations()) {
		for (slot, relocation) in relocations {
			if let object::RelocationFlags::Elf { r_type } = relocation.flags()
				&& disasm::import_slot(r_type)
				&& let object::RelocationTarget::Symbol(index) = relocation.target()
				&& let Ok(symbol) = table.symbol_by_index(index)
				&& let Ok(name) = symbol.name()
				&& let (Ok(off), Ok(len)) = (u32::try_from(strings.len()), u32::try_from(name.len()))
			{
				strings.push_str(name);
				overrides.insert(slot, (off, len, false));
			}
		}
	}
	let mut sections = BTreeMap::new();
	for section in parsed.sections().filter(|s| s.kind() == object::SectionKind::Text) {
		if let Some((offset, size)) = section.file_range() {
			sections.insert(section.address(), (offset, size));
		}
		if matches!(section.name(), Ok(".plt" | ".plt.sec" | ".plt.got" | ".iplt")) {
			let bytes = section.data().map_err(|e| {
				format!(
					"cannot read code at {:#x} of {}: {e}",
					section.address(),
					path.display()
				)
			})?;
			for (entry, slot) in disasm::plt_entries(bytes, section.address()) {
				let target = overrides.get(&slot).map(|&(off, len, _)| (off, len)).or_else(|| {
					let idx = symbol_map.binary_search_by_key(&slot, |&(addr, ..)| addr).ok()?;
					let (_, _, off, len) = symbol_map[idx];
					Some((off, len))
				});
				if let Some((off, len)) = target {
					overrides.insert(entry, (off, len, true));
				}
			}
		}
	}
	let imports = overrides
		.into_iter()
		.map(|(addr, (off, len, plt))| (addr, off, len, plt))
		.collect();
	Ok((imports, sections))
}

fn merge_table(
	strings: Rc<str>,
	symbol_map: &[(u64, u64, u32, u32)],
	imports: &[(u64, u32, u32, bool)],
) -> disasm::Table {
	let mut entries = Vec::with_capacity(symbol_map.len() + imports.len());
	let (mut i, mut j) = (0, 0);
	let push_span = |entries: &mut Vec<disasm::Entry>, start: u64, size: u64, off: u32, len: u32, plt: bool| {
		let kind = if plt {
			disasm::NameKind::RawPlt
		} else {
			disasm::NameKind::Raw
		};
		if let Some(name) = disasm::NameSpan::from_parts(off, len, kind) {
			entries.push(disasm::Entry { start, size, name });
		}
	};
	while i < symbol_map.len() && j < imports.len() {
		let (sa, ss, so, sl) = symbol_map[i];
		let (ia, io, il, ip) = imports[j];
		match sa.cmp(&ia) {
			std::cmp::Ordering::Less => {
				push_span(&mut entries, sa, ss, so, sl, false);
				i += 1;
			}
			std::cmp::Ordering::Greater => {
				push_span(&mut entries, ia, 0, io, il, ip);
				j += 1;
			}
			std::cmp::Ordering::Equal => {
				push_span(&mut entries, ia, 0, io, il, ip);
				while i < symbol_map.len() && symbol_map[i].0 == ia {
					i += 1;
				}
				j += 1;
			}
		}
	}
	while i < symbol_map.len() {
		let (sa, ss, so, sl) = symbol_map[i];
		push_span(&mut entries, sa, ss, so, sl, false);
		i += 1;
	}
	while j < imports.len() {
		let (ia, io, il, ip) = imports[j];
		push_span(&mut entries, ia, 0, io, il, ip);
		j += 1;
	}
	disasm::Table::from_raw(strings, entries)
}

fn build_disasm_table<'data, R: object::ReadRef<'data>>(
	parsed: &object::File<'data, R>,
	path: &Path,
) -> Result<(disasm::Table, CodeSections), String> {
	use object::Object as _;
	let raw_map = parsed.symbol_map();
	let mut strings = String::new();
	let mut symbol_map = Vec::with_capacity(raw_map.symbols().len());
	for s in raw_map.symbols() {
		let name = s.name();
		if let (Ok(off), Ok(len)) = (u32::try_from(strings.len()), u32::try_from(name.len())) {
			strings.push_str(name);
			symbol_map.push((s.address(), s.size(), off, len));
		}
	}
	let (imports, sections) = collect_imports(parsed, path, &mut strings, &symbol_map)?;
	Ok((merge_table(Rc::from(strings), &symbol_map, &imports), sections))
}

fn table_from_object(object: &crate::sampling::Object) -> Result<disasm::Table, String> {
	Ok(merge_table(object.strings(), object.symbol_map(), object.imports()))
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

/// One hot symbol and, for a matched pair, its counterpart in the base.
#[derive(Clone)]
struct Assembly<'a> {
	spot: &'a Spot<'a>,
	insns: Vec<Insn>,
	before: Option<(&'a Spot<'a>, Vec<Insn>)>,
	/// The base ran the function, but none of its copies matched this symbol.
	unpaired: bool,
}

/// Resolve copies, rank rows and validate the disassembly before writing either format.
fn show(name: &str, base: Option<&Side>, head: &Side, base_dir: Option<&str>, json: bool) -> Result<(), String> {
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
	let rows = functions(base_spots.as_deref().unwrap_or_default(), &spots, &pairs);
	let lines = source(base, head);
	let mut assembly = Vec::new();
	for spot in spots.iter().filter(|spot| spot.symbol.is_some()).take(DISASSEMBLED) {
		let after = head.elf.disassemble(spot)?;
		let pair = base_spots.as_ref().and_then(|base_spots| {
			let copy = pairs.get(&(spot.function, spot.copy))?;
			base_spots
				.iter()
				.find(|other| other.function == spot.function && other.copy == *copy && other.symbol.is_some())
		});
		let before = match (base, pair) {
			(Some(base), Some(before)) => Some((before, base.elf.disassemble(before)?)),
			_ => None,
		};
		let unpaired = before.is_none() && base_spots.iter().flatten().any(|other| other.function == spot.function);
		assembly.push(Assembly {
			spot,
			insns: after,
			before,
			unpaired,
		});
	}
	if json {
		let document = json::document(name, base, head, &rows, &lines, &assembly, base_dir);
		return crate::print_json(&document);
	}
	let mut out = String::new();
	let (cycles, instructions) = (head.benchmark.costs.cycles(), head.benchmark.costs.ir());
	let _ = writeln!(
		out,
		"{name}: {} cycles, {} instructions, simulated by one run under SwoleSim\n",
		moved(base.map(|base| base.benchmark.costs.cycles()), cycles),
		moved(base.map(|base| base.benchmark.costs.ir()), instructions)
	);
	let sides = std::iter::once(head).chain(base);
	if let Some(folder) = base_dir {
		let _ = writeln!(out, "Base: {folder} → working tree\n");
	}
	if sides.clone().any(|side| side.threaded) {
		let _ = write!(
			out,
			"Another thread ran beside the benchmark, whose work SwoleSim counts too: these costs can move between runs.\n\n",
		);
	}
	function_table(&mut out, base, head, &rows);
	if base.is_some() {
		out.push_str("\nLines compare by number, so lines the change moved read as changed.\n");
	}
	source_table(&mut out, &lines, base.is_some());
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
	if assembly.is_empty() {
		out.push_str("\nNo hot function is in the benchmark's own executable, so there is no code to disassemble.\n");
	}
	for Assembly {
		spot,
		insns,
		before,
		unpaired,
	} in assembly
	{
		match (base, before) {
			(Some(base), Some((other, was))) => diff(&mut out, (base, other, was), (head, spot, insns)),
			(Some(_), None) => listing(
				&mut out,
				head,
				spot,
				insns,
				if unpaired {
					", no counterpart in the base"
				} else {
					", new"
				},
			),
			(None, _) => listing(&mut out, head, spot, insns, ""),
		}
	}
	crate::write_stdout(&out)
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
		let tried = |side: &Side, spots: &[&'a Spot<'a>]| -> Result<Vec<(usize, Vec<Insn>)>, String> {
			let mut tried = Vec::new();
			for spot in spots.iter().filter(|spot| spot.symbol.is_some()).take(COPIES) {
				let insns = side.elf.disassemble(spot)?;
				tried.push((spot.copy, if insns.len() > DIFFED { Vec::new() } else { insns }));
			}
			Ok(tried)
		};
		let (was, is) = (tried(base, &was)?, tried(head, &is)?);
		let was_slices: Vec<&[Insn]> = was.iter().map(|(_, insns)| insns.as_slice()).collect();
		let is_slices: Vec<&[Insn]> = is.iter().map(|(_, insns)| insns.as_slice()).collect();
		let scores = pair_scores(&was_slices, &is_slices, RESEMBLANCE);
		for (b, h) in mutual(&scores) {
			pairs.insert((function, is[h].0), was[b].0);
		}
	}
	Ok(pairs)
}

#[derive(Clone)]
struct Row<'a> {
	label: String,
	was: Option<&'a Spot<'a>>,
	is: Option<&'a Spot<'a>>,
	/// What a side with no value says: none, `gone`, `new`, or `unpaired`.
	missing: &'static str,
}

/// Ranks the hottest functions, by self cost, with each one's code size. A copy with no
/// counterpart on the other side is a row of its own, marked as unpaired when the other side still
/// runs the function, and as new or gone only when it does not.
fn functions<'a>(base_spots: &'a [Spot<'a>], spots: &'a [Spot<'a>], pairs: &Pairs) -> Vec<Row<'a>> {
	let mut by_function: BTreeMap<&Function, (Vec<&Spot>, Vec<&Spot>)> = BTreeMap::new();
	for spot in base_spots {
		by_function.entry(spot.function).or_default().0.push(spot);
	}
	for spot in spots {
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
	rows
}

fn function_table(out: &mut String, base: Option<&Side>, head: &Side, rows: &[Row]) {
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
	let text = |side: &Side| side.elf.text_size;
	let _ = writeln!(
		out,
		"\nWhole executable `.text`: {} bytes.",
		moved(base.map(text), text(head))
	);
}

#[derive(Clone)]
struct Source {
	file: String,
	line: u64,
	text: String,
	base: Option<Costs>,
	head: Costs,
}

/// The source lines whose cost is greatest, or that moved most from the base.
fn source(base: Option<&Side>, head: &Side) -> Vec<Source> {
	let mut cache = BTreeMap::new();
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
	keys.into_iter()
		.map(|key| {
			let (file, line) = key;
			// Where the line is, and what is there.
			let found = match now.get(key) {
				Some(found) => Some((head, found)),
				None => base.zip(was.as_ref().and_then(|was| was.get(key))),
			};
			let text = found.map_or(String::new(), |(side, found)| {
				side.tree.source(&mut cache, found.file, *line)
			});
			let of = |lines: &Lines| lines.get(key).map_or_else(Costs::default, |line| line.costs);
			Source {
				file: file.clone(),
				line: *line,
				text,
				base: was.as_ref().map(of),
				head: of(&now),
			}
		})
		.collect()
}

fn source_table(out: &mut String, lines: &[Source], comparing: bool) {
	if lines.is_empty() {
		out.push_str("\nNo source line's cost moved.\n");
		return;
	}
	let _ = writeln!(
		out,
		"\n{}:\n\n| line | source | cycles | instructions |\n|---|---|---:|---:|",
		if comparing {
			"Source lines whose cost moved most"
		} else {
			"Hottest source lines"
		}
	);
	for Source {
		file,
		line,
		text,
		base,
		head,
	} in lines
	{
		let show = |pick: fn(&Costs) -> u64| moved(base.as_ref().map(pick), pick(head));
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

/// One instruction, its listing, and what a diff compares independently of that listing.
#[derive(Clone)]
struct Insn {
	address: u64,
	text: String,
	branch_target: Option<u64>,
	normal: Normal,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Normal {
	instruction: disasm::Code,
	symbol: Option<(Rc<str>, u64)>,
}

/// The instruction a branch within the function lands on, by its index in `insns`.
fn landing(insns: &[Insn], i: usize) -> Option<usize> {
	let address = insns[i].branch_target?;
	insns.binary_search_by_key(&address, |insn| insn.address).ok()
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

/// The hottest executed or sampled instructions, in address order.
fn hottest(insns: &[Insn], weight: impl Fn(u64) -> Option<u64>) -> Vec<usize> {
	let mut ranked: Vec<_> = insns
		.iter()
		.enumerate()
		.filter_map(|(i, insn)| Some((i, weight(insn.address)?)))
		.collect();
	if ranked.len() > LISTED {
		ranked.sort_by_key(|&(_, weight)| std::cmp::Reverse(weight));
		ranked.truncate(LISTED);
		ranked.sort_unstable();
	}
	ranked.into_iter().map(|(i, _)| i).collect()
}

fn executed(spot: &Spot, insns: &[Insn]) -> Vec<usize> {
	hottest(insns, |at| spot.instrs.get(&at).map(|instr| instr.costs.cycles()))
}

/// `spot`'s executed instructions with the cycles each cost, address order, the hottest
/// [`LISTED`] when more ran, and where in the source each is.
fn listing(out: &mut String, side: &Side, spot: &Spot, insns: Vec<Insn>, note: &str) {
	let size = spot.symbol.map_or(0, |(_, size)| size);
	let _ = writeln!(out, "\n{} ({} code bytes{note}):\n\n```", spot.name(), group(size),);
	let keep = executed(spot, &insns);
	let _ = writeln!(
		out,
		"{:>8} {:>10} {:>10}  instruction  (source)",
		"address", "executed", "cycles"
	);
	let mut skipped = 0;
	for (i, insn) in insns.iter().enumerate() {
		let Some(instr) = spot
			.instrs
			.get(&insn.address)
			.filter(|_| keep.binary_search(&i).is_ok())
		else {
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

/// What one step of turning one disassembly into another does.
#[derive(Debug, PartialEq)]
enum Step {
	Same(usize, usize),
	/// A pair of equal instructions that are branches to code the alignment does not pair.
	Retargeted(usize, usize),
	Del(usize),
	Add(usize),
}

/// Keep the alignment bounded, and distinguish an oversized diff from identical code.
fn edits(before: &[Insn], after: &[Insn]) -> Option<Vec<Step>> {
	if before.len() > DIFFED || after.len() > DIFFED {
		return None;
	}
	Some(settle(lcs(before, after), before, after))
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
	let Some(steps) = edits(&before, &after) else {
		let _ = writeln!(out, "Too many instructions to diff: more than {DIFFED} on a side.");
		return;
	};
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
	fn finds_the_symbol_holding_an_address() {
		let elf = Elf {
			symbols: vec![(0x100, 0x20), (0x120, 0x10), (0x200, 0x8)],
			..Elf::default()
		};
		assert_eq!(elf.symbol(0x100), Some((0x100, 0x20)));
		assert_eq!(elf.symbol(0x12f), Some((0x120, 0x10)));
		// Past the last byte of `b`, and before every symbol.
		assert_eq!(elf.symbol(0x130), None);
		assert_eq!(elf.symbol(0xff), None);
	}

	#[test]
	fn partial_inspect_uses_vanished_diagnostics_only_without_a_runnable_match() {
		let skipped = BTreeSet::from(["crate::sum".to_owned()]);
		assert_eq!(
			partial_vanished(["crate::sum"].into_iter(), &skipped, Name::Part("sum")),
			None
		);
		assert_eq!(
			partial_vanished([].into_iter(), &skipped, Name::Part("sum")),
			Some(vec!["crate::sum"])
		);
	}

	#[test]
	fn takes_a_benchmark_and_a_base() {
		let args = |list: &[&str]| strings(list);
		let given = args(&["a::b", "main", "--", "-p", "x"]);
		let parsed = arguments(&given).unwrap();
		assert!(!parsed.options.json);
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
			&["--native", "--json", "a::b", "--", "-p", "x"][..],
			&["a::b", "--json", "--native", "--", "-p", "x"],
		] {
			let given = args(given);
			let parsed = arguments(&given).unwrap();
			assert!(parsed.options.json);
			assert_eq!(
				(parsed.query.as_str(), parsed.base, parsed.native),
				("a::b", None, true)
			);
			assert_eq!(parsed.options.cargo, ["-p", "x"]);
		}
		// Selectors go anywhere among them, and their values are neither name nor base.
		for given in [
			&["-p", "x", "a::b", "main", "--", "--locked"][..],
			&["a::b", "-p", "x", "main", "--", "--locked"],
			&["a::b", "main", "-p", "x", "--", "--locked"],
		] {
			let given = args(given);
			let parsed = arguments(&given).unwrap();
			assert_eq!(
				(parsed.query.as_str(), parsed.base),
				("a::b", Some("main")),
				"{given:?}"
			);
			assert_eq!(parsed.options.cargo, ["-p", "x", "--locked"], "{given:?}");
		}
		assert!(arguments(&args(&["-p", "x"])).is_err());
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
		use crate::profile::Hot;
		let function = Function {
			name: "fold".to_owned(),
			object: "bench".to_owned(),
		};
		let ir = Costs::instructions;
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
			elf: Elf {
				symbols: vec![(0x100, 0x20), (0x200, 0x20)],
				..Elf::default()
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

		#[cfg(swole_sim)]
		{
			// A nop, a return, and a jump over the next instruction or to it.
			#[cfg(target_arch = "x86_64")]
			const CODE: [&[u8]; 4] = [&[0x90], &[0xc3], &[0xeb, 1], &[0xeb, 0]];
			#[cfg(target_arch = "aarch64")]
			const CODE: [&[u8]; 4] = [
				&0xd503_201f_u32.to_le_bytes(),
				&0xd65f_03c0_u32.to_le_bytes(),
				&0x1400_0002_u32.to_le_bytes(),
				&0x1400_0001_u32.to_le_bytes(),
			];
			let [nop, ret, over, next] = CODE;
			let row = Row {
				label: "fold".into(),
				was: Some(&spots[1]),
				is: Some(&spots[0]),
				missing: "",
			};
			let line = Source {
				file: "a.rs".into(),
				line: 1,
				text: "fold()".into(),
				base: Some(ir(5)),
				head: ir(9),
			};
			let code = Assembly {
				spot: &spots[0],
				insns: disasm::decode(nop, 0x204, &Rc::default()).unwrap(),
				before: Some((&spots[1], disasm::decode(ret, 0x100, &Rc::default()).unwrap())),
				unpaired: false,
			};
			let doc = json::document(
				"b",
				Some(&side),
				&side,
				std::slice::from_ref(&row),
				std::slice::from_ref(&line),
				std::slice::from_ref(&code),
				Some("base"),
			);
			crate::schema::assert_contract(&doc, "inspect-sim", include_str!("schema/inspect-sim.json"));
			let standalone = json::document(
				"standalone",
				None,
				&side,
				&[Row {
					was: None,
					..row.clone()
				}],
				&[Source {
					base: None,
					..line.clone()
				}],
				&[Assembly {
					spot: &spots[0],
					insns: code.insns.clone(),
					before: None,
					unpaired: false,
				}],
				None,
			);
			crate::schema::assert_contract(
				&standalone,
				"inspect-sim-single",
				include_str!("schema/inspect-sim-single.json"),
			);
			for (name, base, unpaired, before) in [
				("new", Some(&side), false, false),
				("unpaired", Some(&side), true, false),
				("too_large", Some(&side), false, true),
			] {
				let assembly = Assembly {
					spot: &spots[0],
					insns: if before {
						vec![code.insns[0].clone(); DIFFED + 1]
					} else {
						code.insns.clone()
					},
					before: before.then(|| (&spots[1], vec![code.insns[0].clone(); DIFFED + 1])),
					unpaired,
				};
				let document = json::document(
					name,
					base,
					&side,
					std::slice::from_ref(&row),
					std::slice::from_ref(&line),
					&[assembly],
					Some("base"),
				);
				let schema = match name {
					"too_large" => include_str!("schema/inspect-sim-too-large.json"),
					_ => include_str!("schema/inspect-sim-new.json"),
				};
				crate::schema::assert_contract(&document, &format!("inspect-sim-{name}"), schema);
				assert_eq!(document["disassembly"][0]["kind"], name);
			}
			let before = disasm::decode(&[over, nop, ret].concat(), 0x100, &Rc::default()).unwrap();
			let after = disasm::decode(&[next, nop, ret].concat(), 0x100, &Rc::default()).unwrap();
			let retargeted = json::document(
				"retargeted",
				Some(&side),
				&side,
				std::slice::from_ref(&row),
				std::slice::from_ref(&line),
				&[Assembly {
					spot: &spots[0],
					insns: after,
					before: Some((&spots[1], before)),
					unpaired: false,
				}],
				Some("base"),
			);
			crate::schema::assert_contract(
				&retargeted,
				"inspect-sim-retargeted",
				include_str!("schema/inspect-sim-retargeted.json"),
			);
		}
	}

	#[test]
	fn keeps_the_instructions_of_a_symbol_nested_in_another_with_the_inner_one() {
		use crate::profile::Hot;
		let function = Function {
			name: "f".to_owned(),
			object: "bench".to_owned(),
		};
		let ir = Costs::instructions;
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
			elf: Elf {
				symbols: vec![(0x100, 0x40), (0x120, 0x10)],
				..Elf::default()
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
		let ir = Costs::instructions(1);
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
			elf: Elf::default(),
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

	#[cfg(swole_sim)]
	#[test]
	fn elf_demangles_lazily_and_fails_loudly_on_truncation() {
		let dir = cargo::Scratch::create().unwrap();
		let copy = dir.0.join("self-bin");
		std::fs::copy(std::env::current_exe().unwrap(), &copy).unwrap();
		let elf = Elf::load(&copy).unwrap();
		// No symbols are demangled up front when loading the executable.
		assert!(elf.table.entry_count() > 100);
		assert_eq!(elf.table.demangled_count(), 0);
		// Decoding one small function demangles only the symbols it references.
		let &(start, size) = elf
			.symbols
			.iter()
			.find(|&&(_, size)| (8..=256).contains(&size))
			.unwrap();
		let insns = elf.decode(start, size).unwrap();
		assert!(!insns.is_empty());
		assert!(
			elf.table.demangled_count() < elf.table.entry_count() / 10,
			"demangled {} of {} entries for one function",
			elf.table.demangled_count(),
			elf.table.entry_count()
		);
		// Truncating the mapped binary in place fails loudly on subsequent decode without SIGBUS.
		std::fs::OpenOptions::new()
			.write(true)
			.open(&copy)
			.unwrap()
			.set_len(64)
			.unwrap();
		let err = elf.decode(start, size).err().unwrap();
		assert!(err.contains("truncated") || err.contains("changed"), "{err}");
	}

	#[cfg(swole_sim)]
	#[test]
	fn merge_table_import_overrides_all_duplicate_symbols_at_same_address() {
		let strings: Rc<str> = Rc::from("dup_one_dup_two_imp_plt");
		let symbol_map = [
			(0x1000, 16, 0, 7), // dup_one
			(0x1000, 32, 8, 7), // dup_two at the same address
			(0x2000, 16, 0, 7), // unrelated later symbol
		];
		let imports = [(0x1000, 16, 7, true)]; // imp_plt@plt
		let table = merge_table(strings, &symbol_map, &imports);
		assert_eq!(table.entry_count(), 2);
		assert_eq!(
			table.lookup(0x1000).map(|(addr, name)| (addr, name.to_string())),
			Some((0x1000, "imp_plt@plt".to_owned()))
		);
		assert_eq!(
			table.lookup(0x2000).map(|(addr, name)| (addr, name.to_string())),
			Some((0x2000, "dup_one".to_owned()))
		);
	}
}
