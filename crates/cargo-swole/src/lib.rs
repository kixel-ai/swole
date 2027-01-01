//! Run Rust benchmarks with `swole` or `cargo swole`. Both commands use the same benchmark
//! targets for simulated counts and native timing.
//!
//! ```sh
//! cargo install --locked cargo-swole
//! cargo add --dev swole
//! ```
//!
//! Add a benchmark using the [`swole` harness guide](https://docs.rs/swole/), then run
//! these commands from your Cargo workspace. Replace `checksum` with a unique part of a
//! name from `swole list`.
//!
//! ```sh
//! swole doctor            # Check host capabilities and permissions
//! swole list              # List cases without measuring them
//! swole sim               # Count instructions and estimate cycles under SwoleSim
//! swole bench             # Measure wall-clock time and available hardware counters
//! swole inspect checksum  # Find hot functions, source lines, and instructions
//! ```
//!
//! Pass a Git revision to compare your working tree with a base commit. For example,
//! `swole sim main` shows count changes and `swole bench main` pairs timing samples.
//! `sim` and `inspect` require x86_64 Linux.
//! `bench` runs on Linux, macOS, and Windows.
//!
//! See the [README](https://github.com/kixel-ai/swole/blob/main/README.md) for a complete
//! example and sample output, or run `swole --help` for all commands and
//! `swole <command> --help` for one's options.

#![cfg(swole_supported)]

mod args;
mod attribution;
#[cfg_attr(
	not(target_os = "linux"),
	allow(dead_code, reason = "elsewhere it does not sample for inspect --native")
)]
mod bench;
mod cargo;
mod check;
mod compare;
#[cfg(target_os = "linux")]
mod cores;
mod diagnose;
mod doctor;
#[cfg_attr(
	not(all(target_os = "linux", target_arch = "x86_64")),
	allow(dead_code, reason = "only SwoleSim, on x86-64 Linux, counts sim")
)]
mod profile;
/// No host but Linux holds the bench lock or pins a CPU.
#[cfg(not(target_os = "linux"))]
mod cores {
	pub enum Reservation {}

	impl Reservation {
		pub fn cpu(&self) -> usize {
			match *self {}
		}

		pub fn cpus(&self) -> &[usize] {
			match *self {}
		}

		pub fn governor(&self) -> &str {
			match *self {}
		}

		pub fn describe(&self) -> String {
			match *self {}
		}
	}

	pub fn reserve(_: Option<&crate::perf::Pmu>) -> Result<Option<Reservation>, String> {
		Ok(None)
	}
}
#[cfg_attr(
	not(all(target_os = "linux", target_arch = "x86_64")),
	allow(dead_code, reason = "only SwoleSim, on x86-64 Linux, counts sim")
)]
mod fingerprint;
mod heap;
mod hot;
#[cfg_attr(
	not(all(target_os = "linux", target_arch = "x86_64")),
	allow(dead_code, reason = "only SwoleSim, on x86-64 Linux, counts sim")
)]
mod inputs;
mod inspect;
mod lifecycle;
#[cfg(target_os = "linux")]
mod mapped_libc;
#[cfg(unix)]
mod mbx;
mod metrics;
#[cfg_attr(
	not(target_os = "linux"),
	allow(dead_code, reason = "elsewhere it only says the host has no perf counters")
)]
mod perf;
mod preload;
mod protocol;
#[cfg_attr(
	not(all(target_os = "linux", target_arch = "x86_64")),
	allow(dead_code, reason = "only SwoleSim, on x86-64 Linux, counts sim")
)]
mod recorded;
#[cfg_attr(not(target_os = "linux"), allow(dead_code, reason = "elsewhere nothing samples"))]
mod sampling;
#[cfg(test)]
mod schema;
#[cfg_attr(
	not(all(target_os = "linux", target_arch = "x86_64")),
	allow(dead_code, reason = "only SwoleSim, on x86-64 Linux, counts sim")
)]
mod sites;
#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
mod swolesim;
#[cfg(unix)]
mod test;
mod usage;
#[cfg(windows)]
mod windows;

#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
use std::collections::VecDeque;
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};
#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
use std::sync::Condvar;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Instant;

use fingerprint::{Fingerprint, Native};
#[cfg(unix)]
use lifecycle::Capture as _;

/// Why `sim` cannot run on this host.
#[cfg_attr(
	all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"),
	expect(dead_code, reason = "named only where SwoleSim cannot run")
)]
const SIM_HOST: &str = "swole sim needs x86_64 Linux, where SwoleSim runs: swole bench times benchmarks by wall clock on this host, \
                        paired with <base>'s when given one";

/// Runs swole's command line, as either of its binaries.
#[doc(hidden)]
pub fn main() -> ExitCode {
	#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
	if std::env::args_os().nth(1).as_deref() == Some(OsStr::new(swolesim::GRANTED)) {
		let helper = match perf::helper() {
			Ok(helper) => helper,
			Err(err) => {
				eprintln!("swole: {err}");
				return ExitCode::FAILURE;
			}
		};
		let mut worker = Command::new(helper);
		worker.arg(swolesim::WORKER).env_clear();
		use std::os::unix::process::CommandExt as _;
		let err = worker.exec();
		eprintln!("swole: cannot exec SwoleSim worker: {err}");
		return ExitCode::FAILURE;
	}
	#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
	if std::env::args_os().nth(1).as_deref() == Some(OsStr::new(swolesim::WORKER)) {
		return match swolesim::worker() {
			Ok(()) => ExitCode::SUCCESS,
			Err(err) => {
				eprintln!("swole: {err}");
				ExitCode::FAILURE
			}
		};
	}
	let mut args: Vec<String> = std::env::args().skip(1).collect();
	// Cargo runs `cargo swole <args>` as `cargo-swole swole <args>`.
	if args.first().map(String::as_str) == Some("swole") {
		args.remove(0);
	}
	#[cfg(unix)]
	if matches!(args.first().map(String::as_str), Some(test::GRANTED | test::BATCH)) {
		// Returns only when it could not become the batch, which, like any program swole runs,
		// gets none of the capabilities a wrapper raised.
		let err = perf::drop_ambient()
			.and_then(|()| {
				if args[0] == test::BATCH {
					test::batch(&args[1..])
				} else {
					test::granted(&args[1..])
				}
			})
			.unwrap_err();
		eprintln!("swole: {err}");
		return ExitCode::FAILURE;
	}
	#[cfg(target_os = "linux")]
	if args.first().map(String::as_str) == Some(test::sandbox::PROBE) {
		// As a batch would, with no capability a wrapper raised.
		if let Err(err) = perf::drop_ambient() {
			eprintln!("swole: {err}");
			return ExitCode::FAILURE;
		}
		return test::sandbox::probe_here();
	}
	if args.first().map(String::as_str) == Some(cargo::CAPTURE) {
		return match cargo::capture(&args[1..]) {
			Ok(()) => ExitCode::SUCCESS,
			Err(err) => {
				eprintln!("swole: {err}");
				ExitCode::FAILURE
			}
		};
	}
	match perf::drop_ambient().and_then(|()| lifecycle::run(&args)) {
		Ok(()) => ExitCode::SUCCESS,
		Err(err) => {
			eprintln!("swole: {err}");
			ExitCode::FAILURE
		}
	}
}

/// How a run measures each benchmark.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Mode {
	/// Under SwoleSim.
	Sim,
	/// By wall clock, with basic perf counters on x86_64 and aarch64 Linux with glibc.
	Bench,
}

impl Mode {
	fn parse(name: &str) -> Option<Self> {
		match name {
			"sim" => Some(Self::Sim),
			"bench" => Some(Self::Bench),
			_ => None,
		}
	}

	pub(crate) fn name(self) -> &'static str {
		match self {
			Self::Sim => "sim",
			Self::Bench => "bench",
		}
	}
}

/// What `swole skill` prints: the crate's copy of `skills/swole/SKILL.md`, since Cargo packages no file
/// outside the crate and Windows checkouts write a symlink as its path. `just check` keeps them equal.
const SKILL: &str = include_str!("../SKILL.md");

fn cli(args: &[String]) -> Result<(), String> {
	let (command, rest) = args.split_first().ok_or(usage::SWOLE)?;
	// Every subcommand answers `--help` or `-h` before `--`, which passes the rest to Cargo.
	if rest
		.iter()
		.take_while(|arg| *arg != "--")
		.any(|arg| arg == "-h" || arg == "--help")
	{
		let usage = match command.as_str() {
			"check" => check::USAGE,
			#[cfg(unix)]
			"test" => test::USAGE,
			#[cfg(not(unix))]
			"test" => return Err("swole test needs Unix process groups".to_owned()),
			"doctor" => doctor::USAGE,
			"sim" => usage::SIM,
			"bench" => usage::BENCH,
			"inspect" => usage::INSPECT,
			"list" => usage::LIST,
			"fingerprint" => usage::FINGERPRINT,
			"skill" => usage::SKILL,
			"-h" | "--help" | "help" | "-V" | "--version" => usage::SWOLE,
			_ => return Err(usage::SWOLE.to_owned()),
		};
		write_stdout(&format!("{usage}\n"))?;
		return Ok(());
	}
	if let Some(mode) = Mode::parse(command) {
		#[cfg(not(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu")))]
		match mode {
			Mode::Sim => return Err(SIM_HOST.into()),
			Mode::Bench => {}
		}
		let (base, options) = Options::parse(rest, mode)?;
		return match (mode, base) {
			(Mode::Bench, base) => bench::bench(base, &options),
			(_, Some(base)) => compare::compare(base, &options),
			(_, None) => {
				let counter = Counter::new()?;
				let counts = measure(Path::new("."), &options, &counter, true, true)?;
				recorded::validate_suite(&counts.details)?;
				// Write every benchmark before standalone trims the Markdown to the costliest.
				if let Some(path) = &options.out {
					metrics::File::counts(&counts, &counter)?.write(path)?;
					eprintln!("swole: wrote {}", path.display());
				}
				options.write_report(|| metrics::report(&counts, None, &counter, None))?;
				if !options.json {
					write_stdout(&standalone(counts, options.all_details))?;
				}
				Ok(())
			}
		};
	}
	match command.as_str() {
		"check" => check::check(rest),
		#[cfg(unix)]
		"test" => test::test(rest),
		#[cfg(not(unix))]
		"test" => Err("swole test needs Unix process groups".to_owned()),
		"inspect" => inspect::inspect(rest),
		"doctor" => doctor::doctor(rest),
		"list" => {
			let options = Options::arguments(rest, true)?;
			// Resolved, so Cargo reads its config from the parents swole checks for a runner, and on
			// Windows without the verbatim `\\?\` prefix.
			let dir = Path::new(".")
				.canonicalize()
				.map_err(|e| format!("cannot resolve the working directory: {e}"))?;
			#[cfg(windows)]
			let dir = windows::ordinary(&dir)?;
			let build = options.build_args(&options.cargo, true);
			let listing = cargo::discover(&dir, &build)?;
			if !listing.foreign().is_empty() {
				return Err(cargo::foreign("no benchmark to list", listing.foreign()));
			}
			let names = listing.names(build.benchmarks)?;
			// A listing that finds none fails as a run that measures none does.
			if names.is_empty() {
				return Err("no benchmark to list".to_owned());
			}
			if options.json {
				return print_json(&listing.document(&names));
			}
			use std::io::Write;
			let mut out = std::io::stdout().lock();
			for name in names {
				writeln!(out, "{name}").map_err(|e| format!("cannot write to stdout: {e}"))?;
			}
			Ok(())
		}
		"fingerprint" => {
			let [mode] = rest else {
				return Err(usage::FINGERPRINT.to_owned());
			};
			let mode = Mode::parse(mode).ok_or(usage::FINGERPRINT)?;
			match mode {
				Mode::Sim => {
					let fingerprint = Fingerprint::probe()?;
					write_stdout(&format!("{}\n", fingerprint.label()))?;
					eprint!("{}", fingerprint.describe());
					eprintln!(
						"note: host probe uses the mapped libc of swole's probe; sim fingerprints the benchmark's"
					);
				}
				Mode::Bench => {
					let native = Native::probe()?;
					write_stdout(&format!("{}\n", native.label()))?;
					eprint!("{}", native.describe());
					if cfg!(target_os = "linux") {
						eprintln!(
							"note: host probe uses swole's own libc; bench fingerprints each benchmark's mapped libc"
						);
					}
				}
			}
			Ok(())
		}
		"skill" => {
			if !rest.is_empty() {
				return Err(usage::SKILL.to_owned());
			}
			write_stdout(SKILL)
		}
		"-h" | "--help" | "help" => write_stdout(&format!("{}\n", usage::SWOLE)),
		"-V" | "--version" => write_stdout(&format!("swole {}\n", env!("CARGO_PKG_VERSION"))),
		_ => Err(usage::SWOLE.to_owned()),
	}
}

/// Write a single complete JSON document, reporting a closed pipe like any other I/O error.
fn print_json(document: &serde_json::Value) -> Result<(), String> {
	write_stdout(&format!("{document:#}\n"))
}

fn write_stdout(text: &str) -> Result<(), String> {
	use std::io::Write;
	std::io::stdout()
		.lock()
		.write_all(text.as_bytes())
		.map_err(|e| format!("cannot write to stdout: {e}"))
}

/// What to measure, and how.
#[derive(Clone, Default)]
pub(crate) struct Options {
	/// The only benchmarks to measure, when given.
	benchmarks: Option<Benchmarks>,
	/// Whether a wanted benchmark no benchmark is gets reported rather than failing the run.
	allow_missing: bool,
	out: Option<PathBuf>,
	report: Option<PathBuf>,
	/// Whether to write the report document to stdout instead of the Markdown rendering.
	json: bool,
	/// Whether stdout prints every measure of every benchmark, rather than only what moved.
	all_details: bool,
	/// How many jobs run at once, when given.
	jobs: Option<usize>,
	build: Option<String>,
	programs: Vec<String>,
	cargo: Vec<String>,
}

impl Options {
	/// swole's own flags that take a value, each as `--flag value` or `--flag=value`.
	const VALUED: &[&str] = &[
		"--benchmarks",
		"--filter",
		"--out",
		"--report",
		"--jobs",
		"--build",
		"--program",
	];

