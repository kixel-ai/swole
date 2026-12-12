//! swole: counts each benchmark's instructions natively with Linux perf counters (`quick`) or
//! under stock Valgrind, simulating its caches and branches (`sim`), one process a job, in parallel, and times each by wall clock with
//! every counter the host allows (`bench`), alone or beside a base commit's.

#![cfg(swole_supported)]

mod attribution;
#[cfg_attr(
	not(target_os = "linux"),
	allow(dead_code, reason = "elsewhere it neither profiles nor traces")
)]
mod bench;
mod bench_builds;
mod bisect;
mod callgrind;
mod cargo;
mod check;
mod compare;
#[cfg(target_os = "linux")]
mod cores;
mod diagnose;
mod doctor;
#[cfg(any(windows, test))]
mod etw;
/// No host but Linux leases a core.
#[cfg(not(target_os = "linux"))]
mod cores {
	pub enum Reservation {}

	pub struct Spread {
		pub cpus: Vec<usize>,
	}

	impl Reservation {
		pub fn cpu(&self) -> usize {
			match *self {}
		}

		pub fn governor(&self) -> &str {
			match *self {}
		}

		pub fn spread(&self) -> Result<Spread, String> {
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
mod fingerprint;
mod heap;
mod hot;
#[cfg(windows)]
mod inject;
mod inputs;
mod inspect;
#[cfg(unix)]
mod mbx;
mod metrics;
mod noise;
#[cfg_attr(
	not(target_os = "linux"),
	allow(dead_code, reason = "elsewhere it only says the host traces nothing")
)]
mod offcpu;
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
mod patch;
#[cfg_attr(
	not(target_os = "linux"),
	allow(dead_code, reason = "elsewhere it only says the host has no perf counters")
)]
mod perf;
mod preload;
#[cfg_attr(not(target_os = "linux"), allow(dead_code, reason = "elsewhere nothing profiles"))]
mod profile;
mod recorded;
#[cfg_attr(windows, allow(dead_code, reason = "Windows cannot reuse measured counts"))]
mod reuse;
mod scaling;
mod shard;
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
mod sim_cache;
mod sites;
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
mod swolesim;
#[cfg(unix)]
mod task_cache;
#[cfg(unix)]
mod test;
mod timing;
#[cfg(windows)]
mod windows;

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Instant;

use fingerprint::{Fingerprint, Native};

/// The hidden argument that runs this executable as the fingerprint's CPU probe.
const PROBE: &str = "__cpu";

/// The hidden argument that runs this executable as [`write_patched`]'s child.
#[cfg(unix)]
const PATCH: &str = "__patch";

const USAGE: &str = "\
usage: swole quick [<base>] [options] [-- cargo bench args...]
       swole sim [<base>] [options] [-- cargo bench args...]
       swole bench [<base>] [options] [-- cargo bench args...]
       swole inspect [--native] <benchmark> [<base>] [-- cargo bench args...]
       swole bisect <good> <bad> [--mode quick|sim] [options] [-- cargo bench args...]
       swole list [-- cargo bench args...]
       swole test [<filter>...] [options] [-- cargo test args...]
       swole check [options] [-- cargo test args...]
       swole fingerprint quick|sim|bench
       swole doctor [--json]

quick counts each benchmark once, natively, with this host's perf counters, and with <base>
again to learn its noise; sim counts each under Valgrind, the same on any host that shares its
fingerprint; bench times each by wall clock, with every perf counter this host allows. With
<base>, a commit, each measures <base> too, in a worktree of its own under ~/.cache/swole, and
prints each change. test runs the workspace's tests instead (swole test --help), and check
builds and lints them as test does without running any (swole check --help). doctor
reports what this host lets swole measure and test, and how to grant what it lacks; a run this
host limits prints a `hint:` line naming each limit (swole doctor --help).