	fn build_args<'a>(&'a self, args: &'a [String], fail_harness: bool) -> cargo::Build<'a> {
		cargo::Build {
			args,
			benchmarks: self.benchmarks.as_ref(),
			fail_harness,
		}
	}

	fn writes_report(&self) -> bool {
		self.json || self.report.is_some()
	}

	/// Build the full report only when requested, once even if both destinations need it.
	fn write_report(&self, build: impl FnOnce() -> metrics::Report) -> Result<(), String> {
		if self.writes_report() {
			build().write(self.report.as_deref(), self.json)?;
		}
		Ok(())
	}

	fn arguments(args: &[String], list: bool) -> Result<Self, String> {
		Self::read(args, None, list).map(|(_, options)| options)
	}

	fn parse(args: &[String], mode: Mode) -> Result<(Option<&str>, Self), String> {
		let (base, options) = Self::read(args, Some(mode), false)?;
		let name = mode.name();
		if options.allow_missing && options.benchmarks.is_none() {
			return Err("--allow-missing needs --benchmarks or --filter".to_owned());
		}
		if options.programs.is_empty() && options.build.is_some() {
			return Err("--build builds programs: name them with --program".to_owned());
		}
		if !options.programs.is_empty() && !options.cargo.is_empty() {
			return Err("cargo bench args are for a Cargo workspace's benchmarks, not --program's".to_owned());
		}
		if mode != Mode::Sim && !options.programs.is_empty() {
			return Err(format!(
				"{name} measures a Cargo workspace's benchmarks of swole's harness: --program is sim's"
			));
		}
		if mode == Mode::Bench && options.jobs.is_some() {
			return Err(
				"bench runs one benchmark at a time, so a time is never another's load: --jobs is sim's".to_owned(),
			);
		}
		if base.is_some() && mode != Mode::Bench && options.out.is_some() {
			return Err(format!("{name} <base> writes no metrics.json: --out is for one tree's"));
		}
		if base.is_some() && options.allow_missing {
			return Err(
				"a compare already measures a name only one side has: --allow-missing is for one tree's".to_owned(),
			);
		}
		if mode == Mode::Bench && options.allow_missing {
			return Err("--allow-missing is for standalone sim".to_owned());
		}
		if options.json && options.all_details {
			return Err(
				"--json emits the complete JSON report, so it cannot be combined with --all-details".to_owned(),
			);
		}
		Ok((base, options))
	}

	fn read(args: &[String], mode: Option<Mode>, list: bool) -> Result<(Option<&str>, Self), String> {
		let mut options = Options::default();
		let mut files = Vec::new();
		let mut filters = BTreeSet::new();
		let mut base = None;
		let (command, usage) = match mode {
			Some(Mode::Sim) => ("sim", usage::SIM),
			Some(Mode::Bench) => ("bench", usage::BENCH),
			None => ("list", usage::LIST),
		};
		let mut args = args.iter();
		while let Some(arg) = args.next() {
			let (flag, attached) = args::attached(Self::VALUED, arg);
			let mut value = || args::value(flag, attached, &mut args);
			match flag {
				"--benchmarks" => {
					let path = value()?;
					if path == "-" && files.contains(&"-") {
						return Err("--benchmarks - may be given only once".to_owned());
					}
					files.push(path);
				}
				"--filter" => {
					let pattern = value()?;
					if attached.is_none() && pattern.starts_with('-') {
						return Err("--filter needs a pattern (use --filter=<pattern> for a leading dash)".to_owned());
					}
					filters.insert(cargo::key(pattern));
				}
				"--allow-missing" if !list => options.allow_missing = true,
				"--out" if !list => options.out = Some(PathBuf::from(value()?)),
				"--report" if !list => options.report = Some(PathBuf::from(value()?)),
				"--json" => options.json = true,
				"--all-details" if !list => options.all_details = true,
				"--jobs" if !list => {
					let jobs = value()?;
					options.jobs = Some(
						jobs.parse()
							.ok()
							.filter(|&n| n > 0)
							.ok_or(format!("--jobs {jobs} is not a count"))?,
					);
				}
				"--build" if !list => options.build = Some(value()?.to_owned()),
				"--program" if !list => options.programs.push(value()?.to_owned()),
				_ if args::take(command, arg, &mut args, &mut options.cargo)? => {}
				_ if list => return Err(format!("unknown argument {arg}\n\n{usage}")),
				_ if !list && base.is_none() && !arg.starts_with('-') => base = Some(arg.as_str()),
				_ => return Err(format!("unknown argument {arg}\n\n{usage}")),
			}
		}
		for path in files {
			if !filters.is_empty() {
				return Err("use either --filter or --benchmarks, not both".to_owned());
			}
			let text = crate::lifecycle::block(|| {
				if path == "-" {
					std::io::read_to_string(std::io::stdin())
				} else {
					std::fs::read_to_string(path)
				}
			})
			.map_err(|e| format!("cannot read {path}: {e}"))?
			.map_err(|e| format!("cannot read {path}: {e}"))?;
			if names(&text).is_empty() {
				return Err(format!("--benchmarks {path} is empty"));
			}
			// Repeated lists intentionally use the last list, preserving the existing CLI behavior.
			options.benchmarks = Some(Benchmarks::Exact(names(&text)));
		}
		if !filters.is_empty() {
			options.benchmarks = Some(Benchmarks::Filters(filters));
		}
		Ok((base, options))
	}
}

#[derive(Clone)]
enum Benchmarks {
	Exact(BTreeSet<String>),
	Filters(BTreeSet<String>),
}

impl Benchmarks {
	fn contains(&self, name: &str) -> bool {
		match self {
			Self::Exact(names) => names.contains(name),
			Self::Filters(patterns) => patterns.iter().any(|pattern| name.contains(pattern)),
		}
	}

	/// Validate each query independently, even when another already selected the same name.
	/// A comparison checks the union of both sides.
	fn absent<'a>(&self, names: impl Iterator<Item = &'a String>, allow: bool) -> Result<Vec<&str>, String> {
		let known: BTreeSet<_> = names.collect();
		match self {
			Self::Exact(wanted) => absent(wanted, |name| known.contains(name), allow, "is named"),
			Self::Filters(patterns) => absent(
				patterns,
				|pattern| known.iter().any(|name| name.contains(pattern)),
				allow,
				"matches --filter",
			),
		}
	}
}

/// The benchmarks of `names` whose `key` one of `wanted` has, or all without `wanted`, failing
/// naming each wanted benchmark none is.
fn select(
	mut names: BTreeSet<String>,
	wanted: Option<&Benchmarks>,
	key: fn(&str) -> String,
) -> Result<BTreeSet<String>, String> {
	match wanted {
		Some(Benchmarks::Exact(wanted)) => {
			absent(wanted, |name| names.contains(&key(name)), false, "is named")?;
			return Ok(wanted.iter().map(|name| key(name)).collect());
		}
		Some(filters) => {
			filters.absent(names.iter(), false)?;
			names.retain(|name| filters.contains(name));
		}
		None => {}
	}
	Ok(names)
}

/// The benchmark names a list holds, one a line, ignoring blank lines.
fn names(text: &str) -> BTreeSet<String> {
	text.lines()
		.map(str::trim)
		.filter(|line| !line.is_empty())
		.map(str::to_owned)
		.collect()
}

/// One process to run: its command, and the one benchmark it must measure, when known.
pub(crate) struct Job {
	label: String,
	command: Command,
	expect: Option<String>,
	/// Each variable its build read, as [`inputs::Units::env`] names it.
	build: BTreeSet<String>,
	/// Each directory whose paths belong to the checkout or the build, not the host.
	owned: BTreeMap<PathBuf, String>,
	/// Where setup writes scratch files under the build, as [`inputs::Units::scratch`] names it.
	scratch: BTreeSet<PathBuf>,
	/// The rustflags the host gave its build, which its count depends on, none for a program
	/// built elsewhere.
	rustflags: fingerprint::HostFlags,
}

impl Job {
	fn input_roots<'a>(&'a self, dir: &'a Path) -> inputs::Roots<'a> {
		let temp = match self.command.get_envs().find(|(key, _)| *key == "TMPDIR") {
			Some((_, value)) => PathBuf::from(value.unwrap_or(OsStr::new("/tmp"))),
			None => std::env::temp_dir(),
		};
		let temp = self.command.get_current_dir().unwrap_or(dir).join(temp);
		inputs::Roots::new(&self.owned, dir, self.scratch.iter().cloned().chain([temp]))
	}

	/// Whether swole's harness runs it with `SWOLE_BENCH` naming its benchmark, which then says
	/// whether another thread ran beside it: a program says nothing.
	pub(crate) fn watched(&self) -> bool {
		self.expect.is_some()
	}

	/// A new command that launches the job as its own does, so a job can run more than once.
	pub(crate) fn command(&self) -> Command {
		relaunch(&self.command, self.command.get_program())
	}
}

/// A new command that launches `program` with `command`'s arguments, environment, and directory.
fn relaunch(command: &Command, program: &OsStr) -> Command {
	let mut new = Command::new(program);
	new.args(command.get_args());
	for (key, value) in command.get_envs() {
		match value {
			Some(value) => new.env(key, value),
			None => new.env_remove(key),
		};
	}
	if let Some(dir) = command.get_current_dir() {
		new.current_dir(dir);
	}
	new
}

#[cfg_attr(
	not(all(target_os = "linux", target_arch = "x86_64")),
	allow(dead_code, reason = "only SwoleSim, on x86-64 Linux, counts sim")
)]
/// A job's executable and loader aliases, kept until its process (or heap pass) is done.
/// Native processes get fresh copies on Unix and use the original on Windows.
///
/// A `sim` job gets a hardlink to its executable, or a copy where one cannot link, at a
/// path of one length wherever the executable is, since its path, as `argv[0]` and `AT_EXECFN`,
/// sits on the initial stack, and a program copies `argv[0]` to its heap, where a longer one can
/// take another size class. Not a symlink, since `/proc/self/exe` and `/proc/self/maps` would
/// still name the real path, and glibc reads the latter into a heap buffer as it starts a Rust
/// program's main thread, moving every address after it with the checkout's length. Under
/// `/tmp`, whose path, unlike `$TMPDIR`'s, is the same on every host, and whose reads
/// [`inputs`] counts as the launch's. Named as the executable is, which a multi-call program such
/// as `sh` reads. The loader's search path (`LD_LIBRARY_PATH`) reaches each directory the build
/// owns, such as Cargo's `deps` and each build script's `OUT_DIR`, through a link of one length
/// beside it, since the loader copies every entry to its heap, moving the addresses, and so the
/// simulated cache misses, of what comes after with the target directory's length. Each entry
/// stays in its place, a link resolving as the directory it stands for, so the loader finds the
/// same libraries, and `dlopen` too. SwoleSim shows the guest [`Launch::shown`] for its own
/// path, whose digits, unlike the launch's, are the same every run. Removed when dropped.
pub(crate) struct Launch {
	/// Only sim owns the whole directory. A native process leaves its logs there.
	#[cfg(unix)]
	private: bool,
	dir: PathBuf,
	path: PathBuf,
	/// The loader's search path through the links, when the command sets one.
	library_path: Option<OsString>,
}

#[cfg_attr(
	not(all(target_os = "linux", target_arch = "x86_64")),
	allow(dead_code, reason = "only SwoleSim, on x86-64 Linux, counts sim")
)]
impl Launch {
	/// Native timing and profiling use a fresh copy per process, so where the file's pages
	/// land in memory is drawn anew. A heap pass keeps one copy across all its samples.
	/// Only timing and profiling equalize the build's loader paths.
	#[cfg(unix)]
	fn native(command: &Command, dir: &Path, owned: Option<&BTreeMap<PathBuf, String>>) -> Result<Self, String> {
		let program = executable(command)?;
		let mut launch = Self::at(&program, Some(dir))?;
		copy(&program, &launch.path)?;
		if let Some(owned) = owned
			&& let Some((_, Some(paths))) = command.get_envs().find(|(key, _)| *key == LIBRARY_PATH)
		{
			launch.library_path = Some(link_library_path(paths, &launch.aliases(), owned)?);
		}
		Ok(launch)
	}

	/// Windows loads DLLs from beside the original executable.
	#[cfg(windows)]
	fn native(command: &Command, dir: &Path, _: Option<&BTreeMap<PathBuf, String>>) -> Result<Self, String> {
		Ok(Self {
			dir: dir.to_owned(),
			path: command.get_program().into(),
			library_path: None,
		})
	}

	/// Own the destination before copying or linking, so partial staging is cleaned up too.
	#[cfg(unix)]
	fn at(program: &Path, native: Option<&Path>) -> Result<Self, String> {
		let name = program
			.file_name()
			.ok_or_else(|| format!("{} names no file", program.display()))?;
		let dir = match native {
			Some(dir) => {
				// Absolute, since the process runs in its package's directory.
				let dir = std::path::absolute(dir).map_err(|e| format!("cannot resolve {}: {e}", dir.display()))?;
				std::fs::create_dir_all(&dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
				dir
			}
			None => Self::sim_dir()?,
		};
		Ok(Self {
			path: dir.join(name),
			dir,
			private: native.is_none(),
			library_path: None,
		})
	}

	/// A private directory of fixed path length, even across hosts.
	#[cfg(unix)]
	fn sim_dir() -> Result<PathBuf, String> {
		use std::os::unix::fs::DirBuilderExt;
		static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
		noexec()?;
		loop {
			let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
			// A pid fits in 8 hex digits, so every link's path is as long.
			let dir = PathBuf::from(format!("/tmp/swole-{:08x}{n:08x}", std::process::id()));
			match std::fs::DirBuilder::new().mode(0o700).create(&dir) {
				Ok(()) => return Ok(dir),
				// Another run's, or one a crashed run left.
				Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
				Err(e) => return Err(format!("cannot create {}: {e}", dir.display())),
			}
		}
	}

	/// Links or copies the program `command` launches, found on its `PATH` as `exec` would find it,
	/// and links each entry of its loader's search path under one of the directories `owned`.
	#[cfg(unix)]
	pub(crate) fn new(command: &Command, owned: &BTreeMap<PathBuf, String>) -> Result<Self, String> {
		let program = executable(command)?;
		// Linking a symlink, such as Debian's `sh` to `dash`, would link the symlink itself,
		// whose relative target then names a file beside the link that does not exist.
		let target =
			std::fs::canonicalize(&program).map_err(|e| format!("cannot resolve {}: {e}", program.display()))?;
		let mut launch = Self::at(&program, None)?;
		match std::fs::hard_link(&target, &launch.path) {
			Ok(()) => {}
			// `/tmp` on another filesystem, or a file another user owns under
			// `fs.protected_hardlinks`, such as a Nix store's `sh`.
			Err(e)
				if matches!(
					e.kind(),
					std::io::ErrorKind::CrossesDevices | std::io::ErrorKind::PermissionDenied
				) =>
			{
				copy(&target, &launch.path)?;
			}
			Err(e) => {
				return Err(format!(
					"cannot link {} to {}: {e}",
					launch.path.display(),
					target.display()
				));
			}
		}
		if let Some(paths) = launched(command).get(OsStr::new(LIBRARY_PATH)) {
			launch.library_path = Some(link_library_path(paths, &launch.aliases(), owned)?);
		}
		Ok(launch)
	}

	/// The loader's search path the launch set, when it set one, as a trace hashes a read of it,
	/// and the series hash of the same read: the value with the launch's directory, which differs
	/// each run, replaced by a placeholder, keeping every other entry as it was.
	pub(crate) fn library_path_read(&self) -> Option<inputs::LibraryPathRead> {
		let linked = self.library_path.as_ref()?.as_encoded_bytes();
		let dir = self.dir.as_os_str().as_encoded_bytes();
		let mut normalized = Vec::with_capacity(linked.len());
		let mut rest = linked;
		while !rest.is_empty() {
			if rest.starts_with(dir) {
				normalized.extend_from_slice(b"${swole-launch}");
				rest = &rest[dir.len()..];
			} else {
				normalized.push(rest[0]);
				rest = &rest[1..];
			}
		}
		Some(inputs::LibraryPathRead {
			traced: inputs::traced_hash(linked),
			series: inputs::traced_hash(&normalized),
		})
	}

	/// The link or copy the launch runs.
	pub(crate) fn path(&self) -> &Path {
		&self.path
	}

	/// The path SwoleSim shows the guest for [`Self::path`], the same on every run: a directory
	/// no launch creates, since no process's id is 0, as long as each launch's.
	pub(crate) fn shown(&self) -> PathBuf {
		let name = self.path.file_name().expect("a launch names its executable");
		Path::new("/tmp/swole-0000000000000000").join(name)
	}

	/// The directory of the launch's library path links.
	pub(crate) fn aliases(&self) -> PathBuf {
		self.dir.join(".lib")
	}

	/// `command`, launched through the link or copy, and the loader's search path through its
	/// links. Keeps no `pre_exec` hook `command` has, so build it before adding one.
	pub(crate) fn command(&self, command: &Command) -> Command {
		let mut command = relaunch(command, self.path.as_os_str());
		if let Some(paths) = &self.library_path {
			command.env(LIBRARY_PATH, paths);
		}
		command
	}
}

/// The variable naming the directories the loader searches first.
#[cfg_attr(windows, allow(dead_code, reason = "only Unix launches rewrite LD_LIBRARY_PATH"))]
pub(crate) const LIBRARY_PATH: &str = "LD_LIBRARY_PATH";

/// `paths`, with each entry under a directory `owned` replaced by a link to it at
/// `<aliases>/<index>`, its index padded to the width of the last one's, so every such entry is as
/// long wherever the build is. Split as glibc splits it, on `:` and `;`, each separator kept; an
/// entry naming a token the loader expands, such as `$LIB`, stays.
#[cfg(unix)]
fn link_library_path(paths: &OsStr, aliases: &Path, owned: &BTreeMap<PathBuf, String>) -> Result<OsString, String> {
	use std::os::unix::ffi::{OsStrExt, OsStringExt};
	use std::os::unix::fs::DirBuilderExt;
	let bytes = paths.as_bytes();
	let entries: Vec<&[u8]> = bytes.split(|byte| matches!(byte, b':' | b';')).collect();
	let width = entries.len().saturating_sub(1).to_string().len();
	let mut linked = Vec::with_capacity(bytes.len());
	let mut separators = bytes.iter().filter(|byte| matches!(byte, b':' | b';'));
	for (i, raw) in entries.into_iter().enumerate() {
		let entry = Path::new(OsStr::from_bytes(raw));
		let links = entry.is_absolute() && !raw.contains(&b'$') && {
			// An entry may reach the build through a link, or a `..` past one.
			let real = entry.canonicalize().ok();
			owned
				.keys()
				.any(|root| entry.starts_with(root) || real.as_ref().is_some_and(|real| real.starts_with(root)))
		};
		if links {
			if !aliases.exists() {
				std::fs::DirBuilder::new()
					.mode(0o700)
					.create(aliases)
					.map_err(|e| format!("cannot create {}: {e}", aliases.display()))?;
			}
			let link = aliases.join(format!("{i:0width$}"));
			// The entry as given, which the kernel resolves as the loader would have.
			std::os::unix::fs::symlink(entry, &link)
				.map_err(|e| format!("cannot link {} to {}: {e}", link.display(), entry.display()))?;
			linked.extend_from_slice(link.as_os_str().as_bytes());
		} else {
			linked.extend_from_slice(raw);
		}
		linked.extend(separators.next());
	}
	Ok(OsString::from_vec(linked))
}

#[cfg(unix)]
impl Drop for Launch {
	fn drop(&mut self) {
		if self.private {
			let _ = std::fs::remove_dir_all(&self.dir);
		} else {
			let _ = std::fs::remove_file(&self.path);
			let _ = std::fs::remove_dir_all(self.aliases());
			// The heap pass's exe directory is empty. A timed process keeps its output.
			let _ = std::fs::remove_dir(&self.dir);
		}
	}
}

/// Copies the executable `from` to `to` with a `cp` of its own: were swole to hold the copy's
/// writable descriptor, a process another of swole's threads forked meanwhile would keep it until
/// that process execs, failing any exec of the copy with `ETXTBSY`.
#[cfg(unix)]
fn copy(from: &Path, to: &Path) -> Result<(), String> {
	let out = Command::new("cp")
		.arg("--")
		.arg(from)
		.arg(to)
		.stdin(std::process::Stdio::null())
		.capture()
		.map_err(|e| format!("cannot run cp: {e}"))?;
	if !out.status.success() {
		return Err(format!(
			"cannot copy {} to {} ({}): {}",
			from.display(),
			to.display(),
			out.status,
			String::from_utf8_lossy(&out.stderr).trim()
		));
	}
	Ok(())
}

/// SwoleSim reads the staged image, but a guest that executes itself through its
/// `/proc/self/exe` target still needs `access(X_OK)` on that [`Launch`] path.
#[cfg(unix)]
fn noexec() -> Result<(), String> {
	#[cfg(target_os = "linux")]
	{
		let mut stat = std::mem::MaybeUninit::<libc::statvfs>::uninit();
		// SAFETY: the path is a NUL-terminated literal and `stat` is written before it is read.
		if unsafe { libc::statvfs(c"/tmp".as_ptr(), stat.as_mut_ptr()) } != 0 {
			return Err(format!("cannot stat /tmp: {}", std::io::Error::last_os_error()));
		}
		// SAFETY: statvfs returned 0, so it filled `stat`.
		if unsafe { stat.assume_init() }.f_flag & libc::ST_NOEXEC != 0 {
			return Err(
				"/tmp is mounted noexec, and `sim` launches each benchmark from there so its path is as long on every checkout".to_owned(),
			);
		}
	}
	Ok(())
}

/// The absolute path of the executable `command` launches: its program, beside its directory
/// when relative, or the first executable of that name on its `PATH` when a bare name.
#[cfg(unix)]
pub(crate) fn executable(command: &Command) -> Result<PathBuf, String> {
	use std::os::unix::fs::PermissionsExt;
	let program = Path::new(command.get_program());
	let cwd = match command.get_current_dir() {
		Some(dir) => dir.to_owned(),
		None => std::env::current_dir().map_err(|e| format!("cannot read the working directory: {e}"))?,
	};
	if program.components().count() > 1 || program.is_absolute() {
		return Ok(cwd.join(program));
	}
	let path = match command.get_envs().find(|(key, _)| *key == "PATH") {
		Some((_, path)) => path.map(OsStr::to_owned),
		None => std::env::var_os("PATH"),
	}
	.unwrap_or_default();
	std::env::split_paths(&path)
		.map(|dir| cwd.join(dir).join(program))
		.find(|file| std::fs::metadata(file).is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0))
		.ok_or_else(|| format!("cannot find {} on PATH", program.display()))
}

/// One measure of a benchmark beside its headline, in its unit.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Measure {
	pub name: String,
	/// The median of its samples, or its one value.
	pub value: f64,
	pub unit: &'static str,
	/// A benchmark's own counter. Some share units with the clock or heap.
	pub recorded: Option<recorded::Aggregation>,
	/// The least and most of its samples, when it took several, which marks it sampled.
	pub spread: Option<(f64, f64)>,
}

impl Measure {
	pub(crate) fn new(name: &str, value: f64, unit: &'static str) -> Self {
		Self {
			name: name.to_owned(),
			value,
			unit,
			recorded: None,
			spread: None,
		}
	}
}

/// Each benchmark's headline count under one fingerprint, and every other measure of it.
pub(crate) struct Counts {
	/// The label of the counts' series: the environment's, and the build's rustflags.
	pub fingerprint: String,
	/// The label without the build's rustflags, which two trees' counts must share to compare:
	/// the series of the tree under test names them, whichever the other was built with.
	pub environment: String,
	/// The fingerprint's inputs, a line each, reflecting the benchmark process's loaded libc.
	pub host: String,
	/// The median of a benchmark's samples, or its one count.
	pub counts: BTreeMap<String, u64>,
	/// The least and most of the samples of each benchmark counted more than once.
	pub spread: BTreeMap<String, (u64, u64)>,
	/// The benchmarks beside which the process had other threads.
	pub threaded: BTreeSet<String>,
	/// The benchmarks that time themselves, whose count spans setup and teardown their own clock
	/// leaves out.
	pub self_timed: BTreeSet<String>,
	/// Every measure of each benchmark, the headline's among them, each the median of its samples
	/// with their least and most when it took several.
	pub details: BTreeMap<String, Vec<Measure>>,
	/// The self cost of each function in a benchmark's first run, from SwoleSim's profile.
	pub functions: BTreeMap<String, profile::Functions>,
	/// Each function's callers in a benchmark's first run, from SwoleSim's profile.
	pub callers: BTreeMap<String, profile::Callers>,
	/// Where the allocations of a benchmark's first run came from, from SwoleSim's profile, of
	/// each benchmark with allocation counts.
	pub sites: BTreeMap<String, sites::Sites>,
	/// What each call processes, of each benchmark that declares it.
	pub throughput: BTreeMap<String, metrics::Throughput>,
	/// The size of the `.text` of the executable each benchmark runs, which `--report` records.
	pub text: BTreeMap<String, u64>,
	/// The variables each benchmark's count depends on, which its series carry the hash of.
	pub env: BTreeMap<String, inputs::Env>,
	/// Each path each benchmark's processes read outside its measured calls, relative to the
	/// directory swole counted in when under it.
	pub files: BTreeMap<String, Vec<String>>,
	/// The benchmarks the host lists and SwoleSim does not, whose args check a CPU feature SwoleSim
	/// hides, which `sim` skips.
	pub skipped: BTreeSet<String>,
	/// The tree's [`cargo::Discovered::foreign`] targets, when it lists no benchmark.
	pub foreign: Vec<String>,
}

impl Counts {
	/// None, labeled as `counter` labels its counts, so they compare with another side's.
	pub(crate) fn none(counter: &Counter) -> Self {
		Self {
			fingerprint: counter.fingerprint.clone(),
			environment: counter.fingerprint.clone(),
			host: counter.host.clone(),
			counts: BTreeMap::new(),
			spread: BTreeMap::new(),
			threaded: BTreeSet::new(),
			self_timed: BTreeSet::new(),
			details: BTreeMap::new(),
			functions: BTreeMap::new(),
			callers: BTreeMap::new(),
			sites: BTreeMap::new(),
			throughput: BTreeMap::new(),
			text: BTreeMap::new(),
			env: BTreeMap::new(),
			files: BTreeMap::new(),
			skipped: BTreeSet::new(),
			foreign: Vec::new(),
		}
	}

	/// Every measure of the benchmark `name`, when counted: its details, or its headline count
	/// alone, then what derives from them per what each call processes, and the ratios they give.
	pub(crate) fn measures(&self, name: &str) -> Option<Vec<Measure>> {
		let count = *self.counts.get(name)?;
		let mut measures = match self.details.get(name) {
			Some(details) => details.clone(),
			// SwoleSim's instructions alone, with the spread of the count.
			None => vec![Measure {
				spread: self.spread.get(name).map(|&(least, most)| (least as f64, most as f64)),
				..Measure::new("instructions", count as f64, "instructions")
			}],
		};
		if let Some(throughput) = self.throughput.get(name) {
			measures.extend(throughput.measures(&measures));
		}
		let derived = diagnose::derive(&measures);
		measures.extend(derived);
		Some(measures)
	}

	/// The label `name`'s series carry: the host's fingerprint, and the hash of the variables it
	/// read when it read any.
	pub(crate) fn label(&self, name: &str) -> String {
		match self.env.get(name) {
			Some(env) => env.label(&self.fingerprint),
			None => self.fingerprint.clone(),
		}
	}

	/// What a standalone run flags of each counted benchmark, the likeliest first: from its
	/// measures and sim's profile of where its instruction cache misses fall.
	pub(crate) fn findings(&self) -> BTreeMap<String, Vec<diagnose::Finding>> {
		let shown = self.shown();
		shown
			.iter()
			.map(|(name, measures)| {
				let hot_code = self.functions.get(name).and_then(|functions| {
					let total: u64 = functions.values().map(profile::Costs::i1_misses).sum();
					let (function, costs) = functions.iter().max_by_key(|(_, costs)| costs.i1_misses())?;
					(total > 0).then(|| (function.name.as_str(), costs.i1_misses() as f64 / total as f64))
				});
				let single = diagnose::Single {
					measures,
					hot_code,
					cold: true,
				};
				(name.clone(), diagnose::findings(&single))
			})
			.collect()
	}