inspect runs one benchmark under Valgrind (Linux, with objdump) and prints its hottest source
lines and functions, each function's code size, and annotated disassembly, or with <base> what
changed from it. <benchmark> is a name, or any part of one that names only one. With --native,
it instead samples the benchmark's calls on this host, aiming for 20,000 samples within 10 s,
with precise cycles (Intel PEBS, or AMD IBS op weighted by each op's latency) and prints each
function's, line's, and instruction's share, which can move with load; it takes no <base>.

bisect finds the first commit on <bad>'s first-parent history after <good> that counts as <bad>
does, for the headline that rose most between them (or of the benchmarks --benchmarks names), in
one cached worktree whose build products stay warm between steps, counting as sim unless --mode
says quick. It assumes the history crosses from good to bad once.

Benchmarks are the Cargo workspace's, written with swole's harness, or for sim, CodSpeed's
compatibility crates, unless --program names them. list builds them and prints each one's
name a line, as --benchmarks reads them. CodSpeed targets run their benchmarks to list them.

options:
  --benchmarks <file>  measure only the benchmarks it names, one a line; any it names that no
                       benchmark has, or that only the host and not sim's Valgrind lists, fails
                       the run
  --allow-missing      with --benchmarks, report each name no benchmark has and measure the
                       rest, failing only when none is there, as a bisect step needs (no <base>)
  --out <file>         write the headline measures as Kixel Quest's metrics.json: instructions
                       for quick, instructions and estimated cycles for sim, time for bench,
                       with heap allocations and recorded counts (sim and quick: no <base>)
  --report <file>      write every measure of every benchmark as JSON, or for bisect, the
                       steps and culprit attribution
  --save-builds <dir>  export a clean HEAD's linked executables (bench on Linux and macOS)
  --base-builds <dir>  reuse trusted linked executables (paired bench on Linux and macOS)
  --shard <i>/<n>      time only every nth benchmark of the suite from the ith, judging each at
                       the whole suite's significance, for a runner of n (paired bench)
  --merge <file>...    merge every shard's --report into the suite's, printing its table and
                       writing it to --report (bench, no <base> and no other option)
  --no-cache           measure every benchmark fresh, and keep nothing (quick and sim reuse a
                       result whose executable, libraries, launch, and everything its processes
                       read are as they were)
  --all-details        print every measure of every benchmark, not only those that moved in a
                       suite of more than 10 (without a base, none moved)
  --jobs <n>           how many jobs run at once (default: every core, or for quick, every core
                       of the PMU it counts on; bench runs one at a time)
  --build <command>    a shell command that builds the programs, run first (sim, with --program)
  --program <command>  a shell command that runs a program whose benchmarks run through
                       swole or CodSpeed's instrument hooks; repeat for each (sim)";

/// Runs swole's command line, as either of its binaries.
pub fn main() -> ExitCode {
	#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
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
	if args.first().map(String::as_str) == Some(PROBE) {
		print!("{}", fingerprint::cpu());
		return ExitCode::SUCCESS;
	}
	#[cfg(unix)]
	if args.first().map(String::as_str) == Some(PATCH) {
		return match patched(&args[1..]) {
			Ok(()) => ExitCode::SUCCESS,
			Err(err) => {
				eprintln!("swole: {err}");
				ExitCode::FAILURE
			}
		};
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
	// An elevated swole runs nothing itself: it serves its own unelevated run's ETW sessions.
	#[cfg(windows)]
	if let Some(code) = etw::broker::enter() {
		return code;
	}
	match perf::drop_ambient().and_then(|()| cli(&args)) {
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
	/// Once, natively, with perf counters.
	Quick,
	/// Under Valgrind.
	Sim,
	/// By wall clock, with every perf counter the host allows.
	Bench,
}

impl Mode {
	fn parse(name: &str) -> Option<Self> {
		match name {
			"quick" => Some(Self::Quick),
			"sim" => Some(Self::Sim),
			"bench" => Some(Self::Bench),
			_ => None,
		}
	}

	pub(crate) fn name(self) -> &'static str {
		match self {
			Self::Quick => "quick",
			Self::Sim => "sim",
			Self::Bench => "bench",
		}
	}
}

fn cli(args: &[String]) -> Result<(), String> {
	let (command, rest) = args.split_first().ok_or(USAGE)?;
	if let Some(mode) = Mode::parse(command) {
		#[cfg(windows)]
		match mode {
			Mode::Quick => return Err("swole quick needs Linux perf counters and pinned inputs".into()),
			Mode::Sim => return Err("swole sim needs Linux with Valgrind Callgrind".into()),
			Mode::Bench => {}
		}
		// A base is a commit, and no commit's name starts with a dash.
		let (base, rest) = match rest.split_first() {
			Some((base, rest)) if !base.starts_with('-') => (Some(base.as_str()), rest),
			_ => (None, rest),
		};
		let options = Options::parse(rest, mode, base.is_some())?;
		return match (mode, base) {
			(Mode::Bench, None) if !options.merge.is_empty() => shard::merge(&options.merge, options.report.as_deref()),
			(Mode::Bench, base) => bench::bench(base, &options),
			(_, Some(base)) => compare::compare(base, &options, mode),
			(_, None) => {
				let counter = Counter::new(mode)?;
				let counts = measure(Path::new("."), &options, &counter, true)?;
				eprintln!("swole: fingerprint {}", counts.fingerprint);
				print!("{}", metrics::table(&counts));
				print!("{}", threaded(&counts));
				let pick = metrics::Pick::new(
					counts.counts.keys().map(|name| (name.clone(), false)).collect(),
					options.all_details,
					false,
				);
				print!("{}", metrics::details(None, &counts.shown(), &BTreeMap::new(), &pick));
				print!("{}", hot::table(&counts, options.all_details));
				print!("{}", scaling::table(None, &counts.shown()));
				print!("{}", diagnose::table(&counts.findings(), options.all_details));
				if let Some(out) = &options.out {
					metrics::File::counts(&counts, &counter)?.write(out)?;
					eprintln!("swole: wrote {}", out.display());
				}
				if let Some(report) = &options.report {
					metrics::report(&counts, None, &counter, None, None).write(report)?;
					eprintln!("swole: wrote {}", report.display());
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
		"doctor" if rest.iter().any(|arg| arg == "--help" || arg == "-h") => {
			println!("{}", doctor::USAGE);
			Ok(())
		}
		"doctor" => doctor::doctor(rest),
		"bisect" => bisect::bisect(rest),
		"list" => {
			let cargo = match rest.split_first() {
				None => &[][..],
				Some((dashes, cargo)) if dashes == "--" => cargo,
				Some(_) => return Err(USAGE.to_owned()),
			};
			// Resolved, so Cargo reads its config from the parents swole checks for a runner, and on
			// Windows without the verbatim `\\?\` prefix.
			let dir = Path::new(".")
				.canonicalize()
				.map_err(|e| format!("cannot resolve the working directory: {e}"))?;
			#[cfg(windows)]
			let dir = windows::ordinary(&dir)?;
			let names = cargo::names(&dir, &cargo::Build { args: cargo })?;
			// A listing that finds none fails as a run that measures none does.
			if names.is_empty() {
				return Err("no benchmark to list".to_owned());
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
				return Err(USAGE.to_owned());
			};
			let mode = Mode::parse(mode).ok_or(USAGE)?;
			match mode {
				Mode::Sim => {
					let fingerprint = Fingerprint::probe()?;
					println!("{}", fingerprint.label());
					eprint!("{}", fingerprint.describe());
					eprintln!(
						"note: host probe uses the mapped libc of swole's probe; sim fingerprints the benchmark's"
					);
				}
				Mode::Quick | Mode::Bench => {
					let native = Native::probe(mode)?;
					if mode == Mode::Quick {
						native.host.perf.as_ref().map_err(|why| quick_needs(why))?;
					}
					println!("{}", native.label());
					eprint!("{}", native.describe());
					if cfg!(target_os = "linux") {
						eprintln!(
							"note: host probe uses swole's own libc; quick and bench fingerprint each benchmark's \
							 mapped libc"
						);
					}
				}
			}
			Ok(())
		}
		"-h" | "--help" | "help" => {
			println!("{USAGE}");
			Ok(())
		}
		_ => Err(USAGE.to_owned()),
	}
}

/// Why a quick count cannot run on a host without perf counters, and what can.
fn quick_needs(why: &str) -> String {
	format!("quick counts with perf counters, and {why}: count under Valgrind with swole sim, or time with swole bench")
}

/// What to measure, and how.
#[derive(Clone)]
pub(crate) struct Options {
	/// The only benchmarks to measure, when given.
	benchmarks: Option<BTreeSet<String>>,
	/// Whether a wanted benchmark no benchmark is gets reported rather than failing the run.
	allow_missing: bool,
	out: Option<PathBuf>,
	report: Option<PathBuf>,
	save_builds: Option<PathBuf>,
	base_builds: Option<PathBuf>,
	/// The slice of a paired bench's suite this run times, when it shards the suite.
	shard: Option<shard::Shard>,
	/// The shard reports a bench merges into its suite's, when it merges rather than times.
	merge: Vec<PathBuf>,
	/// Whether stdout prints every measure of every benchmark, rather than only what moved.
	all_details: bool,
	/// How many jobs run at once, when given.
	jobs: Option<usize>,
	/// Whether to measure every benchmark fresh and keep no result.
	no_cache: bool,
	/// Which side of a compare this counts, `base` or `head`, since both build in one worktree and
	/// share a path, and so keep results apart; empty for a count of one tree.
	slot: &'static str,
	build: Option<String>,
	programs: Vec<String>,
	cargo: Vec<String>,
}

impl Options {
	fn parse(args: &[String], mode: Mode, base: bool) -> Result<Self, String> {
		let mut options = Options {
			benchmarks: None,
			allow_missing: false,
			out: None,
			report: None,
			save_builds: None,
			base_builds: None,
			shard: None,
			merge: Vec::new(),
			all_details: false,
			jobs: None,
			no_cache: false,
			slot: "",
			build: None,
			programs: Vec::new(),
			cargo: Vec::new(),
		};
		let mut args = args.iter();
		while let Some(arg) = args.next() {
			let mut value = || args.next().ok_or(format!("{arg} takes a value\n\n{USAGE}"));
			match arg.as_str() {
				"--benchmarks" => {
					let path = value()?;
					let text = std::fs::read_to_string(path).map_err(|e| format!("cannot read {path}: {e}"))?;
					options.benchmarks = Some(names(&text));
				}
				"--allow-missing" => options.allow_missing = true,
				"--out" => options.out = Some(PathBuf::from(value()?)),
				"--report" => options.report = Some(PathBuf::from(value()?)),
				"--save-builds" => options.save_builds = Some(PathBuf::from(value()?)),
				"--base-builds" => options.base_builds = Some(PathBuf::from(value()?)),
				"--shard" => options.shard = Some(shard::Shard::parse(value()?)?),
				"--merge" => {
					while let Some(path) = args.as_slice().first().filter(|arg| !arg.starts_with("--")) {
						options.merge.push(PathBuf::from(path));
						args.next();
					}
					if options.merge.is_empty() {
						return Err(format!("--merge takes the shard reports to merge\n\n{USAGE}"));
					}
				}
				"--all-details" => options.all_details = true,
				"--no-cache" => options.no_cache = true,
				"--jobs" => {
					let jobs = value()?;
					options.jobs = Some(
						jobs.parse()
							.ok()
							.filter(|&n| n > 0)
							.ok_or(format!("--jobs {jobs} is not a count"))?,
					);
				}
				"--build" => options.build = Some(value()?.clone()),
				"--program" => options.programs.push(value()?.clone()),
				"--" => options.cargo = args.by_ref().cloned().collect(),
				_ => return Err(format!("unknown argument {arg}\n\n{USAGE}")),
			}
		}
		let name = mode.name();
		if mode != Mode::Bench && options.save_builds.is_some() {
			return Err("--save-builds requires swole bench".to_owned());
		}
		if (mode != Mode::Bench || !base) && options.shard.is_some() {
			return Err("--shard splits a paired suite: it requires swole bench <base>".to_owned());
		}
		if !options.merge.is_empty() {
			if mode != Mode::Bench || base {
				return Err(
					"--merge merges bench shard reports: swole bench --merge <shard.json>... [--report <file>]"
						.to_owned(),
				);
			}
			if options.benchmarks.is_some()
				|| options.out.is_some()
				|| options.save_builds.is_some()
				|| options.shard.is_some()
				|| options.all_details
				|| !options.cargo.is_empty()
			{
				return Err("--merge takes no option but --report: each shard's run already chose them".to_owned());
			}
		}
		if (mode != Mode::Bench || !base) && options.base_builds.is_some() {
			return Err("--base-builds requires swole bench <base>".to_owned());
		}
		if !cfg!(any(target_os = "linux", target_os = "macos"))
			&& (options.save_builds.is_some() || options.base_builds.is_some())
		{
			return Err("--save-builds and --base-builds need Linux or macOS".to_owned());
		}
		if options.allow_missing && options.benchmarks.is_none() {
			return Err("--allow-missing tolerates names --benchmarks lists: give it one".to_owned());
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
				"bench runs one benchmark at a time, so a time is never another's load: --jobs is quick's and sim's"
					.to_owned(),
			);
		}
		if mode == Mode::Bench && options.no_cache {
			return Err("bench never reuses a result: --no-cache is quick's and sim's".to_owned());
		}
		if base && mode != Mode::Bench && options.out.is_some() {
			return Err(format!("{name} <base> writes no metrics.json: --out is for one tree's"));
		}
		if base && options.allow_missing {
			return Err(
				"a compare already measures a name only one side has: --allow-missing is for one tree's".to_owned(),
			);
		}
		if mode == Mode::Bench && options.allow_missing {
			return Err("bench fails on any name --benchmarks lists that no benchmark has: --allow-missing is quick's and sim's".to_owned());
		}
		Ok(options)
	}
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
	/// Whether it runs a benchmark of CodSpeed's crates, which only Valgrind counts.
	codspeed: bool,
	/// Each variable its build read, as [`inputs::Units::env`] names it.
	build: BTreeSet<String>,
	/// Each directory whose paths belong to the checkout or the build, not the host.
	owned: BTreeMap<PathBuf, String>,
	/// Where setup writes scratch files under the build, as [`inputs::Units::scratch`] names it.
	scratch: BTreeSet<PathBuf>,
	/// The rustflags the host gave its build, which its count depends on, none for a program
	/// built elsewhere.
	rustflags: fingerprint::HostFlags,
	/// Whether the guest lists this benchmark and the host does not.
	valgrind_only: bool,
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
	/// whether another thread ran beside it: CodSpeed's crates and a program say nothing.
	pub(crate) fn watched(&self) -> bool {
		self.expect.is_some() && !self.codspeed
	}

	/// A new command that launches the job as its own does, so a job can run more than once.
	pub(crate) fn command(&self) -> Command {
		relaunch(&self.command, self.command.get_program())
	}

	/// A new command that launches the job as its own does, but runs `program` in its place.
	#[cfg(unix)]
	pub(crate) fn command_running(&self, program: &Path) -> Command {
		relaunch(&self.command, program.as_os_str())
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

/// A `sim` job's executable as it launches: a hardlink to it, or a copy where one cannot link, at a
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
/// same libraries, and `dlopen` too. Removed when dropped.
pub(crate) struct Launch {
	dir: PathBuf,
	path: PathBuf,
	/// The loader's search path through the links, when the command sets one.
	library_path: Option<OsString>,
}

impl Launch {
	/// Only `sim` launches so, which needs Linux.
	#[cfg(not(unix))]
	pub(crate) fn new(_: &Command, _: &BTreeMap<PathBuf, String>, _: &[(u64, Vec<u8>)]) -> Result<Self, String> {
		Err("swole sim needs Linux with Valgrind Callgrind".to_owned())
	}

	/// Links or copies the program `command` launches, found on its `PATH` as `exec` would find it,
	/// or with `patches`, each a file offset and the bytes to write there, writes a patched copy,
	/// and links each entry of its loader's search path under one of the directories `owned`.
	#[cfg(unix)]
	pub(crate) fn new(
		command: &Command,
		owned: &BTreeMap<PathBuf, String>,
		patches: &[(u64, Vec<u8>)],
	) -> Result<Self, String> {
		use std::os::unix::fs::DirBuilderExt;
		static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
		let program = executable(command)?;
		let name = program
			.file_name()
			.ok_or_else(|| format!("{} names no file", program.display()))?;
		// Linking a symlink, such as Debian's `sh` to `dash`, would link the symlink itself,
		// whose relative target then names a file beside the link that does not exist.
		let target =
			std::fs::canonicalize(&program).map_err(|e| format!("cannot resolve {}: {e}", program.display()))?;
		noexec()?;
		loop {
			let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
			// A pid fits in 8 hex digits, so every link's path is as long.
			let dir = PathBuf::from(format!("/tmp/swole-{:08x}{n:08x}", std::process::id()));
			match std::fs::DirBuilder::new().mode(0o700).create(&dir) {
				Ok(()) => {}
				// Another run's, or one a crashed run left.
				Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
				Err(e) => return Err(format!("cannot create {}: {e}", dir.display())),
			}
			let mut launch = Self {
				path: dir.join(name),
				dir,
				library_path: None,
			};
			let linked = match patches.is_empty() {
				true => std::fs::hard_link(&target, &launch.path),
				false => {
					write_patched(&target, &launch.path, patches)?;
					Ok(())
				}
			};
			match linked {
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
				launch.library_path = Some(launch.link_libraries(paths, owned)?);
			}
			return Ok(launch);
		}
	}

	/// `paths`, with each entry under a directory `owned` replaced by a link to it at
	/// `.lib/<index>` in the launch's directory, its index padded to the width of the last one's,
	/// so every such entry is as long wherever the build is. Split as glibc splits it, on `:` and
	/// `;`, each separator kept; an entry naming a token the loader expands, such as `$LIB`, stays.
	#[cfg(unix)]
	fn link_libraries(&self, paths: &OsStr, owned: &BTreeMap<PathBuf, String>) -> Result<OsString, String> {
		use std::os::unix::ffi::{OsStrExt, OsStringExt};
		use std::os::unix::fs::DirBuilderExt;
		let links = self.dir.join(".lib");
		let bytes = paths.as_bytes();
		let entries: Vec<&[u8]> = bytes.split(|byte| matches!(byte, b':' | b';')).collect();
		let width = entries.len().saturating_sub(1).to_string().len();
		let mut linked = Vec::with_capacity(bytes.len());
		let mut separators = bytes.iter().filter(|byte| matches!(byte, b':' | b';'));
		for (i, raw) in entries.into_iter().enumerate() {
			let entry = Path::new(OsStr::from_bytes(raw));
			if Self::links_library_path(entry, owned) {
				if !links.exists() {
					std::fs::DirBuilder::new()
						.mode(0o700)
						.create(&links)
						.map_err(|e| format!("cannot create {}: {e}", links.display()))?;
				}
				let link = links.join(format!("{i:0width$}"));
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
	fn links_library_path(entry: &Path, owned: &BTreeMap<PathBuf, String>) -> bool {
		if !entry.is_absolute() || entry.as_os_str().as_encoded_bytes().contains(&b'$') {
			return false;
		}
		// An entry may reach the build through a link, or a `..` past one.
		let real = entry.canonicalize().ok();
		owned
			.keys()
			.any(|root| entry.starts_with(root) || real.as_ref().is_some_and(|real| real.starts_with(root)))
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
pub(crate) const LIBRARY_PATH: &str = "LD_LIBRARY_PATH";

impl Drop for Launch {
	fn drop(&mut self) {
		// Only the launch's own files: the executable's link or copy, and links to directories.
		let _ = std::fs::remove_dir_all(&self.dir);
	}
}

/// Copies the executable `from` to `to` with a `cp` of its own: were swole to hold the copy's
/// writable descriptor, a process another of swole's threads forked meanwhile would keep it until
/// that process execs, failing any exec of the copy with `ETXTBSY`.
#[cfg(unix)]
pub(crate) fn copy(from: &Path, to: &Path) -> Result<(), String> {
	let out = Command::new("cp")
		.arg("--")
		.arg(from)
		.arg(to)
		.stdin(std::process::Stdio::null())
		.output()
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

/// Writes a copy of the executable `from` at `to`, a new file, with each of `patches`' bytes at its
/// file offset, from a child of its own, as [`copy`] does, never through a link to `from`.
#[cfg(unix)]
fn write_patched(from: &Path, to: &Path, patches: &[(u64, Vec<u8>)]) -> Result<(), String> {
	let out = Command::new(perf::helper()?)
		.arg(PATCH)
		.arg(from)
		.arg(to)
		.args(patches.iter().map(|(offset, bytes)| {
			let hex: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
			format!("{offset}:{hex}")
		}))
		.stdin(std::process::Stdio::null())
		.output()
		.map_err(|e| format!("cannot run swole's patch helper: {e}"))?;
	if !out.status.success() {
		return Err(format!(
			"cannot write {} patched from {} ({}): {}",
			to.display(),
			from.display(),
			out.status,
			String::from_utf8_lossy(&out.stderr).trim()
		));
	}
	Ok(())
}

/// [`write_patched`]'s child: `args` are the source, the new file, and each `offset:hex bytes`.
#[cfg(unix)]
fn patched(args: &[String]) -> Result<(), String> {
	use std::io::Write;
	use std::os::unix::fs::OpenOptionsExt;
	let [from, to, patches @ ..] = args else {
		return Err(format!("usage: {PATCH} <from> <to> <offset:hex>..."));
	};
	let mut bytes = std::fs::read(from).map_err(|e| format!("cannot read {from}: {e}"))?;
	for patch in patches {
		let (offset, new) = patch
			.split_once(':')
			.and_then(|(offset, hex)| {
				let new = (0..hex.len())
					.step_by(2)
					.map(|at| u8::from_str_radix(hex.get(at..at + 2)?, 16).ok())
					.collect::<Option<Vec<u8>>>()?;
				Some((offset.parse::<usize>().ok()?, new))
			})
			.filter(|(_, new)| !new.is_empty())
			.ok_or_else(|| format!("{patch} is no offset:hex"))?;
		bytes
			.get_mut(offset..offset + new.len())
			.ok_or_else(|| format!("{patch} is past the end of {from}"))?
			.copy_from_slice(&new);
	}
	let mut file = std::fs::OpenOptions::new()
		.write(true)
		.create_new(true)
		.mode(0o755)
		.open(to)
		.map_err(|e| format!("cannot create {to}: {e}"))?;
	file.write_all(&bytes).map_err(|e| format!("cannot write {to}: {e}"))
}

/// The copies of the executables a run's native processes launch, each made once on first use, so
/// a build that relinks one in its shared target directory mid-run, as another `cargo` of that
/// directory can, neither fails an exec inside the linker's rename-to-close window with `ETXTBSY`
/// nor swaps the binary a later pass measures. Under the run's work directory, which the checkout
/// owns.
pub(crate) struct Staged {
	#[cfg(unix)]
	dir: PathBuf,
	/// Each executable's copy, by its original's path.
	#[cfg(unix)]
	copies: Mutex<BTreeMap<PathBuf, PathBuf>>,
}

impl Staged {
	/// Copies to make under `dir`.
	pub(crate) fn new(dir: &Path) -> Self {
		#[cfg(windows)]
		let _ = dir;
		Self {
			#[cfg(unix)]
			dir: dir.to_owned(),
			#[cfg(unix)]
			copies: Mutex::default(),
		}
	}

	/// `job`'s command, launching the run's copy of its executable, named as the original is,
	/// which a profile names its functions' object by.
	#[cfg(unix)]
	pub(crate) fn command(&self, job: &Job) -> Result<Command, String> {
		let staged = self
			.copy(job)
			.map_err(|err| format!("cannot run {}: {err}", job.label))?;
		Ok(job.command_running(&staged))
	}

	/// The run's copy of `job`'s executable.
	#[cfg(unix)]
	fn copy(&self, job: &Job) -> Result<PathBuf, String> {
		let original = executable(&job.command)?;
		let mut copies = self.copies.lock().expect("the copies' lock is never poisoned");
		let n = copies.len();
		let staged = match copies.entry(original) {
			std::collections::btree_map::Entry::Occupied(entry) => entry.get().clone(),
			std::collections::btree_map::Entry::Vacant(entry) => {
				let name = entry
					.key()
					.file_name()
					.ok_or_else(|| format!("{} names no file", entry.key().display()))?;
				// A directory each, since two targets' executables can share a name.
				let dir = self.dir.join(n.to_string());
				std::fs::create_dir_all(&dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
				// Absolute, since the process runs in its package's directory.
				let staged = std::path::absolute(dir.join(name))
					.map_err(|e| format!("cannot resolve {}: {e}", dir.display()))?;
				copy(entry.key(), &staged)?;
				entry.insert(staged).clone()
			}
		};
		Ok(staged)
	}

	/// The original executable on Windows, which loads a DLL from beside it, where a copy alone in
	/// its directory would fail to start.
	#[cfg(windows)]
	pub(crate) fn command(&self, job: &Job) -> Result<Command, String> {
		Ok(job.command())
	}
}

/// Removes each copy once no process of the run is left to launch it.
#[cfg(unix)]
impl Drop for Staged {
	fn drop(&mut self) {
		let copies = self.copies.get_mut().unwrap_or_else(std::sync::PoisonError::into_inner);
		for copy in copies.values() {
			let _ = std::fs::remove_file(copy);
			if let Some(dir) = copy.parent() {
				let _ = std::fs::remove_dir(dir);
			}
		}
	}
}

/// Fails when `/tmp` is mounted `noexec`, where no executable [`Launch`] places there can run.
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
	/// The least and most of its samples, when it took several, which marks it sampled.
	pub spread: Option<(f64, f64)>,
}

impl Measure {
	pub(crate) fn new(name: &str, value: f64, unit: &'static str) -> Self {
		Self {
			name: name.to_owned(),
			value,
			unit,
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
	/// The benchmarks whose count is a kept result of an earlier run, not measured by this one.
	pub reused: BTreeSet<String>,
	/// Every measure of each benchmark, the headline's among them, each the median of its samples
	/// with their least and most when it took several.
	pub details: BTreeMap<String, Vec<Measure>>,
	/// The self cost of each function in a benchmark's first run, from sim's Callgrind profiles.
	pub functions: BTreeMap<String, callgrind::Functions>,
	/// Each function's callers in a benchmark's first run, from sim's Callgrind profiles.
	pub callers: BTreeMap<String, callgrind::Callers>,
	/// Where the allocations of a benchmark's first run came from, from sim's Callgrind profiles,
	/// of each benchmark with allocation counts.
	pub sites: BTreeMap<String, sites::Sites>,
	/// The allocation pass's size buckets and resize counts.
	pub alloc_profiles: BTreeMap<String, heap::Profile>,
	/// What each call processes, of each benchmark that declares it.
	pub throughput: BTreeMap<String, metrics::Throughput>,
	/// The size of the `.text` of the executable each benchmark runs, which `--report` records.
	pub text: BTreeMap<String, u64>,
	/// The variables each benchmark's count depends on, which its series carry the hash of.
	pub env: BTreeMap<String, inputs::Env>,
	/// Each path each benchmark's processes read outside its measured calls, relative to the
	/// directory swole counted in when under it.
	pub files: BTreeMap<String, Vec<String>>,
	/// The benchmarks the host lists and Valgrind does not, whose args check a CPU feature Valgrind
	/// hides, which `sim` skips.
	pub skipped: BTreeSet<String>,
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
			reused: BTreeSet::new(),
			details: BTreeMap::new(),
			functions: BTreeMap::new(),
			callers: BTreeMap::new(),
			sites: BTreeMap::new(),
			alloc_profiles: BTreeMap::new(),
			throughput: BTreeMap::new(),
			text: BTreeMap::new(),
			env: BTreeMap::new(),
			files: BTreeMap::new(),
			skipped: BTreeSet::new(),
		}
	}

	/// Every measure of the benchmark `name`, when counted: its details, or its headline count
	/// alone, then what derives from them per what each call processes, and the ratios they give.
	pub(crate) fn measures(&self, name: &str) -> Option<Vec<Measure>> {
		let count = *self.counts.get(name)?;
		let mut measures = match self.details.get(name) {
			Some(details) => details.clone(),
			// Valgrind's instructions alone, with the spread of the count.
			None => vec![Measure {
				spread: self.spread.get(name).map(|&(least, most)| (least as f64, most as f64)),
				..Measure::new("instructions", count as f64, "instructions")
			}],
		};
		if let Some(throughput) = self.throughput.get(name) {
			measures.extend(throughput.measures(&measures));
		}
		let derived = diagnose::derive(&measures, false);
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
	/// measures, its allocation pass's profile, its sweep's growth, and sim's profile of where its
	/// instruction cache misses fall.
	pub(crate) fn findings(&self) -> BTreeMap<String, Vec<diagnose::Finding>> {
		let shown = self.shown();
		let quadratic = scaling::quadratic(&shown);
		shown
			.iter()
			.map(|(name, measures)| {
				let hot_code = self.functions.get(name).and_then(|functions| {
					let total: u64 = functions.values().map(callgrind::Costs::i1_misses).sum();
					let (function, costs) = functions.iter().max_by_key(|(_, costs)| costs.i1_misses())?;
					(total > 0).then(|| (function.name.as_str(), costs.i1_misses() as f64 / total as f64))
				});
				let single = diagnose::Single {
					measures,
					profile: self.alloc_profiles.get(name),
					quadratic: quadratic.get(name).map_or(&[], Vec::as_slice),
					hot_code,
					cold: true,
					inherited: self.threaded.contains(name),
				};
				(name.clone(), diagnose::findings(&single))
			})
			.collect()
	}

	/// Every measure of each counted benchmark, as a table shows them below the headline counts.
	pub(crate) fn shown(&self) -> BTreeMap<String, Vec<Measure>> {
		self.counts
			.keys()
			.filter_map(|name| Some((name.clone(), self.measures(name)?)))
			.collect()
	}
}

/// How many times a benchmark beside which the process had another thread counts, or under sim,
/// might have, since what the threads run while its call does depends on the scheduler: sim's
/// every count, and every pass of quick's or bench's counters, which every thread inherits.
pub(crate) const SAMPLES: usize = 5;

/// What counts each job, and the fingerprint its counts carry.
pub(crate) struct Counter {
	kind: CounterKind,
	pub fingerprint: String,
	/// The fingerprint's inputs, a line each.
	pub host: String,
}

enum CounterKind {
	/// Simulated counts, fingerprinted before any build gives them rustflags.
	Sim(Box<Fingerprint>),
	Perf {
		native: Box<Native>,
		pmu: perf::Pmu,
		passes: Vec<perf::Pass>,
	},
}

impl Counter {
	/// The counter of `mode`, quick's or sim's, once it has probed the host, saying what it found.
	pub(crate) fn new(mode: Mode) -> Result<Self, String> {
		let counter = match mode {
			Mode::Sim => {
				let fingerprint = Fingerprint::probe()?;
				let hidden = fingerprint.hidden_cpu_features();
				if !hidden.is_empty() {
					eprintln!(
						"swole: {} hides this host's CPU features {}, so code that picks a path by them counts its \
						 fallback under sim",
						fingerprint.simulator(),
						hidden.join(", ")
					);
				}
				Self {
					fingerprint: fingerprint.label(),
					host: fingerprint.describe(),
					kind: CounterKind::Sim(Box::new(fingerprint)),
				}
			}
			Mode::Quick => {
				let native = Native::probe(mode)?;
				let perf = native.host.perf.as_ref().map_err(|why| quick_needs(why))?;
				eprint!("{}", indent(&native.host.describe()));
				let pmu = perf.pmu.clone();
				let passes = perf.passes.clone();
				Self {
					fingerprint: native.label(),
					host: native.describe(),
					kind: CounterKind::Perf {
						native: Box::new(native),
						pmu,
						passes,
					},
				}
			}
			Mode::Bench => unreachable!("bench times rather than counts"),
		};
		// Advice alone: a run that cannot say what limits it still counts, and its report says why.
		if let Ok(checks) = doctor::counted(&counter) {
			doctor::warn(&checks);
		}
		Ok(counter)
	}

	/// What the host lets swole count natively, for a counter that counts so.
	pub(crate) fn host(&self) -> Option<&perf::Host> {
		match &self.kind {
			CounterKind::Sim(_) => None,
			CounterKind::Perf { native, .. } => Some(&native.host),
		}
	}

	/// The fingerprint and its inputs, a line each, of counts of benchmarks built with `rustflags`.
	pub(crate) fn labeled(&self, rustflags: &fingerprint::HostFlags) -> (String, String) {
		match &self.kind {
			CounterKind::Sim(fingerprint) => {
				let fingerprint = fingerprint.with_rustflags(rustflags);
				(fingerprint.label(), fingerprint.describe())
			}
			CounterKind::Perf { native, .. } => {
				let native = native.with_rustflags(rustflags);
				(native.label(), native.describe())
			}
		}
	}

	/// The measures `metrics.json` holds, a series each, each by the name a count's details give it
	/// and the name and unit `metrics.json` gives it under `fingerprint`: instructions in user space,
	/// natively, or Valgrind's, which are user space's too, beside its estimated cycles.
	pub(crate) fn series(&self, fingerprint: &str) -> Vec<(&'static str, String, &'static str)> {
		match self.kind {
			CounterKind::Sim(_) => vec![
				("instructions", format!("instructions ({fingerprint})"), "instructions"),
				(
					callgrind::ESTIMATED,
					format!("{} ({fingerprint})", callgrind::ESTIMATED),
					"cycles",
				),
			],
			CounterKind::Perf { .. } => vec![(
				"instructions:u",
				format!("instructions:u ({fingerprint})"),
				"instructions",
			)],
		}
	}

	/// The CPU features `sim`'s simulator hides from a benchmark.
	pub(crate) fn hidden_cpu_features(&self) -> Vec<&'static str> {
		match &self.kind {
			CounterKind::Sim(fingerprint) => fingerprint.hidden_cpu_features(),
			CounterKind::Perf { .. } => Vec::new(),
		}
	}

	/// The simulator `sim` counts under, or none for `quick`.
	pub(crate) fn simulator(&self) -> Option<&'static str> {
		match &self.kind {
			CounterKind::Sim(fingerprint) => Some(fingerprint.simulator()),
			CounterKind::Perf { .. } => None,
		}
	}

	fn vanished(&self, names: &[&str]) -> String {
		let simulator = self.simulator().expect("only sim skips a benchmark the host lists");
		vanished(simulator, names, &self.hidden_cpu_features())
	}

	/// The mode that counts so.
	pub(crate) fn mode(&self) -> Mode {
		match self.kind {
			CounterKind::Sim(_) => Mode::Sim,
			CounterKind::Perf { .. } => Mode::Quick,
		}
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
pub(crate) fn printed(path: &Path) -> Result<String, String> {
	let bytes = std::fs::read(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
	Ok(String::from_utf8_lossy(&bytes).into_owned())
}

/// Each line of `text` under swole's prefix.
pub(crate) fn indent(text: &str) -> String {
	text.lines().map(|line| format!("swole: {line}\n")).collect()
}

/// A note naming the benchmarks beside which other threads ran, if any, and what that did.
pub(crate) fn threaded(counts: &Counts) -> String {
	let mut out = String::new();
	if !counts.threaded.is_empty() {
		let names: Vec<&str> = counts.threaded.iter().map(String::as_str).collect();
		// Valgrind counts every thread, and quick's counters, once a call runs another thread, are
		// ones every thread inherits.
		out += &format!(
			"\nOther threads ran beside {}, so each count and measure, of every thread, is the median of {SAMPLES}, with \
			 their least and most ({}), which the scheduler moves.\n",
			names.join(", "),
			metrics::SAMPLED
		);
	}
	// Sampled without having been seen to run other threads: swole could not watch them.
	let unwatched: Vec<&str> = counts
		.spread
		.keys()
		.filter(|name| !counts.threaded.contains(*name))
		.map(String::as_str)
		.collect();
	if !unwatched.is_empty() {
		out += &format!(
			"\nswole cannot see whether other threads ran beside {}, so each count and measure is the median of \
			 {SAMPLES}, with their least and most ({}).\n",
			unwatched.join(", "),
			metrics::SAMPLED
		);
	}
	out
}

/// How finely a profile costs what ran.
#[derive(Clone, Copy)]
pub(crate) enum Dump {
	/// Each function alone, which is all a count and the fingerprint's probe read.
	Function,
	/// Each source line and instruction too, which `swole inspect` reads.
	Instruction,
}

/// The Valgrind every count and the fingerprint's probe run under: Callgrind, counting only
/// what the hooks bracket, following each exec, so a program a shell or `just` execs is
/// measured, leaving the exit code the program's, and simulating caches and branches, naming each
/// function outright in its profile, which no order of its dump can leave unnamed. It reads
/// no options from a `.valgrindrc` or `VALGRIND_OPTS`, which the fingerprint never sees.
fn valgrind(detail: Dump) -> Result<Command, String> {
	let mut command = Command::new(valgrind_path()?);
	command.args([
		"--command-line-only=yes",
		"--tool=callgrind",
		"--instr-atstart=no",
		"--trace-children=yes",
		"--compress-strings=no",
		// Valgrind otherwise runs the host's `debuginfod-find` for each binary's debug info when
		// `DEBUGINFOD_URLS` is set: a process `--trace-children` runs under the preload, so what
		// libdebuginfod, OpenSSL and systemd read would enter every benchmark's environment hash,
		// and the launch would depend on the network. The variable itself stays the benchmark's.
		"--enable-debuginfod=no",
	]);
	command.args(match detail {
		Dump::Function => &["--dump-line=no"][..],
		Dump::Instruction => &["--dump-line=yes", "--dump-instr=yes"],
	});
	command.args(callgrind::SIMULATION);
	command.args(sites::options());
	Ok(command)
}

/// `command` under the Valgrind every count runs under, writing no profile, so it sees the CPU a
/// count does: a harness target's listing under it names the benchmarks `sim` can count.
/// It runs as a count does, on one CPU with the preload that serves it one, so args that size by
/// the CPUs list as they evaluate counted.
pub(crate) fn under_valgrind(command: &Command, label: &str, preload: &Path) -> Result<Command, String> {
	let mut command = clone(command);
	resolve_valgrind_lib(&mut command)?;
	mask_rdrand(&mut command, label)?;
	command.env(ONE_CPU, "1");
	let mut valgrind = valgrind(Dump::Function)?;
	perf::pin_command(&mut valgrind, &[sim_cpu()?]);
	valgrind
		.arg("--callgrind-out-file=/dev/null")
		.arg(command.get_program())
		.args(command.get_args());
	if let Some(cwd) = command.get_current_dir() {
		valgrind.current_dir(cwd);
	}
	let env = environment(&command, preload, label, false)?;
	valgrind.env_clear().envs(env).stdin(std::process::Stdio::null());
	Ok(valgrind)
}

/// `command`'s program, arguments, directory, and environment, in a command of their own.
fn clone(command: &Command) -> Command {
	let mut copy = Command::new(command.get_program());
	copy.args(command.get_args());
	if let Some(cwd) = command.get_current_dir() {
		copy.current_dir(cwd);
	}
	for (key, value) in command.get_envs() {
		match value {
			Some(value) => copy.env(key, value),
			None => copy.env_remove(key),
		};
	}
	copy
}

/// The host's CPU features the CPU Valgrind presents hides, as `sim` probes it.
pub(crate) fn hidden_cpu_features() -> Result<Vec<&'static str>, String> {
	Ok(Fingerprint::probe()?.hidden_cpu_features())
}

/// Resolves a relative Valgrind library override before a job changes directory.
fn resolve_valgrind_lib(command: &mut Command) -> Result<(), String> {
	const KEY: &str = "VALGRIND_LIB";
	let dir = match command.get_envs().find(|(name, _)| *name == KEY) {
		Some((_, dir)) => dir.map(OsStr::to_os_string),
		None => std::env::var_os(KEY),
	};
	if let Some(dir) = dir.filter(|dir| !dir.is_empty() && Path::new(dir).is_relative()) {
		let cwd = std::env::current_dir().map_err(|err| format!("cannot resolve {KEY}: {err}"))?;
		command.env(KEY, cwd.join(dir));
	}
	Ok(())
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

/// Valgrind on swole's own `PATH`, found once even when a job sets another `PATH`.
pub(crate) fn valgrind_path() -> Result<&'static Path, String> {
	#[cfg(unix)]
	{
		static PATH: std::sync::OnceLock<Option<PathBuf>> = std::sync::OnceLock::new();
		PATH.get_or_init(|| which("valgrind"))
			.as_deref()
			.ok_or_else(|| "valgrind is not on PATH".to_owned())
	}
	#[cfg(not(unix))]
	Err("swole sim needs Linux with Valgrind Callgrind".to_owned())
}

/// The installed Valgrind's supported version, as printed by its launcher.
fn valgrind_version() -> Result<&'static str, String> {
	static VALGRIND: std::sync::OnceLock<Result<String, String>> = std::sync::OnceLock::new();
	VALGRIND
		.get_or_init(|| {
			let file = valgrind_path()?;
			let out = Command::new(file)
				.arg("--version")
				.output()
				.map_err(|e| format!("cannot run {} --version: {e}", file.display()))?;
			if !out.status.success() {
				return Err(format!(
					"{} --version failed ({}): {}",
					file.display(),
					out.status,
					String::from_utf8_lossy(&out.stderr)
				));
			}
			let version = String::from_utf8(out.stdout)
				.map_err(|_| format!("{} --version printed something not UTF-8", file.display()))?
				.trim()
				.to_owned();
			supported(&version)?;
			Ok(version)
		})
		.as_deref()
		.map_err(Clone::clone)
}

/// Fails with what to do unless `version`, as `valgrind --version` prints it, is 3.20 or later,
/// which added the `--enable-debuginfod` option every launch passes.
fn supported(version: &str) -> Result<(), String> {
	let found = version.strip_prefix("valgrind-").and_then(|v| {
		let mut parts = v.split('.').map(|part| part.parse::<u32>().ok());
		Some((parts.next()??, parts.next()??))
	});
	match found {
		Some(found) if found >= (3, 20) => Ok(()),
		_ => Err(format!(
			"{version} is not supported: swole needs Valgrind 3.20 or later; install a newer one on PATH"
		)),
	}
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

/// Counts the benchmarks in `dir` with `counter`: builds them, then runs each job. When
/// `strict`, a wanted benchmark `dir` lacks fails it; a compare checks that across both trees.
pub(crate) fn measure(dir: &Path, options: &Options, counter: &Counter, strict: bool) -> Result<Counts, String> {
	#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
	if let Some(result) = sim_cache::Cache::measure(dir, options, counter, strict) {
		return result;
	}
	let prepared = prepare(dir, options, counter)?;
	measure_jobs(&prepared, options, counter, strict)
}

/// What [`prepare`] found: the jobs of the benchmarks in `dir`.
pub(crate) struct Prepared {
	pub(crate) dir: PathBuf,
	pub(crate) jobs: Vec<Job>,
	/// The benchmarks the host lists and the `sim` backend does not.
	pub(crate) skipped: BTreeSet<String>,
}

/// The jobs of the benchmarks in `dir`: builds them and lists what each runs, for
/// [`measure_jobs`] to count as often as it is asked, without building or listing them again.
/// Under `sim`, a harness target lists under the selected simulator too.
pub(crate) fn prepare(dir: &Path, options: &Options, counter: &Counter) -> Result<Prepared, String> {
	// Absolute, since each job runs in a directory of its own choosing.
	let dir = dir
		.canonicalize()
		.map_err(|e| format!("cannot resolve {}: {e}", dir.display()))?;
	let dir = &dir;
	let mut skipped = BTreeSet::new();
	let jobs = if options.programs.is_empty() {
		let mut found = cargo::discover(dir, &cargo::Build { args: &options.cargo }, None, |_| Ok(()))?;
		if let CounterKind::Sim(probe) = &counter.kind {
			if probe.valgrind_dir().is_some() {
				skipped = found.under_valgrind()?;
			} else {
				#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
				{
					skipped = crate::swolesim::relist(&mut found, &probe.cpu)?;
				}
			}
		}
		found.jobs()
	} else {
		if matches!(&counter.kind, CounterKind::Sim(probe) if probe.valgrind_dir().is_none()) {
			return Err("SwoleSim does not support --program".to_owned());
		}
		if let Some(build) = &options.build {
			eprintln!("swole: {build}");
			// Its output goes to stderr, so stdout holds only the counts.
			let status = shell(build, dir)
				.stdout(std::io::stderr())
				.status()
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
				command: shell(program, dir),
				expect: None,
				codspeed: false,
				build: BTreeSet::new(),
				owned: BTreeMap::new(),
				scratch: BTreeSet::new(),
				rustflags: fingerprint::HostFlags::default(),
				valgrind_only: false,
			})
			.collect()
	};
	if let (CounterKind::Perf { .. }, Some(job)) = (&counter.kind, jobs.iter().find(|job| job.codspeed)) {
		return Err(format!(
			"quick counts benchmarks of swole's harness, and {} is of CodSpeed's crates, which only sim counts",
			job.label
		));
	}
	Ok(Prepared {
		dir: dir.clone(),
		jobs,
		skipped,
	})
}

/// Why `sim` cannot count `names`, which the host lists and `simulator` does not, CPU features
/// `hidden` from it.
pub(crate) fn vanished(simulator: &str, names: &[&str], hidden: &[&str]) -> String {
	let why = if hidden.is_empty() {
		"its CPU differs from the host's".to_owned()
	} else {
		format!("{simulator} hides host CPU features {}", hidden.join(", "))
	};
	format!("{} listed natively, absent under {simulator}; {why}", names.join(", "))
}

/// Counts the benchmarks of `jobs`, from [`prepare`] in `dir`, that `options` wants. When
/// `strict`, a wanted benchmark none has fails it.
pub(crate) fn measure_jobs(
	prepared: &Prepared,
	options: &Options,
	counter: &Counter,
	strict: bool,
) -> Result<Counts, String> {
	measure_jobs_with(prepared, options, counter, strict, Replay::default())
}

/// A shared result needs neither a local executable nor another measurement.
#[derive(Default)]
struct Replay<'a> {
	hits: BTreeMap<String, (Found, u64)>,
	record: Option<&'a mut RecordResult<'a>>,
}

type RecordResult<'a> = dyn FnMut(&Job, &Found) + 'a;

fn measure_jobs_with(
	prepared: &Prepared,
	options: &Options,
	counter: &Counter,
	strict: bool,
	mut replay: Replay<'_>,
) -> Result<Counts, String> {
	let Prepared { dir, jobs, skipped } = prepared;
	let valgrind = matches!(&counter.kind, CounterKind::Sim(probe) if probe.valgrind_dir().is_some());
	let translated = matches!(&counter.kind, CounterKind::Sim(probe) if probe.valgrind_dir().is_none());
	let preload = if valgrind {
		Some(preload::sim()?)
	} else if translated {
		None
	} else {
		Some(preload::install()?)
	};
	if !translated {
		fits(
			&std::fs::read_to_string("/proc/self/limits").map_err(|e| format!("cannot read /proc/self/limits: {e}"))?,
			LAUNCH + VALGRIND_ROOM,
		)?;
	}
	let mut jobs: Vec<&Job> = jobs.iter().collect();
	// Valgrind may skip native-only benchmarks. SwoleSim fails if it cannot list a selected one.
	let skipped: BTreeSet<String> = skipped
		.iter()
		.filter(|name| options.benchmarks.as_ref().is_none_or(|wanted| wanted.contains(*name)))
		.cloned()
		.collect();
	if !skipped.is_empty() {
		let names: Vec<&str> = skipped.iter().map(String::as_str).collect();
		let why = counter.vanished(&names);
		if translated {
			return Err(why);
		}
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
			let known: BTreeSet<&String> = jobs.iter().filter_map(|job| job.expect.as_ref()).collect();
			absent(
				wanted,
				|name| known.contains(name) || skipped.contains(name),
				options.allow_missing,
			)?;
		}
		// A job that runs one known benchmark runs only when wanted; a program runs
		// whichever it holds.
		jobs.retain(|job| job.expect.as_ref().is_none_or(|name| wanted.contains(name)));
	}
	let parallel = options.jobs.unwrap_or_else(|| match &counter.kind {
		CounterKind::Perf { pmu, .. } => pmu.cpus.len(),
		CounterKind::Sim(_) => std::thread::available_parallelism().map_or(1, usize::from),
	});
	let work = work(dir)?;
	let staged = Staged::new(&work.join("exe"));
	// A benchmark whose result was kept, and whose every input is as it was, is not measured:
	// the rest are, and keep their results once the run is whole.
	let reuse = reuse::Reuse::new(counter, options)?;
	let mut reused: Vec<Option<Found>> = Vec::new();
	let mut plans: Vec<Option<reuse::Plan>> = Vec::new();
	let mut why: BTreeMap<String, Vec<String>> = BTreeMap::new();
	let mut unkept: BTreeMap<String, Vec<String>> = BTreeMap::new();
	let mut text = BTreeMap::new();
	for job in &jobs {
		let (hit, plan) = if let Some((found, size)) = replay.hits.remove(&job.label) {
			text.insert(job.label.clone(), size);
			(Some(found), None)
		} else {
			match reuse
				.as_ref()
				// Discover guest-only rows on every invocation.
				.filter(|_| !job.valgrind_only)
				.map(|reuse| reuse.lookup(job, preload.as_deref(), dir))
				.transpose()?
			{
				Some(reuse::Lookup::Hit(found)) => (Some(*found), None),
				Some(reuse::Lookup::Fresh(because, plan)) => {
					why.entry(because).or_default().push(job.label.clone());
					(None, plan)
				}
				Some(reuse::Lookup::Skip) | None => (None, None),
			}
		};
		if let Some(found) = &hit {
			eprintln!(
				"swole: [reused] {}: 1 benchmark(s), {} instructions",
				job.label, found.count
			);
		}
		reused.push(hit);
		plans.push(plan);
	}
	let reused_count = reused.iter().flatten().count();
	let todo: Vec<&Job> = jobs
		.iter()
		.zip(&reused)
		.filter(|(_, hit)| hit.is_none())
		.map(|(job, _)| *job)
		.collect();
	// The first round also counts each harness benchmark's allocations, in a pass of its own
	// beside its count, with the same randomness and clock.
	let heap = if translated { None } else { heap::library(true)? };
	let mut measured = run(
		&todo,
		&work.join("1"),
		Preloads {
			count: preload.as_deref(),
			heap: heap.as_deref(),
		},
		parallel,
		counter,
		&staged,
		false,
	)?
	.into_iter();
	// What each job measured, reused or fresh, in the jobs' order.
	let mut first: Vec<Vec<Found>> = Vec::new();
	// What to keep of each fresh result, once every check of the run passes.
	let mut kept: Vec<reuse::Prepared> = Vec::new();
	let mut reused_names: BTreeSet<String> = BTreeSet::new();
	for ((hit, plan), job) in reused.iter_mut().zip(plans).zip(&jobs) {
		if let Some(hit) = hit.take() {
			reused_names.insert(hit.name.clone());
			first.push(vec![hit]);
			continue;
		}
		let found = measured.next().expect("run measured each job it was given");
		if let (Some(reuse), Some(plan), [one]) = (&reuse, plan, found.as_slice())
			&& one.heap_input_error.is_none()
		{
			match reuse.prepare(&plan, job, one) {
				Ok(prepared) => {
					if let Some(record) = &mut replay.record {
						record(job, one);
					}
					kept.push(prepared);
				}
				Err(because) => unkept.entry(because).or_default().push(one.name.clone()),
			}
		}
		first.push(found);
	}
	if reuse.is_some() {
		let fresh: Vec<String> = why
			.iter()
			.map(|(because, labels)| format!("{} ({because})", labels.len()))
			.collect();
		eprintln!(
			"swole: reused {reused_count} of {} benchmark(s){}",
			jobs.len(),
			if fresh.is_empty() {
				String::new()
			} else {
				format!(", measured the rest fresh: {}", fresh.join(", "))
			}
		);
		// Each reason once, with how many it holds back, since a threaded suite holds back many.
		for (because, names) in &unkept {
			eprintln!("swole: kept no result of {} benchmark(s): {because}", names.len());
		}
	}
	let mut counts = Counts::none(counter);
	counts.skipped = skipped.clone();
	counts.reused = reused_names;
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
	// standing for what the scheduler moves: natively, with counters every thread inherits.
	// Under Valgrind, so does one whose threads swole cannot see: CodSpeed's, and a program's,
	// whose harness no `SWOLE_BENCH` watches.
	// Each job repeated, with the names its first round measured.
	let again: Vec<(&Job, Vec<&String>)> = jobs
		.iter()
		.zip(&first)
		.filter(|(job, found)| found.iter().any(|found| found.threaded) || valgrind && !job.watched())
		.map(|(job, found)| {
			let mut names: Vec<&String> = found.iter().map(|found| &found.name).collect();
			names.sort_unstable();
			(*job, names)
		})
		.collect();
	let repeated: Vec<&Job> = again.iter().map(|(job, _)| *job).collect();
	for round in 1..SAMPLES {
		if repeated.is_empty() {
			break;
		}
		let more = run(
			&repeated,
			&work.join((round + 1).to_string()),
			Preloads {
				count: preload.as_deref(),
				heap: None,
			},
			parallel,
			counter,
			&staged,
			true,
		)?;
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
			if let Some((trace, _)) = read.get_mut(&found.name) {
				trace.extend(&found.inputs);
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
		let (environment, resolved) = match &counter.kind {
			CounterKind::Sim(probe) => {
				let environment = probe.with_libc(bench_libc);
				let resolved = environment.with_rustflags(&rustflags);
				(environment.label(), (resolved.label(), resolved.describe()))
			}
			CounterKind::Perf { native, .. } => {
				let environment = native.with_libc(Some(bench_libc));
				let resolved = environment.with_rustflags(&rustflags);
				(environment.label(), (resolved.label(), resolved.describe()))
			}
		};
		counts.environment = environment;
		(counts.fingerprint, counts.host) = resolved;
	}
	let mut allocs: BTreeMap<String, Vec<Measure>> = BTreeMap::new();
	// The crates of the workspace's own code, which a site of its allocations names first.
	let own = if valgrind && options.programs.is_empty() {
		cargo::crates(dir, &options.cargo)?
	} else {
		BTreeSet::new()
	};
	let mut invalid_heap_inputs = Vec::new();
	for found in first.into_iter().flatten() {
		invalid_heap_inputs.extend(found.heap_input_error);
		if let Some(heap::Allocs::Counted { measures, profile }) = found.allocs {
			// Where a call's allocations came from must add up to what the allocation pass counted of
			// the same call, as a count no other thread moved repeats; sites that do not are left out,
			// and the counts, measured apart from them, stand.
			if valgrind && let Some(count) = measures.iter().find(|measure| measure.name == "alloc_count") {
				let counted = (!found.threaded && count.spread.is_none()).then_some(count.value as u64);
				match sites::checked(&found.stacks, &own, counted) {
					Ok(sites) => {
						counts.sites.insert(found.name.clone(), sites);
					}
					Err(why) => eprintln!("swole: {}: {why}, so it names no allocation sites", found.name),
				}
			}
			if let Some(profile) = profile {
				counts.alloc_profiles.insert(found.name.clone(), profile);
			}
			allocs.insert(found.name.clone(), measures);
		}
		if !found.functions.is_empty() {
			counts.callers.insert(found.name.clone(), found.callers);
			counts.functions.insert(found.name, found.functions);
		}
	}
	let mut unpinned = Vec::new();
	let mut unwatched = Vec::new();
	let mut digests = inputs::Digests::new();
	for (name, taken) in samples {
		let details: Vec<Vec<Measure>> = taken.iter().map(|(_, details)| details.clone()).collect();
		let mut details = summarize(&details).map_err(|err| format!("{name}: {err}"))?;
		details.extend(allocs.remove(&name).unwrap_or_default());
		if !details.is_empty() {
			counts.details.insert(name.clone(), details);
		}
		let mut taken: Vec<u64> = taken.into_iter().map(|(count, _)| count).collect();
		taken.sort_unstable();
		if taken.len() > 1 {
			counts.spread.insert(name.clone(), (taken[0], taken[taken.len() - 1]));
		}
		if let Some((trace, job)) = read.remove(&name) {
			// A count taken once is exact, which a read whose cost moves with the host would belie;
			// a sampled count's spread already stands for what moves it.
			if taken.len() == 1 && !trace.measured.is_empty() {
				let reads: Vec<&str> = trace.measured.iter().map(String::as_str).collect();
				unpinned.push(format!("{name}: its measured call {}", reads.join(", and ")));
			}
			// swole's harness says when it measures, so the trace can tell a read inside the count;
			// without that every read would pass as setup's.
			if taken.len() == 1 && job.watched() && !trace.window {
				unwatched.push(name.clone());
			}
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
			&& !text.contains_key(name)
			&& let Some(size) = sizes.of(job)
		{
			text.insert(name.clone(), size);
		}
	}
	counts.text = text;
	if !unwatched.is_empty() {
		return Err(format!(
			"{}\nnever said which call it measured, so swole cannot tell whether its count read the environment or \
			 files",
			unwatched.join("\n")
		));
	}
	if !unpinned.is_empty() {
		return Err(format!(
			"{}\nwhose cost moves with the host's environment and files, so an exact count would not repeat: make each \
			 read in the benchmark's setup, which no count includes",
			unpinned.join("\n")
		));
	}
	if !invalid_heap_inputs.is_empty() {
		return Err(invalid_heap_inputs.join("\n"));
	}
	std::fs::remove_dir_all(&work).map_err(|e| format!("cannot remove {}: {e}", work.display()))?;
	if let Some(wanted) = &options.benchmarks {
		if strict {
			let absent = absent(
				wanted,
				|name| counts.counts.contains_key(name) || skipped.contains(name),
				options.allow_missing,
			)?;
			if !absent.is_empty() {
				report(&absent)?;
			}
		}
		counts.counts.retain(|name, _| wanted.contains(name));
		counts.spread.retain(|name, _| wanted.contains(name));
		counts.threaded.retain(|name| wanted.contains(name));
		counts.details.retain(|name, _| wanted.contains(name));
		counts.functions.retain(|name, _| wanted.contains(name));
		counts.callers.retain(|name, _| wanted.contains(name));
		counts.sites.retain(|name, _| wanted.contains(name));
		counts.alloc_profiles.retain(|name, _| wanted.contains(name));
		counts.throughput.retain(|name, _| wanted.contains(name));
		counts.text.retain(|name, _| wanted.contains(name));
		counts.env.retain(|name, _| wanted.contains(name));
		counts.files.retain(|name, _| wanted.contains(name));
	}
	if strict && counts.counts.is_empty() {
		return Err("no benchmark ran".to_owned());
	}
	for name in counts.counts.keys() {
		recorded::distinct(name, &counts.measures(name).unwrap_or_default())?;
	}
	if let Some(reuse) = &reuse {
		for prepared in &kept {
			// The measurements stand whether or not they are kept: a full disk costs only the next
			// run's reuse.
			if let Err(why) = reuse.keep(prepared) {
				eprintln!("swole: kept no result: {why}");
			}
		}
	}
	Ok(counts)
}

/// Each measure's median and observed spread, or the mean of the top-down shares across rounds.
/// A sample's own spread, such as quick's recorded counts whose passes disagreed, is included.
/// A ratio of counters a sample may leave undefined, as a top-down split when neither of its pair
/// counted, is kept only when every sample defines it; any other measure every sample must have.
pub(crate) fn summarize(samples: &[Vec<Measure>]) -> Result<Vec<Measure>, String> {
	let mut names: Vec<(&str, &'static str)> = Vec::new();
	for measure in samples.iter().flatten() {
		if !names.iter().any(|(name, _)| *name == measure.name) {
			names.push((&measure.name, measure.unit));
		}
	}
	let mut measures = Vec::new();
	'measure: for (name, unit) in names {
		let mut values = Vec::with_capacity(samples.len());
		// The least and most any sample held, its own spread included.
		let mut bounds: Option<(f64, f64)> = None;
		for details in samples {
			match details.iter().find(|other| other.name == name) {
				Some(other) => {
					values.push(other.value);
					if let Some((least, most)) = other.spread {
						bounds = Some(bounds.map_or((least, most), |(l, m)| (l.min(least), m.max(most))));
					}
				}
				// A counter registers at its first add, so a run that never added to it lacks it.
				None if unit == recorded::UNIT => values.push(0.0),
				None if perf::derived(name) => continue 'measure,
				None => return Err(format!("a sample lacks its {name}")),
			}
		}
		values.sort_by(f64::total_cmp);
		let (least, most) = (values[0], values[values.len() - 1]);
		// Each round partitions its own slots. Taking a median separately for each share can
		// combine different rounds into a partition that never occurred and exceeds 100%.
		let value = if perf::topdown_share(name) {
			(values.iter().sum::<f64>() / values.len() as f64).clamp(least, most)
		} else {
			values[values.len() / 2]
		};
		let mut measure = Measure::new(name, value, unit);
		measure.spread = match bounds {
			Some((l, m)) => Some((least.min(l), most.max(m))),
			None => (values.len() > 1).then_some((least, most)),
		};
		measures.push(measure);
	}
	Ok(measures)
}

/// Fails naming each wanted benchmark `has` says no benchmark is, so a bisect step never
/// reads a suspect it could not count as clean.
pub(crate) fn missing(wanted: &BTreeSet<String>, has: impl Fn(&String) -> bool) -> Result<(), String> {
	absent(wanted, has, false).map(drop)
}

/// The wanted benchmarks `has` says no benchmark is. Any fails the run unless `allow`, when
/// only all of them does: Kixel Quest reads a benchmark `metrics.json` lacks as unmeasured,
/// never as clean, so a bisect step keeps the suspects it can count.
fn absent(wanted: &BTreeSet<String>, has: impl Fn(&String) -> bool, allow: bool) -> Result<Vec<&str>, String> {
	let absent: Vec<&str> = wanted.iter().filter(|name| !has(name)).map(String::as_str).collect();
	if absent.is_empty() || (allow && absent.len() < wanted.len()) {
		Ok(absent)
	} else {
		Err(format!("no benchmark is named {}", absent.join(", ")))
	}
}

/// Reports the wanted benchmarks a run lacks on stderr, and in the GitHub Actions job's
/// summary when it runs in one.
fn report(absent: &[&str]) -> Result<(), String> {
	use std::io::Write;
	eprintln!("swole: no benchmark is named {}; counted the rest", absent.join(", "));
	let Some(summary) = std::env::var_os("GITHUB_STEP_SUMMARY").filter(|path| !path.is_empty()) else {
		return Ok(());
	};
	let mut text = String::from("swole counted no benchmark named:\n\n");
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
	// A program lists nothing, so a `SWOLE_LIST` in the caller's environment must not reach it.
	sh.arg("-c").arg(command).current_dir(dir).env_remove("SWOLE_LIST");
	sh
}

/// A new directory for one run's jobs in the tree at `dir`, apart from any other run's, so
/// two runs in one tree never read each other's profiles.
pub(crate) fn work(dir: &Path) -> Result<PathBuf, String> {
	let parent = dir.join("target/swole");
	std::fs::create_dir_all(&parent).map_err(|e| format!("cannot create {}: {e}", parent.display()))?;
	let pid = std::process::id();
	for n in 0.. {
		let work = parent.join(format!("jobs-{pid}-{n}"));
		match std::fs::create_dir(&work) {
			Ok(()) => return Ok(work),
			// Left by an earlier process of the same id that failed.
			Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
			Err(e) => return Err(format!("cannot create {}: {e}", work.display())),
		}
	}
	unreachable!("some name is free")
}

/// The libraries a round of jobs preloads: the count's, and the allocation pass's, when the round
/// counts allocations too.
#[derive(Clone, Copy)]
struct Preloads<'a> {
	count: Option<&'a Path>,
	heap: Option<&'a Path>,
}

/// Runs each job with the libraries `preloads`, counted by `counter`, `parallel` at once, each
/// in a directory of its own under `work`, and gathers what each measured, in the jobs' order.
/// Natively, a job counts with counters every thread inherits when `threaded`, as a job seen to
/// run another thread repeats, and otherwise switches to them once it sees one. Any failure fails
/// the whole and keeps `work` for its output.
fn run(
	jobs: &[&Job],
	work: &Path,
	preloads: Preloads,
	parallel: usize,
	counter: &Counter,
	staged: &Staged,
	threaded: bool,
) -> Result<Vec<Vec<Found>>, String> {
	let preload = preloads.count;
	let total = jobs.len();
	let queue = Mutex::new(jobs.iter().enumerate());
	let done = AtomicUsize::new(0);
	let failed = AtomicBool::new(false);
	let mut results: Vec<(usize, Measured)> = std::thread::scope(|scope| {
		let workers: Vec<_> = (0..parallel.min(total))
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
						let dir = work.join(index.to_string());
						// The one CPU a `sim` job's processes run on: wherever the scheduler put this
						// worker, so jobs of this run and of runs beside it spread as it spreads them.
						let cpu = match &counter.kind {
							CounterKind::Sim(_) => match sim_cpu() {
								Ok(cpu) => Some(cpu),
								Err(err) => {
									failed.store(true, Ordering::Relaxed);
									results.push((index, Err(err)));
									break;
								}
							},
							CounterKind::Perf { .. } => None,
						};
						let mut result = match &counter.kind {
							CounterKind::Sim(probe) => {
								let cpu = cpu.expect("sim has a CPU per worker");
								if let Some(tools) = probe.valgrind_dir() {
									one(job, &dir, preload.expect("Valgrind preload"), tools, cpu)
								} else {
									#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
									{
										swolesim::count(job, &dir, cpu, &probe.cpu)
									}
									#[cfg(not(all(target_os = "linux", target_arch = "x86_64")))]
									unreachable!("SwoleSim's host was checked at setup")
								}
							}
							CounterKind::Perf { pmu, passes, .. } => native(
								job,
								&dir,
								preload.expect("native preload"),
								pmu,
								passes,
								staged,
								threaded,
							),
						};
						// A harness job measures its one benchmark, whose allocations its own pass counts.
						if let (Ok([found]), Some(heap)) = (result.as_deref_mut(), preloads.heap)
							&& job.watched()
						{
							let pass = heap::Pass {
								library: heap,
								padded: true,
								valgrind: matches!(counter.kind, CounterKind::Sim(_)),
								staged,
								cpus: match (&counter.kind, &cpu) {
									(CounterKind::Perf { pmu, .. }, _) => Some(&pmu.cpus),
									(CounterKind::Sim(_), cpu) => cpu.as_ref().map(std::slice::from_ref),
								},
							};
							match heap::measure(job, pass, found.throughput, &dir) {
								Ok(measurement) => {
									if let Some(trace) = measurement.trace {
										let exact = matches!(measurement.allocs, heap::Allocs::Counted { .. })
											&& !measurement.allocs.sampled();
										found.inputs.extend_observations(&trace, Some(exact));
									}
									found.allocs = Some(measurement.allocs);
									found.heap_input_error = measurement.input_error;
								}
								Err(err) => result = Err(err),
							}
						}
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
	Ok(found)
}

/// The prefix of the variables [`pad`] fills.
const PAD: &str = "SWOLE_PAD_";

/// How many variables [`pad`] fills: a fixed number, so the count of pointers is fixed too, and
/// enough that none passes the 128 KiB Linux takes in one.
const PADS: usize = 16;

/// How many bytes [`pad`] brings a job's arguments and environment to: room for a dev shell's
/// several hundred KiB, and half the 2 MiB Linux takes in all under the default stack limit.
pub(crate) const LAUNCH: usize = 1024 * 1024;

/// How far a program's initial stack pointer sits below its strings, as Valgrind lays them out:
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

/// Adds [`PADS`] variables to `env`, sized so the job's arguments and environment take `size`
/// bytes, [`LAUNCH`] for a count, so its initial stack, and every address a count could depend on,
/// sits at the same place however long the checkout's path is or however large the host's
/// environment.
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

/// Room beside [`LAUNCH`] for Valgrind's own path and options, which name the job's directory.
pub(crate) const VALGRIND_ROOM: usize = 64 * 1024;

/// Fails unless the stack limit `limits` (`/proc/self/limits`) gives `exec` room for a padded
/// launch: Linux takes arguments and environment up to a quarter of the limit, at most 6 MiB.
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
	/// The loaded libc identity reported by the benchmark process on Linux.
	libc: Option<String>,
	/// Every measure of it, its count's among them.
	details: Vec<Measure>,
	/// What each of its calls processes, as the process that counted it declared.
	throughput: Option<metrics::Throughput>,
	/// What its allocation pass found, when the round ran one.
	allocs: Option<heap::Allocs>,
	/// Why its exact allocation counts cannot be trusted.
	heap_input_error: Option<String>,
	/// The self cost of each function that ran, when Callgrind profiled it.
	functions: callgrind::Functions,
	/// Each function's callers, when Callgrind profiled it.
	callers: callgrind::Callers,
	/// The stacks its allocations came from, when Callgrind profiled it.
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

/// The variable OpenSSL, BoringSSL, and aws-lc read the CPU's features from, ahead of CPUID.
pub(crate) const IA32CAP: &str = "OPENSSL_ia32cap";

/// [`IA32CAP`]'s value under Valgrind: every feature CPUID reports but RDRAND (CPUID.1:ECX bit 30),
/// which those libraries would otherwise mix into each draw of randomness, inside a measured call
/// too, where the preload cannot answer it; without it they draw from `getrandom`, which it pins.
pub(crate) const NO_RDRAND: &str = "~0x4000000000000000";

/// Sets [`IA32CAP`] to [`NO_RDRAND`] on a command Valgrind runs, failing when the target sets it
/// itself, since its value would decide which code a count runs.
pub(crate) fn mask_rdrand(command: &mut Command, label: &str) -> Result<(), String> {
	if let Some(value) = launched(command).get(OsStr::new(IA32CAP)) {
		return Err(format!("{label}: {}", ia32cap_set(value)));
	}
	command.env(IA32CAP, NO_RDRAND);
	Ok(())
}

/// Why a run with [`IA32CAP`] set to `value` fails.
pub(crate) fn ia32cap_set(value: &OsStr) -> String {
	format!(
		"{IA32CAP} is set to {}, but sim sets it to {NO_RDRAND} itself, hiding RDRAND from OpenSSL-family \
		 libraries so their randomness repeats: unset it",
		value.to_string_lossy()
	)
}

/// The whole environment `command` launches with, with `preload` first in `LD_PRELOAD`, and when
/// `padded`, padded to [`LAUNCH`] bytes so a counted process starts at the same stack address.
pub(crate) fn environment(
	command: &Command,
	preload: &Path,
	label: &str,
	padded: bool,
) -> Result<BTreeMap<OsString, OsString>, String> {
	let mut env = launched(command);
	// First, so its randomness and clock stand in front of any other preload's.
	let mut preloads = preload.as_os_str().to_owned();
	if let Some(others) = env.get(OsStr::new(PRELOAD)).filter(|others| !others.is_empty()) {
		// A padded launch counts exactly, and another library could replace a function a count
		// runs without any input the fingerprint holds.
		if padded {
			return Err(format!(
				"{label}: {PRELOAD} loads {} beside swole's preload, which would run inside an exact count the \
				 fingerprint does not describe: unset it",
				others.to_string_lossy()
			));
		}
		preloads.push(":");
		preloads.push(others);
	}
	env.insert(PRELOAD.into(), preloads);
	if padded {
		let args: Vec<&OsStr> = std::iter::once(command.get_program())
			.chain(command.get_args())
			.collect();
		pad(&mut env, &args, LAUNCH).map_err(|err| format!("{label}: {err}"))?;
	}
	Ok(env)
}

/// Runs one job natively, once for each of `passes`, its benchmark counted by that pass's perf
/// counters of `pmu` on its CPUs, with the library at `preload`, each pass's output under `dir`,
/// and reads what they counted: with counters every thread inherits when `threaded`, or once a
/// pass sees another thread run beside a call, whose work counters of the calling thread miss.
fn native(
	job: &Job,
	dir: &Path,
	preload: &Path,
	pmu: &perf::Pmu,
	passes: &[perf::Pass],
	staged: &Staged,
	threaded: bool,
) -> Measured {
	let label = &job.label;
	let mut every_thread = threaded;
	let (values, first, libcs, throughput, runs, trace) = 'count: loop {
		// Each pass's process read what the first did, so their traces join, starting from the first's.
		let mut trace: Option<inputs::Trace> = None;
		let mut values = Vec::new();
		// Each pass's recorded counts, a process of its own counting the same call.
		let mut runs = Vec::new();
		let mut libcs: Vec<(String, Option<String>)> = Vec::new();
		let mut first: Option<perf::Reading> = None;
		let mut throughput = None;
		for (i, pass) in passes.iter().enumerate() {
			let dir = dir.join(format!("pass-{}", i + 1));
			std::fs::create_dir_all(&dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
			let path = dir.join("stdout");
			let stdout = std::fs::File::create(&path).map_err(|e| format!("cannot create {}: {e}", path.display()))?;
			let errors = dir.join("stderr");
			let stderr =
				std::fs::File::create(&errors).map_err(|e| format!("cannot create {}: {e}", errors.display()))?;
			let mut command = staged.command(job)?;
			perf::launch(
				&mut command,
				&pmu.cpus,
				pass,
				perf::Launch {
					fixed: true,
					every_thread,
				},
			);
			// Set before the launch is padded, which then takes up whatever length the path has.
			command.env(inputs::DIR, &dir);
			let env = environment(&command, preload, label, true)?;
			command
				.env_clear()
				.envs(env)
				.stdin(std::process::Stdio::null())
				.stdout(stdout)
				.stderr(stderr);
			let mut child = command.spawn().map_err(|e| format!("cannot run {label}: {e}"))?;
			// Counters open in the child before it execs the benchmark, which keeps its process.
			let pid = child.id().to_string();
			let status = child.wait().map_err(|e| format!("cannot run {label}: {e}"))?;
			if !status.success() {
				return Err(format!(
					"{label} failed ({status}){}; its output is in {}",
					reason(&errors),
					dir.display()
				));
			}
			let text = printed(&path)?;
			let declared = metrics::Throughput::declared(&text).map_err(|err| format!("{label}: {err}"))?;
			let declared = job.expect.as_ref().and_then(|name| declared.get(name).copied());
			match &throughput {
				None => throughput = Some(declared),
				Some(first) if *first != declared => {
					return Err(format!("{label} declared another throughput in each pass"));
				}
				Some(_) => {}
			}
			let mut recorded = recorded::parse(&text).map_err(|err| format!("{label}: {err}"))?;
			runs.push(
				job.expect
					.as_ref()
					.and_then(|name| recorded.remove(name))
					.unwrap_or_default(),
			);
			let mut readings = perf::readings(&text, pass.len()).map_err(|err| format!("{label}: {err}"))?;
			let reading = match (&job.expect, readings.len()) {
				(Some(name), 1) if readings[0].name == *name => readings.remove(0),
				(_, 0) => {
					return Err(format!(
						"{label} printed no perf count; its output is in {}",
						dir.display()
					));
				}
				_ => {
					let found: Vec<&str> = readings.iter().map(|reading| reading.name.as_str()).collect();
					return Err(format!(
						"{label} should count itself alone, but counted [{}]; its output is in {}",
						found.join(", "),
						dir.display()
					));
				}
			};
			// The calling thread's counters missed the other thread, so every pass counts again,
			// with counters every thread inherits.
			if reading.threaded && !every_thread {
				every_thread = true;
				continue 'count;
			}
			let verified = reading
				.libc
				.as_deref()
				.map(fingerprint::validate_libc_record)
				.transpose()?;
			libcs.push((label.clone(), verified));
			let read = inputs::Trace::read(&dir, &[&pid], label)?;
			match &mut trace {
				Some(trace) => trace.extend(&read),
				None => trace = Some(read),
			}
			values.push(reading.values.clone());
			first.get_or_insert(reading);
		}
		break (
			values,
			first.expect("a host that counts has a pass"),
			libcs,
			throughput,
			runs,
			trace.expect("a host that counts has a pass"),
		);
	};
	let libc = fingerprint::require_single_libc(
		libcs.iter().map(|(label, libc)| (label.as_str(), libc.as_deref())),
		true,
	)?;
	let values: Vec<(Vec<u64>, u64)> = values.into_iter().map(|values| (values, 1)).collect();
	let mut details = perf::measures(passes, &values);
	let count = details
		.iter()
		.find(|measure| measure.name == "instructions:u")
		.map(|measure| measure.value as u64)
		.expect("every pass plan counts user-space instructions");
	if let Some(usage) = first.usage {
		details.extend(usage.measures(1));
	}
	details.extend(recorded::runs(&runs));
	// Before any median, which takes a measure by its name, could merge a counter with swole's own.
	recorded::distinct(label, &details)?;
	Ok(vec![Found {
		name: first.name,
		count,
		// Counted by every thread once one ran, so sampled however this run went.
		threaded: every_thread,
		libc,
		details,
		throughput: throughput.flatten(),
		allocs: None,
		heap_input_error: None,
		functions: callgrind::Functions::new(),
		callers: callgrind::Callers::new(),
		stacks: sites::Stacks::new(),
		inputs: trace,
	}])
}

/// What one job's run under Valgrind printed and profiled.
struct Profiled {
	stdout: String,
	benchmarks: Vec<callgrind::Benchmark>,
	/// The processes that measured a benchmark.
	pids: Vec<String>,
	loader: Option<preload::Loader>,
	/// How a read of the loader's search path the launch set is traced, and labels a series.
	library_path: Option<inputs::LibraryPathRead>,
}

/// The variable that has the preload fail a process unless Rust's `available_parallelism` would
/// count one CPU, and serve it an empty cgroup membership, set on each process `sim` pins.
pub(crate) const ONE_CPU: &str = "SWOLE_ONE_CPU";

/// The CPU a `sim` count started now is pinned to, so a benchmark that sizes its work by the CPUs
/// it may use counts the same on every host: the one the calling thread runs on, which swole may
/// use, and which spreads counts as the scheduler spreads their threads. Any one counts the same.
pub(crate) fn sim_cpu() -> Result<usize, String> {
	#[cfg(target_os = "linux")]
	{
		unsafe extern "C" {
			fn sched_getcpu() -> i32;
		}
		// SAFETY: it takes nothing.
		let cpu = unsafe { sched_getcpu() };
		usize::try_from(cpu)
			.map_err(|_| format!("cannot find the CPU swole runs on: {}", std::io::Error::last_os_error()))
	}
	#[cfg(not(target_os = "linux"))]
	Err("sim pins its counts to a CPU on Linux alone".to_owned())
}

/// The sites a Valgrind run of `job` patches, each a file offset and the bytes written there, with
/// [`patch::PATCHES`] set on `command` to name them to the preload: those of a harness benchmark,
/// whose harness tells the preload which call it measures, so a site inside one fails the run.
/// A program and CodSpeed's crates say no such thing, and run as they are built.
pub(crate) fn patches(job: &Job, command: &mut Command) -> Result<Vec<(u64, Vec<u8>)>, String> {
	#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
	if job.watched() {
		let patch = patch::prepare(command)?;
		if !patch.sites.is_empty() {
			command.env(patch::PATCHES, patch.table());
		}
		return Ok(patch.writes());
	}
	let _ = (job, command);
	Ok(Vec::new())
}

/// Runs one job under Valgrind on `cpu` alone with the library at `preload` in every process, its
/// profiles and output in `dir`, and reads what it profiled, as finely as `detail` says.
fn profile(job: &Job, dir: &Path, preload: &Path, detail: Dump, cpu: usize) -> Result<Profiled, String> {
	let label = &job.label;
	let mut command = job.command();
	resolve_valgrind_lib(&mut command)?;
	mask_rdrand(&mut command, label)?;
	// Set before the launch is padded, which then takes up whatever length the path has.
	command.env(inputs::DIR, dir).env(ONE_CPU, "1");
	// A `--program`'s shell inherits swole's environment, whose counter settings are a native count's.
	// Removed before the launch is padded, which they would otherwise leave shorter than it was sized.
	command
		.env_remove(perf::COUNTERS)
		.env_remove(perf::INHERIT)
		.env_remove(perf::ITERATIONS);
	let patches = patches(job, &mut command).map_err(|err| format!("{label}: {err}"))?;
	let launch = Launch::new(&command, &job.owned, &patches).map_err(|err| format!("{label}: {err}"))?;
	let command = launch.command(&command);
	std::fs::create_dir_all(dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
	let file = |name: &str| {
		std::fs::File::create(dir.join(name)).map_err(|e| format!("cannot create {}: {e}", dir.join(name).display()))
	};
	// Valgrind expands every `%` in a file name, so one in the directory's stands for itself.
	let escaped = dir.to_str().ok_or("a job's directory is not UTF-8")?.replace('%', "%%");
	let mut valgrind = valgrind(detail)?;
	perf::pin_command(&mut valgrind, &[cpu]);
	valgrind
		.arg(format!("--callgrind-out-file={escaped}/callgrind.%p"))
		.arg(format!("--log-file={escaped}/valgrind.%p.log"))
		.arg(command.get_program())
		.args(command.get_args())
		.stdin(std::process::Stdio::null())
		.stdout(file("stdout")?)
		.stderr(file("stderr")?);
	if let Some(cwd) = command.get_current_dir() {
		valgrind.current_dir(cwd);
	}
	let env = environment(&command, preload, label, true)?;
	valgrind.env_clear().envs(env);
	let status = valgrind.status().map_err(|e| format!("cannot run valgrind: {e}"))?;
	if !status.success() {
		return Err(format!(
			"{label} failed under Valgrind ({status}){}; its output is in {}",
			reason(&dir.join("stderr")),
			dir.display()
		));
	}
	let stdout = printed(&dir.join("stdout"))?;
	let mut benchmarks = Vec::new();
	let mut entries: Vec<_> = std::fs::read_dir(dir)
		.map_err(|e| format!("cannot read {}: {e}", dir.display()))?
		.map(|entry| entry.map(|entry| entry.path()))
		.collect::<Result<_, _>>()
		.map_err(|e| format!("cannot read {}: {e}", dir.display()))?;
	entries.sort();
	let mut pids = Vec::new();
	let mut loader = None;
	for path in entries {
		if !path
			.file_name()
			.is_some_and(|name| name.to_string_lossy().starts_with("callgrind."))
		{
			continue;
		}
		let text = std::fs::read_to_string(&path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
		let what = path.display().to_string();
		let found = match detail {
			Dump::Function => callgrind::parse(&text, &what)?,
			Dump::Instruction => callgrind::parse_detailed(&text, &what)?,
		};
		if !found.is_empty() {
			// `callgrind.<pid>`, then `.<n>` for each dump after the first.
			let name = path.file_name().expect("listed").to_string_lossy();
			let pid = name["callgrind.".len()..].split('.').next().unwrap_or_default();
			if !pids.iter().any(|seen| seen == pid) {
				let loaded = preload::Loader::read(dir, pid, label)?;
				if let Some(first) = &loader
					&& first != &loaded
				{
					return Err(format!(
						"{label} measured processes with different loaders ({first:?}, {loaded:?})"
					));
				}
				loader = Some(loaded);
				pids.push(pid.to_owned());
			}
		}
		benchmarks.extend(found);
	}
	Ok(Profiled {
		stdout,
		benchmarks,
		pids,
		loader,
		library_path: launch.library_path_read(),
	})
}

/// Runs one job under Valgrind, as [`profile`] does, and reads what it measured.
fn one(job: &Job, dir: &Path, preload: &Path, valgrind_dir: &str, cpu: usize) -> Measured {
	let label = &job.label;
	let Profiled {
		stdout,
		benchmarks,
		pids,
		loader,
		library_path,
	} = profile(job, dir, preload, Dump::Function, cpu)?;
	if let Some(loader) = &loader
		&& loader.valgrind != valgrind_dir
	{
		return Err(format!(
			"{label}: Valgrind used library directory {:?}, but the CPU probe used {valgrind_dir:?}; check VALGRIND_LIB for the job and the runner",
			loader.valgrind
		));
	}
	let threads = perf::threads(&stdout);
	let declared = metrics::Throughput::declared(&stdout).map_err(|err| format!("{label}: {err}"))?;
	let mut recorded = recorded::parse(&stdout).map_err(|err| format!("{label}: {err}"))?;
	let mut measured = Vec::new();
	for benchmark in benchmarks {
		let mut details = benchmark.costs.measures();
		details.extend(recorded.remove(&benchmark.name).unwrap_or_default());
		// Before any median, which takes a measure by its name, could merge a counter with
		// swole's own.
		recorded::distinct(&benchmark.name, &details)?;
		measured.push(Found {
			threaded: threads.contains(&benchmark.name),
			throughput: declared.get(&benchmark.name).copied(),
			name: benchmark.name,
			count: benchmark.costs.ir(),
			libc: loader.as_ref().map(|loader| loader.libc.clone()),
			details,
			allocs: None,
			heap_input_error: None,
			functions: benchmark.functions,
			callers: benchmark.callers,
			stacks: benchmark.stacks,
			inputs: inputs::Trace::default(),
		});
	}
	// Every process of the job read what its benchmarks depend on, a shell's as a program's.
	let pids: Vec<&str> = pids.iter().map(String::as_str).collect();
	let mut trace = inputs::Trace::read(dir, &pids, label)?;
	trace.linked_library_path(library_path.as_ref());
	for found in &mut measured {
		found.inputs = trace.clone();
	}
	match &job.expect {
		Some(name) => match measured.as_slice() {
			[only] if only.name == *name => {}
			_ => {
				let found: Vec<&str> = measured.iter().map(|found| found.name.as_str()).collect();
				return Err(format!(
					"{label} should measure itself alone, but measured [{}]",
					found.join(", ")
				));
			}
		},
		None if measured.is_empty() => return Err(format!("{label} measured no benchmark")),
		None => {}
	}
	if let Some(name) = recorded.keys().next() {
		return Err(format!(
			"{label} recorded counts of {name}, which Valgrind counted nothing of"
		));
	}
	Ok(measured)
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

	#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
	pub(super) fn harness_job(command: Command) -> Job {
		Job {
			label: "fixture".to_owned(),
			command,
			expect: Some("fixture".to_owned()),
			codspeed: false,
			build: Default::default(),
			owned: Default::default(),
			scratch: Default::default(),
			rustflags: Default::default(),
			valgrind_only: false,
		}
	}

	#[test]
	fn needs_the_valgrind_that_turns_debuginfod_off() {
		for old in ["valgrind-3.18.1", "valgrind-3.19.0", "valgrind", ""] {
			assert!(supported(old).unwrap_err().contains("3.20 or later"), "{old}");
		}
		for new in ["valgrind-3.20.0", "valgrind-3.27.1", "valgrind-4.0.0.SVN"] {
			supported(new).unwrap();
		}
	}

	#[test]
	fn a_ratio_some_sample_leaves_undefined_drops_but_a_counter_fails() {
		let split = |value| Measure::new("topdown branch mispredicts", value, "%");
		let counter = |value| Measure::new("cycles:u", value, "events");
		// Whichever round counted no mispredict or restart, the split goes and the counter stays.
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
		// A lone sample that is itself a spread, as quick's passes that disagreed on a recorded
		// count give, stays one, and widens a median of several.
		let spread = |value, spread| Measure {
			spread,
			..Measure::new("turns", value, recorded::UNIT)
		};
		let lone = summarize(&[vec![spread(5.0, Some((3.0, 5.0)))]]).unwrap();
		assert_eq!(lone[0].spread, Some((3.0, 5.0)));
		let several = summarize(&[vec![spread(5.0, Some((3.0, 5.0)))], vec![spread(4.0, None)]]).unwrap();
		assert_eq!(several[0].spread, Some((3.0, 5.0)));
		assert_eq!(summarize(&[vec![spread(5.0, None)]]).unwrap()[0].spread, None);
	}

	#[test]
	fn summarizes_topdown_shares_as_one_partition() {
		// The first three shares each have a median of 50% across these rounds.
		let samples = [[50.0, 50.0, 0.0, 0.0], [50.0, 0.0, 50.0, 0.0], [0.0, 50.0, 50.0, 0.0]].map(|shares| {
			perf::LEVEL_ONE
				.into_iter()
				.zip(shares)
				.map(|(name, share)| Measure::new(name, share, "%"))
				.collect()
		});
		let shares = summarize(&samples).unwrap();
		assert_eq!(shares.iter().map(|share| share.value).sum::<f64>(), 100.0);
		assert!(shares[..3].iter().all(|share| share.spread == Some((0.0, 50.0))));
	}

	#[test]
	fn a_list_holds_one_name_a_line() {
		let wanted = names("a::b\n\n  c[1]  \na::b\n");
		assert_eq!(wanted.into_iter().collect::<Vec<_>>(), ["a::b", "c[1]"]);
	}

	#[test]
	fn allowing_absent_names_fails_only_when_all_are() {
		let wanted = names("a\nb\n");
		let has = |names: &'static [&str]| move |name: &String| names.contains(&name.as_str());
		assert_eq!(absent(&wanted, has(&["a", "b"]), false), Ok(vec![]));
		assert!(absent(&wanted, has(&["a"]), false).is_err());
		assert_eq!(absent(&wanted, has(&["a"]), true), Ok(vec!["b"]));
		assert_eq!(
			absent(&wanted, has(&[]), true),
			Err("no benchmark is named a, b".to_owned())
		);
	}

	#[test]
	fn refuses_a_stack_limit_too_small_to_pad_under() {
		let limits = |soft: &str| format!("Limit Soft Limit Hard Limit Units\nMax stack size {soft} unlimited bytes\n");
		let sim = LAUNCH + VALGRIND_ROOM;
		assert!(fits(&limits("8388608"), sim).is_ok());
		assert!(fits(&limits("unlimited"), sim).is_ok());
		assert!(fits(&limits("2097152"), sim).unwrap_err().contains("ulimit -s"));
		assert!(fits("Max open files 1024 1024 files\n", sim).is_err());
		// A launch with no Valgrind beside it, as bench's, fits a limit that sim's does not.
		assert!(fits(&limits("4194304"), sim).is_err());
		assert!(fits(&limits("4194304"), 960 * 1024).is_ok());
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
				let launch = Launch::new(&command, &BTreeMap::new(), &[]).unwrap();
				assert!(!std::fs::symlink_metadata(&launch.path).unwrap().is_symlink());
				assert_eq!(std::fs::read(&launch.path).unwrap(), std::fs::read(&exe).unwrap());
				assert_eq!(launch.path.file_name().unwrap(), "bench");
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
		let launch = Launch::new(&Command::new(&link), &BTreeMap::new(), &[]).unwrap();
		assert_eq!(launch.path.file_name().unwrap(), "linked");
		assert!(!std::fs::symlink_metadata(&launch.path).unwrap().is_symlink());
		assert_eq!(
			launch.command(&Command::new(&link)).output().unwrap().stdout,
			launch.path.as_os_str().as_encoded_bytes()
		);
		drop(launch);
		let mut missing = Command::new("bench");
		missing.env("PATH", "/nonexistent");
		assert!(Launch::new(&missing, &BTreeMap::new(), &[]).is_err());
		std::fs::remove_dir_all(&root).unwrap();
	}

	/// Each loader search entry under a directory the build owns becomes a link of one length to
	/// it, in its place, whatever the build's path; any other entry stays as it is.
	#[test]
	#[cfg(unix)]
	fn links_the_build_s_library_directories_at_one_length() {
		let root = std::env::temp_dir().join(format!("swole-launch-libraries-{}", std::process::id()));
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
			let launch = Launch::new(&command, &owned, &[]).unwrap();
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
					Launch::new(&command, &owned, &[])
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
		std::fs::remove_dir_all(&root).unwrap();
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
		std::fs::create_dir_all(&dir).unwrap();
		let shm = dir.join("true");
		std::fs::copy(executable(&Command::new("true")).unwrap(), &shm).unwrap();
		let commands = [Command::new("true"), Command::new(&shm)];
		std::thread::scope(|scope| {
			for _ in 0..8 {
				scope.spawn(|| {
					for _ in 0..200 {
						for command in &commands {
							let launch = Launch::new(command, &BTreeMap::new(), &[]).unwrap();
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
		std::fs::remove_dir_all(&dir).unwrap();
	}

	#[test]
	fn options_keep_programs_and_cargo_args_apart() {
		let args = |list: &[&str]| list.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
		let sim = |list: &[&str]| Options::parse(&args(list), Mode::Sim, false);
		let options = sim(&["--jobs", "3", "--", "-p", "net", "--features", "x"]).unwrap();
		assert_eq!(options.jobs, Some(3));
		assert_eq!(options.cargo, ["-p", "net", "--features", "x"]);
		assert!(sim(&["--program", "a", "--", "-p", "net"]).is_err());
		assert!(sim(&["--build", "make"]).is_err());
		assert!(sim(&["--jobs", "0"]).is_err());
		assert!(sim(&["--jobs"]).is_err());
		assert!(sim(&["--frobnicate"]).is_err());
		assert!(sim(&["--allow-missing"]).is_err());
		// A quick count writes its own host's series, but no compare writes any.
		assert!(Options::parse(&args(&["--out", "m.json"]), Mode::Quick, false).is_ok());
		assert!(Options::parse(&args(&["--out", "m.json"]), Mode::Quick, true).is_err());
		assert!(Options::parse(&args(&["--out", "m.json"]), Mode::Sim, true).is_err());
		assert!(Options::parse(&args(&["--out", "m.json"]), Mode::Bench, true).is_ok());
		assert!(Options::parse(&args(&["--program", "a"]), Mode::Quick, false).is_err());
		assert!(Options::parse(&args(&["--program", "a"]), Mode::Bench, false).is_err());
		assert!(Options::parse(&args(&["--jobs", "2"]), Mode::Bench, false).is_err());
	}

	#[test]
	fn options_shard_a_paired_bench_and_merge_its_reports_alone() {
		let args = |list: &[&str]| list.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
		let bench = |list: &[&str], base| Options::parse(&args(list), Mode::Bench, base);
		let sharded = bench(&["--shard", "2/3", "--report", "r.json"], true).unwrap();
		assert_eq!(sharded.shard, Some(shard::Shard { index: 2, total: 3 }));
		for bad in ["0/3", "4/3", "3/0", "x"] {
			assert!(bench(&["--shard", bad], true).is_err(), "{bad}");
		}
		// A shard of no suite: a standalone run, or a count.
		assert!(bench(&["--shard", "1/2"], false).is_err());
		assert!(Options::parse(&args(&["--shard", "1/2"]), Mode::Sim, true).is_err());
		let merging = bench(&["--merge", "a.json", "b.json", "--report", "m.json"], false).unwrap();
		assert_eq!(merging.merge, [PathBuf::from("a.json"), PathBuf::from("b.json")]);
		assert_eq!(merging.report, Some(PathBuf::from("m.json")));
		assert!(bench(&["--merge"], false).is_err());
		assert!(bench(&["--merge", "a.json"], true).is_err());
		assert!(Options::parse(&args(&["--merge", "a.json"]), Mode::Quick, false).is_err());
		for other in [
			&["--out", "m.json"][..],
			&["--shard", "1/2"],
			&["--all-details"],
			&["--", "-p", "x"],
		] {
			let mut list = vec!["--merge", "a.json"];
			list.extend(other);
			assert!(bench(&list, false).is_err(), "{other:?}");
		}
	}

	/// Options a user's `VALGRIND_OPTS` or `.valgrindrc` hold would move a count the fingerprint
	/// never sees, so Valgrind reads none of them: a log file they name is never written.
	#[cfg(target_os = "linux")]
	#[test]
	fn valgrind_reads_no_options_from_its_environment_or_directory() {
		let dir = std::env::temp_dir().join(format!("swole-valgrindrc-{}", std::process::id()));
		let _ = std::fs::remove_dir_all(&dir);
		std::fs::create_dir_all(&dir).unwrap();
		std::fs::write(
			dir.join(".valgrindrc"),
			format!("--log-file={}\n", dir.join("rc.log").display()),
		)
		.unwrap();
		let output = valgrind(Dump::Function)
			.unwrap()
			.arg("true")
			.current_dir(&dir)
			.env("VALGRIND_OPTS", format!("--log-file={}", dir.join("env.log").display()))
			.output()
			.unwrap();
		assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
		// It did run Callgrind, which writes a profile into its directory.
		let written: Vec<_> = std::fs::read_dir(&dir)
			.unwrap()
			.map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
			.collect();
		assert!(
			written.iter().any(|name| name.starts_with("callgrind.out")),
			"{written:?}"
		);
		assert!(!written.iter().any(|name| name.ends_with(".log")), "{written:?}");
		std::fs::remove_dir_all(&dir).unwrap();
	}
}