	/// Keeps only the benchmarks `keep` names.
	fn retain(&mut self, keep: impl Fn(&str) -> bool) {
		self.counts.retain(|name, _| keep(name));
		self.spread.retain(|name, _| keep(name));
		self.threaded.retain(|name| keep(name));
		self.self_timed.retain(|name| keep(name));
		self.details.retain(|name, _| keep(name));
		self.functions.retain(|name, _| keep(name));
		self.callers.retain(|name, _| keep(name));
		self.sites.retain(|name, _| keep(name));
		self.throughput.retain(|name, _| keep(name));
		self.text.retain(|name, _| keep(name));
		self.env.retain(|name, _| keep(name));
		self.files.retain(|name, _| keep(name));
	}

	/// Keeps the `most` costliest benchmarks by estimated cycles, ties by instructions then name,
	/// and returns how many it left out.
	pub(crate) fn costliest(&mut self, most: usize) -> usize {
		let cycles = |name: &str| {
			self.details
				.get(name)?
				.iter()
				.find(|measure| measure.name == profile::ESTIMATED)
				.map(|measure| measure.value)
		};
		let mut ranked: Vec<(Option<f64>, u64, &str)> = self
			.counts
			.iter()
			.map(|(name, &count)| (cycles(name), count, name.as_str()))
			.collect();
		// Costliest first: a benchmark without estimated cycles after every one with them.
		ranked.sort_by(|a, b| {
			let by_cycles = match (a.0, b.0) {
				(Some(a), Some(b)) => b.total_cmp(&a),
				(a, b) => b.is_some().cmp(&a.is_some()),
			};
			by_cycles.then(b.1.cmp(&a.1)).then(a.2.cmp(b.2))
		});
		let left_out = ranked.len().saturating_sub(most);
		let kept: BTreeSet<String> = ranked
			.into_iter()
			.take(most)
			.map(|(_, _, name)| name.to_owned())
			.collect();
		self.retain(|name| kept.contains(name));
		left_out
	}

	/// Every measure of each counted benchmark, as a table shows them below the headline counts.
	pub(crate) fn shown(&self) -> BTreeMap<String, Vec<Measure>> {
		self.counts
			.keys()
			.filter_map(|name| Some((name.clone(), self.measures(name)?)))
			.collect()
	}
}

/// How many benchmarks a standalone `sim` prints at most without `--all-details`, the costliest by
/// estimated cycles, so a large suite's stdout stays a size an agent reads whole.
pub(crate) const TRIAGED: usize = 50;

/// How many times a benchmark beside which the process had another thread counts, or under sim,
/// might have, since what the threads run while its call does depends on the scheduler: sim's
/// every count, and every pass of bench's counters, which every thread inherits.
pub(crate) const SAMPLES: usize = 5;

/// What counts each job under `sim`, and the fingerprint its counts carry.
pub(crate) struct Counter {
	/// The simulator's host, fingerprinted before any build gives them rustflags.
	probe: Box<Fingerprint>,
	pub fingerprint: String,
	/// The fingerprint's inputs, a line each.
	pub host: String,
}

impl Counter {
	/// The counter of `sim`, once it has probed the host, saying what it found.
	pub(crate) fn new() -> Result<Self, String> {
		let fingerprint = Fingerprint::probe()?;
		let hidden = fingerprint.hidden_cpu_features();
		if !hidden.is_empty() {
			eprintln!(
				"swole: SwoleSim hides this host's CPU features {}, so code that picks a path by them counts its \
				 fallback under sim",
				hidden.join(", ")
			);
		}
		let counter = Self {
			fingerprint: fingerprint.label(),
			host: fingerprint.describe(),
			probe: Box::new(fingerprint),
		};
		doctor::warn(&doctor::counted(&counter));
		Ok(counter)
	}

	/// The fingerprint and its inputs, a line each, of counts of benchmarks built with `rustflags`.
	pub(crate) fn labeled(&self, rustflags: &fingerprint::HostFlags) -> (String, String) {
		let fingerprint = self.probe.with_rustflags(rustflags);
		(fingerprint.label(), fingerprint.describe())
	}

	/// The measures `metrics.json` holds, a series each, each by the name a count's details give it
	/// and the name and unit `metrics.json` gives it under `fingerprint`: SwoleSim's instructions,
	/// in user space, beside its estimated cycles.
	pub(crate) fn series(&self, fingerprint: &str) -> Vec<(&'static str, String, &'static str)> {
		vec![
			("instructions", format!("instructions ({fingerprint})"), "instructions"),
			(
				profile::ESTIMATED,
				format!("{} ({fingerprint})", profile::ESTIMATED),
				"cycles",
			),
		]
	}

	/// The CPU features `sim`'s simulator hides from a benchmark.
	pub(crate) fn hidden_cpu_features(&self) -> Vec<&'static str> {
		self.probe.hidden_cpu_features()
	}

	fn vanished(&self, names: &[&str]) -> String {
		vanished(names, &self.hidden_cpu_features())
	}
}

/// The reason a failed harness target gave on its stderr, at `errors`, after a colon, or nothing.
pub(crate) fn reason(errors: &Path) -> String {
	std::fs::read(errors)
		.ok()
		.and_then(|bytes| {
			String::from_utf8_lossy(&bytes)
				.lines()
				.rev()
				.find_map(|line| line.strip_prefix("swole: ").map(str::to_owned))
		})
		.map_or(String::new(), |why| format!(": {why}"))
}

/// A harness target's stdout at `path`, where a benchmark may write any bytes around the
/// harness's own lines, which are UTF-8.
pub(crate) fn printed(path: &Path) -> Result<Vec<u8>, String> {
	std::fs::read(path).map_err(|e| format!("cannot read {}: {e}", path.display()))
}

/// Each line of `text` under swole's prefix.
/// The run's fingerprint as stdout leads with it, a paragraph above the tables: on the tables'
/// own stream, since a reader that merges two pipes, as PowerShell's `2>&1` does, orders their
/// lines however it reads them.
pub(crate) fn fingerprint_line(fingerprint: &str) -> String {
	format!("fingerprint: {fingerprint}\n\n")
}

pub(crate) fn indent(text: &str) -> String {
	text.lines().map(|line| format!("swole: {line}\n")).collect()
}

/// A standalone run's stdout: its fingerprint, then the counts, measures, hot functions, and
/// findings of each benchmark, or of the [`TRIAGED`] costliest unless `all`, with a line saying how
/// many it left out.
fn standalone(mut counts: Counts, all: bool) -> String {
	let left_out = if all { 0 } else { counts.costliest(TRIAGED) };
	let mut out = fingerprint_line(&counts.fingerprint);
	out += &metrics::table(&counts);
	if left_out > 0 {
		let (left_out, are) = match left_out {
			1 => ("1 more benchmark".to_owned(), "is"),
			n => (format!("{n} more benchmarks"), "are"),
		};
		out += &format!(
			"\n{left_out}, ranked below these {TRIAGED} by estimated cycles, {are} left out of every table here: \
			 --all-details prints them, and --report writes them.\n"
		);
	}
	out += &caveats(&counts);
	let pick = metrics::Pick::new(
		counts.counts.keys().map(|name| (name.clone(), false)).collect(),
		all,
		false,
	);
	out += &metrics::details(crate::Mode::Sim, None, &counts.shown(), &BTreeMap::new(), &pick);
	out += &hot::table(&counts, all);
	out += &diagnose::table(&counts.findings(), all);
	out
}

/// Notes naming the benchmarks beside which other threads ran, or that time themselves, if any,
/// and what that did to their counts.
pub(crate) fn caveats(counts: &Counts) -> String {
	let mut out = String::new();
	if !counts.threaded.is_empty() {
		let names: Vec<&str> = counts.threaded.iter().map(String::as_str).collect();
		// SwoleSim counts every thread.
		out += &format!(
			"\nOther threads ran beside {}, so each count and measure, of every thread, is the median of {SAMPLES}, with \
			 their least and most ({}), which the scheduler moves.\n",
			names.join(", "),
			metrics::SAMPLED
		);
	}
	if !counts.self_timed.is_empty() {
		let names: Vec<&str> = counts.self_timed.iter().map(String::as_str).collect();
		out += &format!(
			"\n{} time themselves, so each count spans the whole call, with the setup and teardown their own clock \
			 leaves out.\n",
			names.join(", ")
		);
	}
	out
}

/// The host's CPU features SwoleSim's guest CPUID hides, as `sim` probes it.
pub(crate) fn hidden_cpu_features() -> Result<Vec<&'static str>, String> {
	Ok(Fingerprint::probe()?.hidden_cpu_features())
}

/// swole's directory in the user's cache, created when missing, as a canonical path.
pub(crate) fn cache() -> Result<PathBuf, String> {
	let cache = match std::env::var_os("XDG_CACHE_HOME")
		.or_else(|| cfg!(windows).then(|| std::env::var_os("LOCALAPPDATA")).flatten())
		.map(PathBuf::from)
		.or_else(|| std::env::var_os("HOME").map(|home| Path::new(&home).join(".cache")))
	{
		Some(cache) => {
			let cache = cache.join("swole");
			std::fs::create_dir_all(&cache).map_err(|e| format!("cannot create {}: {e}", cache.display()))?;
			cache
		}
		// An account run without a profile, as `runas /noprofile` does, may set none of them: the
		// directory captures go in, its `TEMP` once only it and the system can replace that, which
		// other accounts may still add to, so the cache there is this account's alone.
		#[cfg(windows)]
		None => {
			let cache = windows::capture_parent()
				.map_err(|e| format!("none of XDG_CACHE_HOME, LOCALAPPDATA, or HOME is set, and {e}"))?
				.join("swole");
			windows::kept_directory(&cache)?;
			cache
		}
		#[cfg(not(windows))]
		None => return Err("neither XDG_CACHE_HOME nor HOME is set, so swole's cache has nowhere to go".to_owned()),
	};
	let canonical = cache
		.canonicalize()
		.map_err(|e| format!("cannot resolve {}: {e}", cache.display()))?;
	#[cfg(windows)]
	return windows::ordinary(&canonical);
	#[cfg(not(windows))]
	Ok(canonical)
}

/// The executable `program` that `PATH` finds, if any: absolute, since what runs it may run in a
/// directory of its own.
pub(crate) fn which(program: &str) -> Option<PathBuf> {
	#[cfg(unix)]
	let executable = |m: &std::fs::Metadata| std::os::unix::fs::PermissionsExt::mode(&m.permissions()) & 0o111 != 0;
	#[cfg(not(unix))]
	let executable = |_: &std::fs::Metadata| true;
	let program = format!("{program}{}", std::env::consts::EXE_SUFFIX);
	std::env::split_paths(&std::env::var_os("PATH")?)
		.map(|dir| dir.join(&program))
		.find(|file| file.metadata().is_ok_and(|m| m.is_file() && executable(&m)))
		.and_then(|file| std::path::absolute(file).ok())
}

/// What [`prepare`] found: the jobs of the benchmarks in `dir`.
struct Prepared {
	dir: PathBuf,
	jobs: Vec<Job>,
	/// The benchmarks the host lists and SwoleSim does not.
	skipped: BTreeSet<String>,
	/// The targets of other harnesses, when neither lists a benchmark.
	foreign: Vec<String>,
}

/// The jobs of the benchmarks in `dir`: builds them and lists what each runs. Under `sim`, a
/// harness target lists under SwoleSim too.
fn prepare(dir: &Path, options: &Options, counter: &Counter, check_harness: bool) -> Result<Prepared, String> {
	// Absolute, since each job runs in a directory of its own choosing.
	let dir = dir
		.canonicalize()
		.map_err(|e| format!("cannot resolve {}: {e}", dir.display()))?;
	let dir = &dir;
	#[cfg_attr(
		not(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu")),
		expect(unused_mut, reason = "only SwoleSim skips a benchmark")
	)]
	let mut skipped = BTreeSet::new();
	let mut foreign = Vec::new();
	let jobs = if options.programs.is_empty() {
		let mut build = options.build_args(&options.cargo, check_harness);
		// Each metrics.json series hashes the variables read by *all* compiled
		// units. Keep the same build as an unfiltered gate for a bisect's subset.
		if options.out.is_some() {
			build.benchmarks = None;
		}
		let mut found = cargo::discover(dir, &build)?;
		#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
		{
			skipped = crate::swolesim::relist(&mut found, &counter.probe.cpu)?;
		}
		#[cfg(not(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu")))]
		let _ = (&mut found, counter);
		if skipped.is_empty() {
			foreign = found.foreign().to_vec();
		}
		found.jobs()
	} else {
		if let Some(build) = &options.build {
			eprintln!("swole: {build}");
			// Its output goes to stderr, so stdout holds only the counts.
			let status = lifecycle::Child::spawn(shell(build, dir).stdout(std::io::stderr()))
				.and_then(|mut child| child.wait())
				.map_err(|e| format!("cannot run {build}: {e}"))?;
			if !status.success() {
				return Err(format!("{build} failed ({status})"));
			}
		}
		options
			.programs
			.iter()
			.map(|program| Job {
				label: program.clone(),
				command: {
					let mut command = shell(program, dir);
					// A fresh systemd scope gives each run a different ID. The shell can
					// read every variable, so pin its absence before observing the launch.
					command.env_remove("INVOCATION_ID");
					command
				},
				expect: None,
				build: BTreeSet::new(),
				owned: BTreeMap::new(),
				scratch: BTreeSet::new(),
				rustflags: fingerprint::HostFlags::default(),
			})
			.collect()
	};
	Ok(Prepared {
		dir: dir.clone(),
		jobs,
		skipped,
		foreign,
	})
}

/// Why `sim` cannot count `names`, which the host lists and SwoleSim does not, CPU features
/// `hidden` from it.
pub(crate) fn vanished(names: &[&str], hidden: &[&str]) -> String {
	let why = if hidden.is_empty() {
		"its CPU differs from the host's".to_owned()
	} else {
		format!("SwoleSim hides host CPU features {}", hidden.join(", "))
	};
	format!("{} listed natively, absent under SwoleSim; {why}", names.join(", "))
}

/// Counts the benchmarks in `dir` with `counter`: builds them, then runs each job `options`
/// wants. When `strict`, a wanted benchmark `dir` lacks fails it; a compare checks that across
/// both trees.
pub(crate) fn measure(
	dir: &Path,
	options: &Options,
	counter: &Counter,
	strict: bool,
	check_harness: bool,
) -> Result<Counts, String> {
	let Prepared {
		dir,
		jobs,
		skipped,
		foreign,
	} = prepare(dir, options, counter, check_harness)?;
	if strict && !foreign.is_empty() {
		return Err(cargo::foreign("no benchmark ran", &foreign));
	}
	let dir = &dir;
	let mut jobs: Vec<&Job> = jobs.iter().collect();
	// A benchmark the host lists and SwoleSim does not is skipped with a warning unless named.
	let skipped: BTreeSet<String> = skipped
		.iter()
		.filter(|name| options.benchmarks.as_ref().is_none_or(|wanted| wanted.contains(name)))
		.cloned()
		.collect();
	if !skipped.is_empty() {
		let names: Vec<&str> = skipped.iter().map(String::as_str).collect();
		let why = counter.vanished(&names);
		if options.benchmarks.is_none() || options.allow_missing {
			eprintln!("swole: warning: skipped {why}");
		} else if strict {
			return Err(why);
		}
		// Otherwise a compare fails on it, once both sides are counted.
	}
	if let Some(wanted) = &options.benchmarks {
		// Where every job names its benchmark, a name none has fails before any runs.
		if strict && jobs.iter().all(|job| job.expect.is_some()) {
			let known = jobs.iter().filter_map(|job| job.expect.as_ref());
			wanted.absent(known.chain(&skipped), options.allow_missing)?;
		}
		// A job that runs one known benchmark runs only when wanted; a program runs
		// whichever it holds.
		jobs.retain(|job| job.expect.as_ref().is_none_or(|name| wanted.contains(name)));
	}
	let parallel = options
		.jobs
		.unwrap_or_else(|| std::thread::available_parallelism().map_or(1, usize::from));
	let work = work(dir)?;
	let (mut first, zygote_served) = run(&jobs, &work.job("1"), parallel, counter, true)?;
	// A zygote child is an excellent fast path for single-threaded rows. Threaded rows are
	// scheduler-dependent, so their baseline and all repeats must come from fresh workers rather
	// than mixing one forked sample with four fresh samples.
	let threaded: Vec<(usize, &Job)> = first
		.iter()
		.enumerate()
		.filter(|(index, found)| zygote_served.contains(index) && found.iter().any(|found| found.threaded))
		.map(|(index, _)| (index, jobs[index]))
		.collect();
	if !threaded.is_empty() {
		let (fresh, _) = run(
			&threaded.iter().map(|(_, job)| *job).collect::<Vec<_>>(),
			&work.job("1-threaded"),
			parallel,
			counter,
			false,
		)?;
		for ((index, _), found) in threaded.into_iter().zip(fresh) {
			first[index] = found;
		}
	}
	let mut counts = Counts::none(counter);
	counts.skipped = skipped.clone();
	counts.foreign = foreign;
	// Every job has the build's flags, and with no job nothing counts under a fingerprint.
	let rustflags = jobs.first().map(|job| job.rustflags.clone()).unwrap_or_default();
	(counts.fingerprint, counts.host) = counter.labeled(&rustflags);
	// Each count's benchmark and loaded libc, every round's, which one fingerprint must cover.
	let mut libcs: Vec<(String, Option<String>)> = first
		.iter()
		.flatten()
		.map(|found| (found.name.clone(), found.libc.clone()))
		.collect();
	// Each benchmark's samples: its count, and its details.
	let mut samples: BTreeMap<String, Vec<(u64, Vec<Measure>)>> = BTreeMap::new();
	// What each benchmark read, at run time over every round, and as its job was built.
	let mut read: BTreeMap<String, (inputs::Trace, &Job)> = BTreeMap::new();
	for (job, found) in jobs.iter().zip(&first) {
		for found in found {
			read.insert(found.name.clone(), (found.inputs.clone(), job));
		}
	}
	for found in first.iter().flatten() {
		if found.threaded {
			counts.threaded.insert(found.name.clone());
		}
		if found.self_timed {
			counts.self_timed.insert(found.name.clone());
		}
		if let Some(throughput) = found.throughput {
			counts.throughput.insert(found.name.clone(), throughput);
		}
		if samples
			.insert(found.name.clone(), vec![(found.count, found.details.clone())])
			.is_some()
		{
			return Err(format!("two benchmarks are named {}", found.name));
		}
	}
	// A job beside whose benchmarks other threads ran counts again, its samples' spread
	// standing for what the scheduler moves. Each job repeated, with the names its first round
	// measured.
	let again: Vec<(&Job, Vec<&String>)> = jobs
		.iter()
		.zip(&first)
		.filter(|(_, found)| found.iter().any(|found| found.threaded))
		.map(|(job, found)| {
			let mut names: Vec<&String> = found.iter().map(|found| &found.name).collect();
			names.sort_unstable();
			(*job, names)
		})
		.collect();
	let repeated: Vec<&Job> = again.iter().map(|(job, _)| *job).collect();
	// Each benchmark's allocation counts, one for each round that counted it: another thread can
	// move them as it moves the instructions, so a repeated job's are sampled too.
	let mut allocs: BTreeMap<String, Vec<Vec<Measure>>> = BTreeMap::new();
	let allocation_kind: BTreeMap<String, Option<bool>> = first
		.iter()
		.flatten()
		.map(|found| {
			let kind = match found.allocs.as_ref() {
				Some(heap::Allocs::Counted { .. }) => Some(true),
				Some(heap::Allocs::Bypassed) => Some(false),
				None => None,
			};
			(found.name.clone(), kind)
		})
		.collect();
	for round in 1..SAMPLES {
		if repeated.is_empty() {
			break;
		}
		let (more, _) = run(&repeated, &work.job((round + 1).to_string()), parallel, counter, false)?;
		// Each job counts again exactly what its first round did, so every median is of
		// SAMPLES of one job's benchmark.
		for ((job, expected), found) in again.iter().zip(&more) {
			let mut names: Vec<&String> = found.iter().map(|found| &found.name).collect();
			names.sort_unstable();
			if names != *expected {
				return Err(format!(
					"count {} of {} measured {names:?}, not {expected:?}",
					round + 1,
					job.label
				));
			}
		}
		libcs.extend(
			more.iter()
				.flatten()
				.map(|found| (found.name.clone(), found.libc.clone())),
		);
		for found in more.iter().flatten() {
			// Each count divides by what the process that took it declared.
			if found.throughput != counts.throughput.get(&found.name).copied() {
				return Err(format!(
					"count {} of {} declared another throughput than its first",
					round + 1,
					found.name
				));
			}
			if found.threaded {
				counts.threaded.insert(found.name.clone());
			}
			let expected_self_timed = counts.self_timed.contains(&found.name);
			let kind = match found.allocs.as_ref() {
				Some(heap::Allocs::Counted { .. }) => Some(true),
				Some(heap::Allocs::Bypassed) => Some(false),
				None => None,
			};
			check_repeat_declarations(
				round + 1,
				&found.name,
				expected_self_timed,
				found.self_timed,
				allocation_kind.get(&found.name).copied().flatten(),
				kind,
			)?;
			if let Some((trace, _)) = read.get_mut(&found.name) {
				trace.extend(&found.inputs);
			}
			if let Some(heap::Allocs::Counted { measures }) = &found.allocs {
				allocs.entry(found.name.clone()).or_default().push(measures.clone());
			}
			samples
				.entry(found.name.clone())
				.or_default()
				.push((found.count, found.details.clone()));
		}
	}
	if let Some(bench_libc) =
		fingerprint::require_single_libc(libcs.iter().map(|(name, libc)| (name.as_str(), libc.as_deref())), true)?
	{
		let environment = counter.probe.with_libc(bench_libc);
		let resolved = environment.with_rustflags(&rustflags);
		counts.environment = environment.label();
		(counts.fingerprint, counts.host) = (resolved.label(), resolved.describe());
	}
	// The crates of the workspace's own code, which a site of its allocations names first.
	let own = if options.programs.is_empty() {
		cargo::crates(dir, &options.cargo)?
	} else {
		BTreeSet::new()
	};
	for found in first.into_iter().flatten() {
		if let Some(heap::Allocs::Counted { measures }) = found.allocs {
			// SwoleSim's hooks take a call's stack as they count its allocation, so the sites add up
			// to `alloc_count`.
			counts
				.sites
				.insert(found.name.clone(), sites::sites(&found.stacks, &own));
			allocs.entry(found.name.clone()).or_default().insert(0, measures);
		}
		if !found.functions.is_empty() {
			counts.callers.insert(found.name.clone(), found.callers);
			counts.functions.insert(found.name, found.functions);
		}
	}
	let mut digests = inputs::Digests::new();
	for (name, taken) in samples {
		let details: Vec<Vec<Measure>> = taken.iter().map(|(_, details)| details.clone()).collect();
		let mut details = summarize(&details).map_err(|err| format!("{name}: {err}"))?;
		details.extend(summarize(&allocs.remove(&name).unwrap_or_default()).map_err(|err| format!("{name}: {err}"))?);
		if !details.is_empty() {
			counts.details.insert(name.clone(), details);
		}
		let mut taken: Vec<u64> = taken.into_iter().map(|(count, _)| count).collect();
		taken.sort_unstable();
		if taken.len() > 1 {
			counts.spread.insert(name.clone(), (taken[0], taken[taken.len() - 1]));
		}
		if let Some((trace, job)) = read.remove(&name) {
			let build = &job.build;
			let outside = job.input_roots(dir);
			counts.files.insert(name.clone(), trace.files(dir));
			let host = trace
				.host(&outside, taken.len() == 1, &mut digests)
				.map_err(|err| format!("{name}: {err}"))?;
			counts.env.insert(
				name.clone(),
				inputs::Env {
					run: trace.env,
					first: trace.first,
					build: build.clone(),
					host,
				},
			);
		}
		counts.counts.insert(name, taken[taken.len() / 2]);
	}
	let mut sizes = inspect::Texts::default();
	for job in &jobs {
		if let Some(name) = &job.expect
			&& counts.counts.contains_key(name)
			&& let Some(size) = sizes.of(job)
		{
			counts.text.insert(name.clone(), size);
		}
	}
	work.remove()?;
	if let Some(wanted) = &options.benchmarks {
		if strict {
			let absent = wanted.absent(counts.counts.keys().chain(&skipped), options.allow_missing)?;
			if !absent.is_empty() {
				report(&absent, matches!(wanted, Benchmarks::Filters(_)))?;
			}
		}
		counts.retain(|name| wanted.contains(name));
	}
	if strict && counts.counts.is_empty() {
		return Err("no benchmark ran".to_owned());
	}
	for name in counts.counts.keys() {
		recorded::distinct(name, &counts.measures(name).unwrap_or_default())?;
	}
	Ok(counts)
}

fn check_repeat_declarations(
	round: usize,
	name: &str,
	expected_self_timed: bool,
	self_timed: bool,
	expected_allocs: Option<bool>,
	allocs: Option<bool>,
) -> Result<(), String> {
	if self_timed != expected_self_timed {
		return Err(format!(
			"count {round} of {name} declared another self_timed scope than its first"
		));
	}
	if allocs != expected_allocs {
		return Err(format!(
			"count {round} of {name} declared another allocation mode than its first"
		));
	}
	Ok(())
}

/// Each measure's median and observed spread, a sample's own spread included.
/// A ratio of counters a sample may leave undefined, as an IPC when no cycle counted, is kept only
/// when every sample defines it. An untouched benchmark counter is zero. Every sample must
/// include all other measures.
pub(crate) fn summarize(samples: &[Vec<Measure>]) -> Result<Vec<Measure>, String> {
	let mut names: Vec<&Measure> = Vec::new();
	for measure in samples.iter().flatten() {
		if !names.iter().any(|first| first.name == measure.name) {
			names.push(measure);
		}
	}
	let mut measures = Vec::new();
	'measure: for first in names {
		let name = &first.name;
		let mut values = Vec::with_capacity(samples.len());
		// The least and most any sample held, its own spread included.
		let mut bounds: Option<(f64, f64)> = None;
		for details in samples {
			match details.iter().find(|other| other.name == *name) {
				Some(other) => {
					recorded::agree(first, other)?;
					values.push(other.value);
					if let Some((least, most)) = other.spread {
						bounds = Some(bounds.map_or((least, most), |(l, m)| (l.min(least), m.max(most))));
					}
				}
				// A counter registers at its first add, so a run that never added to it lacks it.
				None if first.recorded.is_some() => values.push(0.0),
				None if perf::derived(name) => continue 'measure,
				None => return Err(format!("a sample lacks its {name}")),
			}
		}
		values.sort_by(f64::total_cmp);
		let (least, most) = (values[0], values[values.len() - 1]);
		let mut measure = first.clone();
		measure.value = values[values.len() / 2];
		measure.spread = match bounds {
			Some((l, m)) => Some((least.min(l), most.max(m))),
			None => (values.len() > 1).then_some((least, most)),
		};
		measures.push(measure);
	}
	Ok(measures)
}

/// The wanted benchmarks `has` says no benchmark is. Any fails the run unless `allow`, when
/// only all of them does: Kixel Quest reads a benchmark `metrics.json` lacks as unmeasured,
/// never as clean, so a bisect step keeps the suspects it can count.
fn absent<'a>(
	wanted: &'a BTreeSet<String>,
	has: impl Fn(&String) -> bool,
	allow: bool,
	what: &str,
) -> Result<Vec<&'a str>, String> {
	let absent: Vec<&str> = wanted.iter().filter(|name| !has(name)).map(String::as_str).collect();
	if absent.is_empty() || (allow && absent.len() < wanted.len()) {
		Ok(absent)
	} else {
		Err(format!("no benchmark {what} {}", absent.join(", ")))
	}
}

/// Reports the wanted benchmarks a run lacks on stderr, and in the GitHub Actions job's
/// summary when it runs in one.
fn report(absent: &[&str], filters: bool) -> Result<(), String> {
	use std::io::Write;
	let what = if filters { "matches --filter" } else { "is named" };
	eprintln!("swole: no benchmark {what} {}; counted the rest", absent.join(", "));
	let Some(summary) = std::env::var_os("GITHUB_STEP_SUMMARY").filter(|path| !path.is_empty()) else {
		return Ok(());
	};
	let mut text = if filters {
		String::from("swole counted no benchmark matching:\n\n")
	} else {
		String::from("swole counted no benchmark named:\n\n")
	};
	for name in absent {
		text.push_str(&format!("- `{name}`\n"));
	}
	text.push('\n');
	std::fs::OpenOptions::new()
		.append(true)
		.create(true)
		.open(&summary)
		.and_then(|mut file| file.write_all(text.as_bytes()))
		.map_err(|e| format!("cannot write the job summary {}: {e}", Path::new(&summary).display()))
}

/// `sh -c command` in `dir`.
fn shell(command: &str, dir: &Path) -> Command {
	let mut sh = Command::new("sh");
	sh.arg("-c").arg(command).current_dir(dir);
	// A program counts as swole says, so no harness variable of the caller's reaches it.
	protocol::scrub(&mut sh);
	sh
}

/// A temporary file, also removed on early return.
struct ScratchFile<'a> {
	path: &'a Path,
	active: bool,
}

impl<'a> ScratchFile<'a> {
	fn new(path: &'a Path) -> Self {
		Self { path, active: true }
	}

	fn disarm(mut self) {
		self.active = false;
	}
}

impl Drop for ScratchFile<'_> {
	fn drop(&mut self) {
		if self.active {
			let _ = std::fs::remove_file(self.path);
		}
	}
}

/// A new directory for one run's jobs in the tree at `dir`, apart from any other run's, so
/// two runs in one tree never read each other's profiles.
pub(crate) fn work(dir: &Path) -> Result<Work, String> {
	let parent = dir.join("target/swole");
	std::fs::create_dir_all(&parent).map_err(|e| format!("cannot create {}: {e}", parent.display()))?;
	let pid = std::process::id();
	for n in 0.. {
		let work = parent.join(format!("jobs-{pid}-{n}"));
		match std::fs::create_dir(&work) {
			Ok(()) => return Ok(Work::new(work)),
			// Left by an earlier process of the same id that failed.
			Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
			Err(e) => return Err(format!("cannot create {}: {e}", work.display())),
		}
	}
	unreachable!("some name is free")
}

/// A job's output directory. All jobs in a run share ownership of the same scratch tree.
#[derive(Clone)]
struct Work {
	path: PathBuf,
	root: std::sync::Arc<Jobs>,
}

struct Jobs {
	path: PathBuf,
	keep: AtomicBool,
}

impl Work {
	fn new(path: PathBuf) -> Self {
		Self {
			root: std::sync::Arc::new(Jobs {
				path: path.clone(),
				keep: AtomicBool::new(false),
			}),
			path,
		}
	}

	fn job(&self, name: impl AsRef<Path>) -> Self {
		Self {
			path: self.path.join(name),
			root: self.root.clone(),
		}
	}

	/// Only a diagnostic pointing to a job's logs promises to keep them.
	fn kept(&self) -> std::path::Display<'_> {
		self.root.keep.store(true, Ordering::Relaxed);
		self.path.display()
	}

	fn remove(self) -> Result<(), String> {
		self.root.keep.store(true, Ordering::Relaxed);
		std::fs::remove_dir_all(&self.path).map_err(|e| format!("cannot remove {}: {e}", self.display()))
	}
}

impl std::ops::Deref for Work {
	type Target = Path;
	fn deref(&self) -> &Path {
		&self.path
	}
}

impl AsRef<Path> for Work {
	fn as_ref(&self) -> &Path {
		&self.path
	}
}

impl Drop for Jobs {
	fn drop(&mut self) {
		if !*self.keep.get_mut() || lifecycle::interrupted() {
			let _ = std::fs::remove_dir_all(&self.path);
		}
	}
}

/// What zygotes and fresh workers share while a run has both. One lock covers it all, so a worker
/// never misses the wake for work or a CPU returned between its check and its wait.
#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
struct Pool<'a> {
	/// Jobs for fresh workers, including those a zygote returned.
	fresh: VecDeque<(usize, &'a Job)>,
	/// Zygote groups no CPU was free for yet.
	waiting: VecDeque<Vec<(usize, &'a Job)>>,
	cpus: Vec<usize>,
	/// How many zygote threads still hold CPUs, and may still return jobs.
	zygotes: usize,
}

#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
impl<'a> Pool<'a> {
	/// The next job for a fresh worker and the CPU to run it on, once both are free, or `None` when
	/// no job can come or the run failed.
	fn take(pool: &Mutex<Self>, wake: &Condvar, failed: &AtomicBool) -> Option<(usize, &'a Job, usize)> {
		let mut pool = pool.lock().expect("job pool lock");
		loop {
			if failed.load(Ordering::Relaxed) || (pool.zygotes == 0 && pool.fresh.is_empty()) {
				return None;
			}
			if !pool.fresh.is_empty()
				&& let Some(cpu) = pool.cpus.pop()
			{
				let (index, job) = pool.fresh.pop_front().expect("checked above");
				return Some((index, job, cpu));
			}
			pool = wake.wait(pool).expect("job pool lock");
		}
	}
}

/// How many CPUs each zygote group starts with, given how many cases each holds, largest first.
/// Groups share the slots in proportion to the work they carry, so a large target is not squeezed
/// onto one CPU because a few single-case leftovers were queued beside it. A group past the slots
/// gets none, and waits for a running one to hand its own over.
#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
fn group_widths(groups: &[usize], leftover: usize, parallel: usize, cpus: usize) -> Vec<usize> {
	let slots = parallel.min(cpus).max(1);
	let cases = groups.iter().sum::<usize>();
	let mut left = cases
		.saturating_mul(slots)
		.div_ceil((cases + leftover).max(1))
		.max(groups.len().min(slots))
		.min(slots);
	let mut widths = vec![0; groups.len()];
	for width in widths.iter_mut().take(left) {
		*width = 1;
		left -= 1;
	}
	while left > 0 {
		let Some((_, width)) = widths
			.iter_mut()
			.enumerate()
			.filter(|(index, width)| **width < groups[*index])
			.max_by_key(|(index, width)| groups[*index] - **width)
		else {
			break;
		};
		*width += 1;
		left -= 1;
	}
	widths
}

/// Runs each job under SwoleSim, counted by `counter`, `parallel` at once, each in a directory of
/// its own under `work`, and gathers what each measured, in the jobs' order. The returned set
/// names rows that the zygote served in the first pass.
fn run(
	jobs: &[&Job],
	work: &Work,
	parallel: usize,
	counter: &Counter,
	_zygote: bool,
) -> Result<(Vec<Vec<Found>>, BTreeSet<usize>), String> {
	let total = jobs.len();
	let mut results: Vec<(usize, Measured)> = Vec::new();
	let done = AtomicUsize::new(0);
	let failed = AtomicBool::new(false);
	#[cfg_attr(
		not(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu")),
		allow(unused_mut, reason = "only zygote runs on x86-64 Linux")
	)]
	let mut served = BTreeSet::new();
	let pending: Vec<(usize, &Job)> = jobs.iter().copied().enumerate().collect();
	#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
	let pending = {
		let mut pending = pending;
		// A reservation wrapper clears its environment when it re-enters the helper, so mbx runs stay
		// on fresh workers until the reservation protocol can carry a zygote descriptor.
		if _zygote && mbx::scheduler().is_none() {
			let mut grouped = BTreeMap::<OsString, Vec<(usize, &Job)>>::new();
			let mut leftover = Vec::new();
			for &(index, job) in &pending {
				if job.watched() {
					grouped
						.entry(job.command.get_program().to_owned())
						.or_default()
						.push((index, job));
				} else {
					leftover.push((index, job));
				}
			}
			let mut groups = Vec::new();
			let parallel = parallel.max(1);
			for group in grouped.into_values() {
				if group.len() >= 2 {
					groups.push(group);
				} else {
					leftover.extend(group);
				}
			}
			if groups.is_empty() {
				// Keep the ordinary fresh-worker path, which lets the host scheduler choose CPUs.
			} else {
				// Give the largest launch targets the first slots. This keeps a large target from being
				// held to the same narrow width as a collection of tiny targets, while still leaving
				// slots for fresh jobs in the same scope.
				groups.sort_by_key(|group| std::cmp::Reverse(group.len()));
				let mut cpus = crate::cores::performance()?;
				let current = sim_cpu()?;
				if let Some(position) = cpus.iter().position(|&cpu| cpu == current) {
					cpus.rotate_left(position);
				}
				let widths = group_widths(
					&groups.iter().map(Vec::len).collect::<Vec<_>>(),
					leftover.len(),
					parallel,
					cpus.len(),
				);
				cpus.truncate(parallel);
				let mut group_tasks = Vec::new();
				// Groups past the slots wait for a running one to hand over its CPUs.
				let mut waiting = VecDeque::new();
				for (group, width) in groups.into_iter().zip(widths) {
					if width == 0 {
						waiting.push_back(group);
					} else {
						let slots = cpus.drain(..width).collect::<Vec<_>>();
						group_tasks.push((group, slots));
					}
				}
				let task_results = Mutex::new(Vec::<(usize, Measured)>::new());
				let zygote_served = Mutex::new(BTreeSet::new());
				let pool = Mutex::new(Pool {
					fresh: VecDeque::from(leftover),
					waiting,
					cpus,
					zygotes: group_tasks.len(),
				});
				let wake = Condvar::new();
				let done = &done;
				std::thread::scope(|scope| {
					for (group, slots) in group_tasks {
						let task_results = &task_results;
						let zygote_served = &zygote_served;
						let pool = &pool;
						let wake = &wake;
						let failed = &failed;
						scope.spawn(move || {
							let mut next = Some(group);
							while let Some(group) = next {
								let mut local = Vec::new();
								let mut fallback = Vec::new();
								match swolesim::batch(&group, work, &slots, &counter.probe.cpu) {
									Ok(batch) => {
										if !batch.found.is_empty() {
											eprintln!("swole: zygote served {} cases", batch.found.len());
										}
										for (index, found) in batch.found {
											zygote_served.lock().expect("zygote results lock").insert(index);
											let job = group
												.iter()
												.find(|(candidate, _)| *candidate == index)
												.expect("zygote result belongs to its group")
												.1;
											let finished = done.fetch_add(1, Ordering::Relaxed) + 1;
											eprintln!(
												"swole: [{finished}/{total}] {}: {} benchmark(s), {} instructions",
												job.label,
												found.len(),
												found.iter().map(|row| row.count).sum::<u64>()
											);
											local.push((index, Ok(found)));
										}
										fallback.extend(
											group
												.iter()
												.filter(|(index, _)| batch.remaining.contains(index))
												.copied(),
										);
									}
									Err(error) if error == "zygote fallback" => fallback = group,
									Err(error) => {
										failed.store(true, Ordering::Relaxed);
										local.push((group[0].0, Err(error)));
									}
								}
								task_results.lock().expect("zygote results lock").extend(local);
								let mut pool = pool.lock().expect("job pool lock");
								pool.fresh.extend(fallback);
								next = if failed.load(Ordering::Relaxed) {
									None
								} else {
									pool.waiting.pop_front()
								};
								if next.is_none() {
									pool.cpus.extend(&slots);
									pool.zygotes -= 1;
								}
								wake.notify_all();
							}
						});
					}
					// Keep a full-width set of workers alive while groups are running. A group can
					// return many fallback cases after the initial queue was drained, and those cases
					// must not be serialized through the one leftover worker that happened to exist at
					// setup time.
					for _ in 0..parallel {
						let task_results = &task_results;
						let pool = &pool;
						let wake = &wake;
						let failed = &failed;
						scope.spawn(move || {
							while let Some((index, job, cpu)) = Pool::take(pool, wake, failed) {
								let started = Instant::now();
								let dir = work.job(index.to_string());
								let result = swolesim::count(job, &dir, cpu, &counter.probe.cpu);
								let finished = done.fetch_add(1, Ordering::Relaxed) + 1;
								match &result {
									Ok(measured) => eprintln!(
										"swole: [{finished}/{total}] {}: {} benchmark(s), {} instructions, {:.1}s",
										job.label,
										measured.len(),
										measured.iter().map(|found| found.count).sum::<u64>(),
										started.elapsed().as_secs_f64()
									),
									Err(_) => failed.store(true, Ordering::Relaxed),
								}
								task_results.lock().expect("zygote results lock").push((index, result));
								pool.lock().expect("job pool lock").cpus.push(cpu);
								wake.notify_all();
							}
						});
					}
				});
				results.extend(task_results.into_inner().expect("zygote results lock"));
				served.extend(zygote_served.into_inner().expect("zygote results lock"));
				pending = pool.into_inner().expect("job pool lock").fresh.into_iter().collect();
			}
		}
		pending
	};
	let workers_count = parallel.min(pending.len());
	let queue = Mutex::new(pending.into_iter());
	let fresh: Vec<(usize, Measured)> = std::thread::scope(|scope| {
		let workers: Vec<_> = (0..workers_count)
			.map(|_| {
				scope.spawn(|| {
					let mut results = Vec::new();
					// A failure stops what has not started, since the run fails anyway.
					while !failed.load(Ordering::Relaxed) {
						let Some((index, job)) = queue.lock().expect("the queue's lock is never poisoned").next()
						else {
							break;
						};
						let started = Instant::now();
						let dir = work.job(index.to_string());
						// The one CPU a `sim` job's processes run on: wherever the scheduler put this
						// worker, so jobs of this run and of runs beside it spread as it spreads them.
						let cpu = match sim_cpu() {
							Ok(cpu) => cpu,
							Err(err) => {
								failed.store(true, Ordering::Relaxed);
								results.push((index, Err(err)));
								break;
							}
						};
						#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
						let result = swolesim::count(job, &dir, cpu, &counter.probe.cpu);
						// `sim`'s setup refuses such a host first.
						#[cfg(not(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu")))]
						let result: Measured = {
							let _ = (&dir, cpu, counter);
							Err(SIM_HOST.to_owned())
						};
						let finished = done.fetch_add(1, Ordering::Relaxed) + 1;
						match &result {
							Ok(measured) => eprintln!(
								"swole: [{finished}/{total}] {}: {} benchmark(s), {} instructions, {:.1}s",
								job.label,
								measured.len(),
								measured.iter().map(|found| found.count).sum::<u64>(),
								started.elapsed().as_secs_f64()
							),
							Err(_) => failed.store(true, Ordering::Relaxed),
						}
						results.push((index, result));
					}
					results
				})
			})
			.collect();
		workers
			.into_iter()
			.flat_map(|worker| worker.join().expect("a job's thread panicked"))
			.collect()
	});
	results.extend(fresh);
	results.sort_by_key(|(index, _)| *index);
	let mut found = Vec::new();
	let mut errors = Vec::new();
	for (_, result) in results {
		match result {
			Ok(measured) => found.push(measured),
			Err(err) => errors.push(err),
		}
	}
	if !errors.is_empty() {
		return Err(errors.join("\n"));
	}
	Ok((found, served))
}

#[cfg_attr(not(unix), allow(dead_code, reason = "only bench pads a launch, on Unix"))]
/// The prefix of the variables [`pad`] fills.
const PAD: &str = "SWOLE_PAD_";

#[cfg_attr(not(unix), allow(dead_code, reason = "only bench pads a launch, on Unix"))]
/// How many variables [`pad`] fills: a fixed number, so the count of pointers is fixed too, and
/// enough that none passes the 128 KiB Linux takes in one.
const PADS: usize = 16;

#[cfg_attr(not(unix), allow(dead_code, reason = "only bench pads a launch, on Unix"))]
/// How far a program's initial stack pointer sits below its strings, as the kernel lays them out:
/// each argument and variable with its NUL, the program's path once more for `AT_EXECFN`, and a
/// pointer for each argument and variable. The rest it adds is the same for every job.
fn launch(env: &BTreeMap<OsString, OsString>, args: &[&OsStr]) -> usize {
	let strings = args.iter().map(|arg| arg.as_encoded_bytes().len() + 1).sum::<usize>()
		+ args.first().map_or(0, |program| program.as_encoded_bytes().len() + 1)
		+ env
			.iter()
			.map(|(key, value)| key.as_encoded_bytes().len() + value.as_encoded_bytes().len() + 2)
			.sum::<usize>();
	strings + 8 * (args.len() + env.len())
}

#[cfg_attr(not(unix), allow(dead_code, reason = "only bench pads a launch, on Unix"))]
/// Adds [`PADS`] variables to `env`, sized so the job's arguments and environment take `size`
/// bytes, so its initial stack, and every address its time could depend on, sits at the same
/// place however long the checkout's path is or however large the host's environment.
fn pad(env: &mut BTreeMap<OsString, OsString>, args: &[&OsStr], size: usize) -> Result<(), String> {
	env.retain(|key, _| !key.as_encoded_bytes().starts_with(PAD.as_bytes()));
	let name = |i: usize| format!("{PAD}{i:02}");
	// Each variable's name, `=`, NUL, and pointer.
	let used = launch(env, args) + (0..PADS).map(|i| name(i).len() + 2 + 8).sum::<usize>();
	let fill = size.checked_sub(used).ok_or(format!(
		"its arguments and environment take {used} bytes, more than the {size} swole pads every job's to"
	))?;
	for i in 0..PADS {
		let size = fill / PADS + usize::from(i < fill % PADS);
		env.insert(name(i).into(), "x".repeat(size).into());
	}
	Ok(())
}

/// Fails unless the stack limit `limits` (`/proc/self/limits`) gives `exec` room for a padded
/// launch: Linux takes arguments and environment up to a quarter of the limit, at most 6 MiB.
#[cfg(any(test, target_os = "linux"))]
fn fits(limits: &str, launch: usize) -> Result<(), String> {
	let soft = limits
		.lines()
		.find_map(|line| line.strip_prefix("Max stack size"))
		.and_then(|rest| rest.split_whitespace().next())
		.ok_or("/proc/self/limits names no stack limit")?;
	let room = match soft {
		"unlimited" => 6 << 20,
		bytes => (bytes
			.parse::<usize>()
			.map_err(|_| format!("cannot read the stack limit {bytes}"))?
			/ 4)
		.min(6 << 20),
	};
	if room < launch {
		return Err(format!(
			"the stack limit (ulimit -s) leaves exec {} KiB for a job's arguments and environment, less than the {} KiB a \
			 padded job's launch takes: raise it to at least {} KiB",
			room / 1024,
			launch / 1024,
			4 * launch / 1024
		));
	}
	Ok(())
}

/// One benchmark a job measured.
struct Found {
	name: String,
	/// Its instructions.
	count: u64,
	/// Whether the process had another thread beside it.
	threaded: bool,
	/// Whether it times itself, so its count spans more than its own clock does.
	self_timed: bool,
	/// The loaded libc identity reported by the benchmark process on Linux.
	libc: Option<String>,
	/// Every measure of it, its count's among them.
	details: Vec<Measure>,
	/// What each of its calls processes, as the process that counted it declared.
	throughput: Option<metrics::Throughput>,
	/// What its allocation pass found, when the round ran one.
	allocs: Option<heap::Allocs>,
	/// The self cost of each function that ran.
	functions: profile::Functions,
	/// Each function's callers.
	callers: profile::Callers,
	/// The stacks its allocations came from.
	stacks: sites::Stacks,
	/// What its processes read of the host.
	inputs: inputs::Trace,
}

/// What one job measured, or why it failed.
type Measured = Result<Vec<Found>, String>;

/// The variable that names the libraries a process loads first: macOS inserts with dyld's.
const PRELOAD: &str = if cfg!(target_os = "macos") {
	"DYLD_INSERT_LIBRARIES"
} else {
	"LD_PRELOAD"
};

/// The whole environment `command` launches with: this process's, as `command` changes it.
pub(crate) fn launched(command: &Command) -> BTreeMap<OsString, OsString> {
	let mut env: BTreeMap<OsString, OsString> = std::env::vars_os().collect();
	for (key, value) in command.get_envs() {
		// Windows names variables case-insensitively, so `PATH` replaces an inherited `Path`, which
		// would otherwise sort after it and win once the map is applied.
		#[cfg(windows)]
		env.retain(|inherited, _| !inherited.eq_ignore_ascii_case(key));
		match value {
			Some(value) => env.insert(key.to_owned(), value.to_owned()),
			None => env.remove(key),
		};
	}
	env
}

/// The whole environment `command` launches with, with `preload` first in `LD_PRELOAD`.
pub(crate) fn environment(command: &Command, preload: &Path) -> BTreeMap<OsString, OsString> {
	let mut env = launched(command);
	// First, so its hooks stand in front of any other preload's.
	let mut preloads = preload.as_os_str().to_owned();
	if let Some(others) = env.get(OsStr::new(PRELOAD)).filter(|others| !others.is_empty()) {
		preloads.push(":");
		preloads.push(others);
	}
	env.insert(PRELOAD.into(), preloads);
	env
}

/// The CPU a `sim` count started now is pinned to, so a benchmark that sizes its work by the CPUs
/// it may use counts the same on every host. Keep a performance-core caller where possible, and
/// choose one of those cores when the scheduler started this thread on an efficiency core.
pub(crate) fn sim_cpu() -> Result<usize, String> {
	#[cfg(target_os = "linux")]
	{
		unsafe extern "C" {
			fn sched_getcpu() -> i32;
		}
		// SAFETY: it takes nothing.
		let current = unsafe { sched_getcpu() };
		let current = usize::try_from(current)
			.map_err(|_| format!("cannot find the CPU swole runs on: {}", std::io::Error::last_os_error()))?;
		let performance = cores::performance()?;
		if performance.contains(&current) {
			return Ok(current);
		}
		crate::perf::with_affinity(&performance, || {
			// SAFETY: it takes nothing.
			let cpu = unsafe { sched_getcpu() };
			usize::try_from(cpu)
				.map_err(|_| format!("cannot find the CPU swole runs on: {}", std::io::Error::last_os_error()))
		})
	}
	#[cfg(not(target_os = "linux"))]
	Err("sim pins its counts to a CPU on Linux alone".to_owned())
}

/// Writes an executable script at `path` from a child process, so this process never holds a
/// writable descriptor to it: a process another test thread forks meanwhile would keep one until
/// it execs, and running the script then fails with `ETXTBSY`.
#[cfg(all(test, unix))]
fn script(path: &Path, text: &str) {
	use std::io::Write;
	let mut child = Command::new("sh")
		.args(["-c", "cat > \"$1\" && chmod 755 \"$1\"", "sh"])
		.arg(path)
		.stdin(std::process::Stdio::piped())
		.spawn()
		.unwrap();
	child.stdin.take().unwrap().write_all(text.as_bytes()).unwrap();
	assert!(child.wait().unwrap().success(), "cannot write {}", path.display());
}

#[cfg(test)]
mod tests {
	use super::*;

	/// Every group and leftover finds a CPU, whatever `--jobs` asks past the cores there are.
	#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
	#[test]
	fn zygote_groups_share_the_cpus_there_are() {
		// Eight jobs on four performance cores: the first group used to take all four.
		assert_eq!(group_widths(&[10, 10], 0, 8, 4), [2, 2]);
		assert_eq!(group_widths(&[10, 4, 2], 0, 16, 4), [2, 1, 1]);
		assert_eq!(group_widths(&[10, 10], 20, 64, 8), [2, 2]);
		assert_eq!(group_widths(&[3, 2, 2], 0, 1, 8), [1, 0, 0]);
		for cpus in 1..=6 {
			for parallel in 1..=12 {
				for first in 2..=9 {
					for second in 2..=first {
						for leftover in 0..=9 {
							let groups = [first, second];
							let widths = group_widths(&groups, leftover, parallel, cpus);
							let slots = parallel.min(cpus);
							let used: usize = widths.iter().sum();
							let case = format!("{groups:?} + {leftover}, {parallel} jobs on {cpus} CPUs: {widths:?}");
							assert!((1..=slots).contains(&used), "{case}");
							assert!(
								widths.iter().zip(groups).all(|(&width, cases)| width <= cases),
								"{case}"
							);
							assert_eq!(widths.iter().all(|&width| width > 0), slots >= 2, "{case}");
							// Jobs past the cores change nothing.
							assert_eq!(widths, group_widths(&groups, leftover, slots, cpus), "{case}");
						}
					}
				}
			}
		}
	}

	#[cfg(unix)]
	struct TestDir(PathBuf);

	#[cfg(unix)]
	impl TestDir {
		fn new(path: PathBuf) -> Self {
			Self(path)
		}
	}

	#[cfg(unix)]
	impl Drop for TestDir {
		fn drop(&mut self) {
			let _ = std::fs::remove_dir_all(&self.0);
		}
	}

	#[test]
	fn version_flags_are_commands() {
		let run = |args: &[&str]| cli(&args.iter().map(|arg| (*arg).to_owned()).collect::<Vec<_>>());
		for flag in ["--version", "-V"] {
			assert_eq!(run(&[flag]), Ok(()));
			assert_eq!(run(&[flag, "--help"]), Ok(()));
		}
		assert_eq!(run(&["--versions"]), Err(usage::SWOLE.to_owned()));
	}

	#[cfg(windows)]
	#[test]
	fn launched_overrides_a_variable_in_any_case() {
		let mut command = Command::new("swole");
		command.env("pATh", "override").env_remove("sYSTEMrOOT");
		let env = launched(&command);
		let named = |name: &str| {
			env.iter()
				.filter(|(key, _)| key.eq_ignore_ascii_case(name))
				.map(|(_, value)| value.as_os_str())
				.collect::<Vec<_>>()
		};
		assert_eq!(named("Path"), [OsStr::new("override")]);
		assert!(named("SystemRoot").is_empty());
	}

	#[cfg(target_os = "linux")]
	pub(super) fn harness_job(command: Command) -> Job {
		Job {
			label: "fixture".to_owned(),
			command,
			expect: Some("fixture".to_owned()),
			build: Default::default(),
			owned: Default::default(),
			scratch: Default::default(),
			rustflags: Default::default(),
		}
	}

	#[test]
	fn a_ratio_some_sample_leaves_undefined_drops_but_a_counter_fails() {
		let split = |value| Measure::new("IPC:u", value, "instructions/cycle");
		let counter = |value| Measure::new("cycles:u", value, "events");
		// Whichever round counted no cycle, the ratio goes and the counter stays.
		for samples in [
			vec![
				vec![counter(1.0)],
				vec![counter(2.0), split(5.0)],
				vec![counter(3.0), split(6.0)],
			],
			vec![
				vec![counter(1.0), split(5.0)],
				vec![counter(2.0)],
				vec![counter(3.0), split(6.0)],
			],
		] {
			let measures = summarize(&samples).unwrap();
			assert_eq!(measures.len(), 1);
			assert_eq!(measures[0].name, "cycles:u");
			assert_eq!(measures[0].spread, Some((1.0, 3.0)));
		}
		assert!(summarize(&[vec![counter(1.0), split(5.0)], vec![split(6.0)]]).is_err());
		// A lone sample that is itself a spread stays one, and widens a median of several.
		let spread = |value, spread| Measure {
			spread,
			..Measure::new("turns", value, "count")
		};
		let lone = summarize(&[vec![spread(5.0, Some((3.0, 5.0)))]]).unwrap();
		assert_eq!(lone[0].spread, Some((3.0, 5.0)));
		let several = summarize(&[vec![spread(5.0, Some((3.0, 5.0)))], vec![spread(4.0, None)]]).unwrap();
		assert_eq!(several[0].spread, Some((3.0, 5.0)));
		assert_eq!(summarize(&[vec![spread(5.0, None)]]).unwrap()[0].spread, None);
	}

	#[test]
	fn repeated_counts_reject_self_timed_and_allocation_mode_changes() {
		let self_timed = check_repeat_declarations(2, "bench", true, false, Some(true), Some(true)).unwrap_err();
		assert!(self_timed.contains("self_timed"), "{self_timed}");
		let allocs = check_repeat_declarations(2, "bench", false, false, Some(true), Some(false)).unwrap_err();
		assert!(allocs.contains("allocation mode"), "{allocs}");
		assert!(check_repeat_declarations(2, "bench", true, true, Some(false), Some(false)).is_ok());
	}

	#[test]
	fn a_list_holds_one_name_a_line() {
		let wanted = names("a::b\n\n  c[1]  \na::b\n");
		assert_eq!(wanted.into_iter().collect::<Vec<_>>(), ["a::b", "c[1]"]);
	}

	#[test]
	fn allowing_absent_names_fails_only_when_all_are() {
		let wanted = Benchmarks::Exact(names("a\nb\n"));
		assert_eq!(wanted.absent(names("a\nb").iter(), false), Ok(vec![]));
		assert!(wanted.absent(names("a").iter(), false).is_err());
		assert_eq!(wanted.absent(names("a").iter(), true), Ok(vec!["b"]));
		assert_eq!(
			wanted.absent(names("").iter(), true),
			Err("no benchmark is named a, b".to_owned())
		);
	}

	#[test]
	fn refuses_a_stack_limit_too_small_to_pad_under() {
		let limits = |soft: &str| format!("Limit Soft Limit Hard Limit Units\nMax stack size {soft} unlimited bytes\n");
		let launch = 960 * 1024;
		assert!(fits(&limits("8388608"), launch).is_ok());
		assert!(fits(&limits("unlimited"), launch).is_ok());
		assert!(fits(&limits("2097152"), launch).unwrap_err().contains("ulimit -s"));
		assert!(fits("Max open files 1024 1024 files\n", launch).is_err());
		assert!(fits(&limits("4194304"), launch).is_ok());
	}

	#[test]
	fn pads_every_launch_to_one_size() {
		let env = |pairs: &[(&str, &str)]| -> BTreeMap<OsString, OsString> {
			pairs.iter().map(|(key, value)| (key.into(), value.into())).collect()
		};
		let mut short = env(&[("CARGO_MANIFEST_DIR", "/a/rs/net"), ("SWOLE_PAD_03", "stale")]);
		let mut long = env(&[
			("CARGO_MANIFEST_DIR", "/a/much/longer/checkout/rs/net"),
			("GITHUB_REF", "refs/heads/kixel-bisect/1/abc"),
		]);
		const LAUNCH: usize = 960 * 1024;
		pad(&mut short, &[OsStr::new("/a/bench"), OsStr::new("--bench")], LAUNCH).unwrap();
		pad(&mut long, &[OsStr::new("/a/much/longer/checkout/bench")], LAUNCH).unwrap();
		assert_eq!(launch(&short, &[OsStr::new("/a/bench"), OsStr::new("--bench")]), LAUNCH);
		assert_eq!(launch(&long, &[OsStr::new("/a/much/longer/checkout/bench")]), LAUNCH);
		assert_eq!(short.len(), 1 + PADS);
		let mut huge = env(&[("BIG", &"x".repeat(LAUNCH))]);
		assert!(pad(&mut huge, &[OsStr::new("/a/bench")], LAUNCH).is_err());
	}

	#[test]
	#[cfg(unix)]
	fn launches_every_executable_through_one_length_of_path() {
		let root = std::env::temp_dir().join(format!("swole-launch-test-{}", std::process::id()));
		let _root_guard = TestDir::new(root.clone());
		let short = root.join("a");
		let long = root.join("a/much/longer/checkout/target/release/deps");
		std::fs::create_dir_all(&long).unwrap();
		let mut paths = Vec::new();
		for dir in [&short, &long] {
			let exe = dir.join("bench");
			script(&exe, "#!/bin/sh\nprintf %s \"$0\"\n");
			let mut relative = Command::new("./bench");
			relative.current_dir(dir);
			let mut searched = Command::new("bench");
			searched.env("PATH", format!("/nonexistent:{}", dir.display()));
			for command in [Command::new(&exe), relative, searched] {
				let launch = Launch::new(&command, &BTreeMap::new()).unwrap();
				assert!(!std::fs::symlink_metadata(&launch.path).unwrap().is_symlink());
				assert_eq!(std::fs::read(&launch.path).unwrap(), std::fs::read(&exe).unwrap());
				assert_eq!(launch.path.file_name().unwrap(), "bench");
				// SwoleSim shows the guest one path as long as every launch's, which no launch is at.
				assert_eq!(launch.shown(), Path::new("/tmp/swole-0000000000000000/bench"));
				assert_eq!(launch.shown().as_os_str().len(), launch.path.as_os_str().len());
				let out = launch.command(&command).output().unwrap();
				assert_eq!(out.stdout, launch.path.as_os_str().as_encoded_bytes());
				paths.push(launch.path.clone());
				let dir = launch.dir.clone();
				drop(launch);
				assert!(!dir.exists());
			}
		}
		assert!(paths.iter().all(|path| path.starts_with("/tmp")));
		assert!(
			paths
				.iter()
				.all(|path| path.as_os_str().len() == paths[0].as_os_str().len())
		);
		let link = short.join("linked");
		std::os::unix::fs::symlink("bench", &link).unwrap();
		let launch = Launch::new(&Command::new(&link), &BTreeMap::new()).unwrap();
		assert_eq!(launch.path.file_name().unwrap(), "linked");
		assert!(!std::fs::symlink_metadata(&launch.path).unwrap().is_symlink());
		assert_eq!(
			launch.command(&Command::new(&link)).output().unwrap().stdout,
			launch.path.as_os_str().as_encoded_bytes()
		);
		drop(launch);
		let mut missing = Command::new("bench");
		missing.env("PATH", "/nonexistent");
		assert!(Launch::new(&missing, &BTreeMap::new()).is_err());
	}

	/// Each loader search entry under a directory the build owns becomes a link of one length to
	/// it, in its place, whatever the build's path; any other entry stays as it is.
	#[test]
	#[cfg(unix)]
	fn links_the_build_s_library_directories_at_one_length() {
		let root = std::env::temp_dir().join(format!("swole-launch-libraries-{}", std::process::id()));
		let _root_guard = TestDir::new(root.clone());
		let mut paths = Vec::new();
		let mut series = Vec::new();
		for target in ["t", "a/much/longer/target/directory"] {
			let profile = root.join(target).join("release");
			let out = profile.join("build/a-0123/out");
			std::fs::create_dir_all(&out).unwrap();
			std::fs::write(out.join("liba.so"), "a").unwrap();
			let owned = BTreeMap::from([(profile.clone(), "profile/release".to_owned())]);
			let mut command = Command::new("true");
			let missing = profile.join("missing");
			command.env(
				LIBRARY_PATH,
				format!(
					"{}:/usr/lib:{};{}:{}/$LIB",
					out.display(),
					missing.display(),
					profile.join("deps").display(),
					profile.display()
				),
			);
			let launch = Launch::new(&command, &owned).unwrap();
			let launched = launched(&launch.command(&command));
			let value = launched[OsStr::new(LIBRARY_PATH)].to_str().unwrap();
			let dir = launch.dir.display();
			assert_eq!(
				value,
				format!(
					"{dir}/.lib/0:/usr/lib:{dir}/.lib/2;{dir}/.lib/3:{}/$LIB",
					profile.display()
				)
			);
			assert_eq!(
				launch.library_path_read().unwrap().traced,
				inputs::traced_hash(value.as_bytes())
			);
			// A read labels its series by the entries the caller gave, not by where the build is.
			for user in ["/usr/lib", "/opt/sdk/lib"] {
				let mut command = Command::new("true");
				command.env(LIBRARY_PATH, format!("{}:{user}", out.display()));
				series.push((
					user,
					Launch::new(&command, &owned)
						.unwrap()
						.library_path_read()
						.unwrap()
						.series,
				));
			}
			let entries: Vec<_> = value.split([':', ';']).map(PathBuf::from).collect();
			// The loader finds what the directory holds, and nothing where it held nothing.
			assert_eq!(std::fs::read(entries[0].join("liba.so")).unwrap(), b"a");
			assert!(!entries[2].exists());
			// All but the token-bearing entry, which names the profile's path as given.
			paths.push(value.len() - profile.as_os_str().len());
			let dir = launch.dir.clone();
			drop(launch);
			assert!(!dir.exists());
			assert!(out.join("liba.so").exists());
		}
		assert_eq!(paths[0], paths[1]);
		assert_eq!(series[0], series[2]);
		assert_eq!(series[1], series[3]);
		assert_ne!(series[0].1, series[1].1);
	}

	/// Copies made and run while other threads make and run theirs, as parallel `sim` jobs do:
	/// a copy swole wrote itself beside forking threads would fail such an exec with `ETXTBSY`.
	#[test]
	#[cfg(target_os = "linux")]
	fn runs_copies_made_while_other_threads_fork() {
		// `true` from a root-owned directory, such as a Nix store's or `/usr/bin`, copies rather than
		// links under `fs.protected_hardlinks`; one on `/dev/shm` copies across filesystems. Named
		// `true` still, which a multi-call `true`, such as Nix's coreutils, reads.
		let dir = Path::new("/dev/shm").join(format!("swole-launch-copy-{}", std::process::id()));
		let _dir_guard = TestDir::new(dir.clone());
		std::fs::create_dir_all(&dir).unwrap();
		let shm = dir.join("true");
		std::fs::copy(executable(&Command::new("true")).unwrap(), &shm).unwrap();
		let commands = [Command::new("true"), Command::new(&shm)];
		std::thread::scope(|scope| {
			for _ in 0..8 {
				scope.spawn(|| {
					for _ in 0..200 {
						for command in &commands {
							let launch = Launch::new(command, &BTreeMap::new()).unwrap();
							let original = std::fs::canonicalize(executable(command).unwrap()).unwrap();
							assert_eq!(std::fs::read(&launch.path).unwrap(), std::fs::read(&original).unwrap());
							assert!(launch.command(command).status().unwrap().success());
							let dir = launch.dir.clone();
							drop(launch);
							assert!(!dir.exists());
						}
					}
				});
			}
		});
	}

	#[test]
	fn options_keep_programs_and_cargo_args_apart() {
		let args = |list: &[&str]| list.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
		let parse = |list: &[&str], mode| {
			let given = args(list);
			Options::parse(&given, mode).map(|(base, options)| (base.map(str::to_owned), options))
		};
		let sim = |list: &[&str]| parse(list, Mode::Sim);
		let (base, options) = sim(&["--jobs", "3", "--", "-p", "net", "--features", "x"]).unwrap();
		assert_eq!(base, None);
		assert_eq!(options.jobs, Some(3));
		assert_eq!(options.cargo, ["-p", "net", "--features", "x"]);
		let cargo = sim(&["--", "--json"]).unwrap();
		assert!(!cargo.1.json);
		assert_eq!(cargo.1.cargo, ["--json"]);
		assert!(sim(&["--json"]).unwrap().1.json);
		assert!(Options::parse(&args(&["--json", "--out", "m.json"]), Mode::Sim).is_ok());
		assert!(sim(&["--program", "a", "--", "-p", "net"]).is_err());
		for selector in [&["-p", "net"][..], &["--bench=x"], &["--all-features"]] {
			let err = sim(&[&["--program", "a"], selector].concat()).err().unwrap();
			assert!(err.starts_with("cargo bench args are for a Cargo workspace's"), "{err}");
		}
		assert!(sim(&["--build", "make"]).is_err());
		assert!(sim(&["--jobs", "0"]).is_err());
		assert!(sim(&["--jobs"]).is_err());
		let err = match Options::parse(&args(&["--benchmarks", "-", "--benchmarks", "-"]), Mode::Sim) {
			Err(err) => err,
			Ok(_) => panic!("repeated stdin selector was accepted"),
		};
		assert_eq!(err, "--benchmarks - may be given only once");
		let empty = std::env::temp_dir().join(format!("swole-empty-benchmarks-{}", std::process::id()));
		let _empty_guard = ScratchFile::new(&empty);
		std::fs::write(&empty, "\n  \t\n").unwrap();
		let err = match Options::parse(&args(&["--benchmarks", empty.to_str().unwrap()]), Mode::Sim) {
			Err(err) => err,
			Ok(_) => panic!("empty benchmark file was accepted"),
		};
		assert!(err.contains("--benchmarks") && err.contains("is empty"), "{err}");
		assert!(sim(&["--frobnicate"]).is_err());
		assert!(sim(&["--allow-missing"]).is_err());
		// A sim count writes its own host's series, but no compare writes any.
		assert!(sim(&["--out", "m.json"]).is_ok());
		assert!(sim(&["main", "--out", "m.json"]).is_err());
		assert!(parse(&["main", "--out", "m.json"], Mode::Bench).is_ok());
		assert!(parse(&["--program", "a"], Mode::Bench).is_err());
		assert!(parse(&["--jobs", "2"], Mode::Bench).is_err());
	}

	#[test]
	fn a_base_and_selectors_go_in_any_order() {
		let args = |list: &[&str]| list.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
		for mode in [Mode::Sim, Mode::Bench] {
			for given in [
				&["main", "-p", "a", "--bench=x", "--", "--locked"][..],
				&["-p", "a", "main", "--bench=x", "--", "--locked"],
				&["-p", "a", "--bench=x", "main", "--", "--locked"],
			] {
				let given = args(given);
				let (base, options) = Options::parse(&given, mode).unwrap();
				assert_eq!(base, Some("main"), "{given:?}");
				assert_eq!(options.cargo, ["-p", "a", "--bench=x", "--locked"], "{given:?}");
			}
			// A selector's value is no base, an option's value no selector, and a second base unknown.
			assert_eq!(Options::parse(&args(&["-p", "a"]), mode).unwrap().0, None);
			let given = args(&["--report", "-p"]);
			let (_, options) = Options::parse(&given, mode).unwrap();
			assert!(options.report == Some("-p".into()) && options.cargo.is_empty());
			let err = Options::parse(&args(&["main", "-p", "a", "dev"]), mode).err().unwrap();
			assert!(err.starts_with("unknown argument dev\n"), "{err}");
		}
	}
}
