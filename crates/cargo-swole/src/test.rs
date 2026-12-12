//! `swole test`: builds a Cargo workspace's tests once, linted by clippy-driver with warnings
//! denied, then runs them in parallel batches of one binary's tests, one test at a time a
//! process, so each test runs under a bound and a crash or hang names its test and the rest of
//! its batch still run.
//!
//! libtest's stdout only says which test a result, crash, or hang is for: a test's children share
//! it, and may print libtest's lines. The exit status and swole's own clock decide. A process
//! that exits zero inside its bound ran nothing that failed; one that ends any other way owes a
//! failure no rerun clears. Two tests can still deceive it: one that calls `exit(0)` itself, and
//! one that hands its own harness arguments to a child it runs.

pub(crate) mod cache;
mod libtest;
pub(crate) mod packages;
mod preload;
mod process;
#[cfg(target_os = "linux")]
pub(crate) mod sandbox;

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant, SystemTime};

use serde_json::Value;

use crate::cargo;
use libtest::{Event, Parser, Status};

/// The hidden argument that prints that mbx granted a batch its core, then runs the batch.
pub const GRANTED: &str = "__granted";

pub const USAGE: &str = "\
usage: swole test [<filter>...] [options] [-- cargo test args...]

Builds the Cargo workspace's tests, linted by clippy-driver with warnings denied, then runs each
test binary's tests in parallel batches, one test at a time in each, so each test is bounded and
a crash or hang names its test while the rest of its batch run on. A test that fails beside
others reruns alone, to tell a test that broke from one an earlier test's state broke. With
filters, runs only the tests whose names contain one. Cargo's configured target runner runs
each binary.

By default builds benches and examples alongside tests, with Cargo's required features
and library and binary test opt-outs. Benches run only with Cargo --bench or --benches.

Newly built binaries dispatch before untouched ones unless shuffled. Each group starts
with the newest binaries. A failed batch stops dispatch without interrupting running batches.

Dev and test builds default to line tables for panic backtraces and no debug info for build
dependencies. Cargo --config and CARGO_PROFILE_* overrides take precedence.

Native Linux batches get private loopback and IPC, a fresh writable TMPDIR and Cargo's test
environment with ambient variables removed, but for RUST_BACKTRACE and RUST_LOG. Private mounts
and Landlock restrict file changes to TMPDIR. Dynamically linked GNU x86_64 and aarch64 Linux
tests and native macOS tests, and the programs they launch (on macOS, those SIP does not strip
DYLD_INSERT_LIBRARIES from), inherit a deterministic clock and RNG. Sleeps, armed timers (on
Linux) and expired timed waits (including background library waits) abort that process. Cross, configured target runners and other hosts use their own environment, as
macOS's tests do apart from that clock and RNG.

A batch that passed in Linux's sandbox is cached with the workspace files its processes read, in swole's
cache directory and mbx's remote cache (when mbx's settings name one), and replays while those
files hold what they held, and RUST_LOG what it held, from any checkout of the workspace.
RUST_BACKTRACE, which prints only on a failure, never misses the cache. A batch whose processes
read host files outside the workspace fails instead. A cached build is recorded with the files
and variables it read, so a run of the same request, from any checkout, whose every package
still reads the same and whose every batch replays skips Cargo too.

options:
  --timeout <dur>   how long each test, and each binary's start-up, may run, as 500ms, 60s, or
                    5m (default: 60s); a test that runs a libtest harness of its own on the
                    same stdout, each of that harness's tests; a binary that is not libtest's
                    is bounded whole; listing a binary's tests gets at least 30s, so a short
                    value does not time out a slow runner before any test runs
  --jobs <n>        how many batches run at once (default: every core)
  --no-fail-fast    keep starting batches after a failure (running batches always finish)
  --no-clippy       build without clippy-driver's lints
  --allow-warnings  let a build that warns run its tests
  --no-sandbox      use the host network, filesystem and environment on native Linux
  --real-time       use the host clock and randomness, allowing sleeps and elapsed waits
  --time-warp       vary virtual clock steps and yield around waits (seeded by --shuffle)
  --shuffle <seed>  shuffle batch membership and dispatch order; nightly libtest also
                    shuffles within batches (stable libtest runs exact matches by name)
  --ignored         run only the tests marked #[ignore], such as those needing hardware
  --no-cache        neither replay nor record passing batches
  --cross           build and run through cross, whose containers get --init so a signal
                    reaches the test (needs --target)";

/// What to test, and how.
struct Options {
	filters: Vec<String>,
	timeout: Duration,
	jobs: Option<usize>,
	fail_fast: bool,
	clippy: bool,
	allow_warnings: bool,
	/// Whether to run only the ignored tests, as libtest's `--ignored`.
	ignored: bool,
	cross: bool,
	sandbox: bool,
	strict: bool,
	warp: bool,
	shuffle: Option<u64>,
	cache: bool,
	cargo: Vec<String>,
}

impl Options {
	fn selects_targets(&self) -> bool {
		self.cargo.iter().any(|arg| cargo::test_target_flag(arg))
	}

	fn runs_benches(&self) -> bool {
		self.cargo
			.iter()
			.any(|arg| arg == "--bench" || arg.starts_with("--bench=") || arg == "--benches")
	}

	fn parse(args: &[String]) -> Result<Self, String> {
		let mut options = Options {
			filters: Vec::new(),
			timeout: Duration::from_secs(60),
			jobs: None,
			fail_fast: true,
			clippy: true,
			allow_warnings: false,
			ignored: false,
			cross: false,
			sandbox: true,
			strict: true,
			warp: false,
			shuffle: None,
			cache: true,
			cargo: Vec::new(),
		};
		let mut args = args.iter();
		while let Some(arg) = args.next() {
			let mut value = || args.next().ok_or(format!("{arg} takes a value\n\n{USAGE}"));
			match arg.as_str() {
				"--timeout" => options.timeout = duration(value()?)?,
				"--jobs" => {
					let jobs = value()?;
					options.jobs = Some(
						jobs.parse()
							.ok()
							.filter(|&n| n > 0)
							.ok_or(format!("--jobs {jobs} is not a count"))?,
					);
				}
				"--no-clippy" => options.clippy = false,
				"--no-fail-fast" => options.fail_fast = false,
				"--allow-warnings" => options.allow_warnings = true,
				"--ignored" => options.ignored = true,
				"--cross" => options.cross = true,
				"--no-sandbox" => options.sandbox = false,
				"--real-time" => options.strict = false,
				"--time-warp" => options.warp = true,
				"--no-cache" => options.cache = false,
				"--shuffle" => {
					options.shuffle = Some(
						value()?
							.parse()
							.map_err(|_| "--shuffle takes an unsigned 64-bit seed")?,
					)
				}
				"--" => options.cargo = args.by_ref().cloned().collect(),
				_ if arg.starts_with('-') => return Err(format!("unknown argument {arg}\n\n{USAGE}")),
				_ => options.filters.push(arg.clone()),
			}
		}
		let cargo = options.cargo.iter().take_while(|arg| *arg != "--");
		for arg in cargo {
			let refused = match arg.as_str() {
				"--doc" => "doc tests are no libtest binary swole can run",
				"--no-run" => "swole runs the tests it builds",
				_ if arg.starts_with("--message-format") => "swole reads Cargo's messages itself",
				_ => continue,
			};
			return Err(format!("cargo test {arg}: {refused}"));
		}
		if options.cargo.iter().any(|arg| arg == "--") {
			return Err("swole passes the test binaries their arguments itself: name tests with filters".to_owned());
		}
		if options.cross && targets(&options.cargo).is_empty() {
			return Err("--cross runs another target's tests: name it with -- --target <triple>".to_owned());
		}
		if options.warp && !options.strict {
			return Err("--time-warp needs the virtual clock: remove --real-time".into());
		}
		Ok(options)
	}

	/// Whether passing batches replay and are recorded: only those run where nothing of the
	/// host's moves them, on native Linux in the sandbox under the preload's clock and randomness,
	/// in an order no seed varies. A binary a configured runner launches is not cached either.
	fn caches(&self) -> bool {
		cfg!(target_os = "linux")
			&& self.cache
			&& self.sandbox
			&& self.strict
			&& !self.warp
			&& self.shuffle.is_none()
			&& !self.cross
	}
}

/// A duration as `--timeout` takes it: a whole number of milliseconds, seconds, or minutes.
fn duration(text: &str) -> Result<Duration, String> {
	let bad = || format!("--timeout {text} is not a duration such as 500ms, 60s, or 5m");
	let (number, unit) = text
		.find(|c: char| !c.is_ascii_digit())
		.map(|at| text.split_at(at))
		.ok_or_else(bad)?;
	let number: u64 = number.parse().map_err(|_| bad())?;
	let duration = match unit {
		"ms" => Duration::from_millis(number),
		"s" => Duration::from_secs(number),
		"m" => Duration::from_secs(number.checked_mul(60).ok_or_else(bad)?),
		_ => return Err(bad()),
	};
	if duration.is_zero() {
		return Err(format!("--timeout {text} leaves a test no time"));
	}
	if Instant::now().checked_add(duration).is_none() {
		return Err(format!("--timeout {text} is longer than this host's clock can count"));
	}
	Ok(duration)
}

/// The triples Cargo's `--target` flags among `args` name.
fn targets(args: &[String]) -> Vec<String> {
	let mut targets = Vec::new();
	let mut args = args.iter().take_while(|arg| *arg != "--");
	while let Some(arg) = args.next() {
		if arg == "--target" {
			targets.extend(args.next().cloned());
		} else if let Some(target) = arg.strip_prefix("--target=") {
			targets.push(target.to_owned());
		}
	}
	targets
}

/// How to launch one test binary.
enum Launch {
	/// The executable, as Cargo launches it: through the target's runner, from its package's
	/// directory, with the environment Cargo gives it.
	Native {
		executable: PathBuf,
		/// The target it was built for.
		triple: String,
		/// The manifest of the package that built it.
		manifest: PathBuf,
		local: bool,
		runner: Vec<OsString>,
		dir: PathBuf,
		env: BTreeMap<String, String>,
	},
	/// `cross test` with these arguments, which run only this binary.
	Cross { args: Vec<String> },
}

/// Cargo's rebuilt artifacts sort first, then the most recently written in each group.
#[derive(Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord)]
struct BuildPriority {
	fresh: bool,
	modified: Reverse<Option<SystemTime>>,
}

impl BuildPriority {
	fn new(fresh: bool, executable: &Path) -> Self {
		let modified = std::fs::metadata(executable).and_then(|stat| stat.modified()).ok();
		Self {
			fresh,
			modified: Reverse(modified),
		}
	}
}

/// A test binary the build made.
struct Binary {
	/// The package and target, as a test's name is shown beside.
	label: String,
	priority: BuildPriority,
	/// Whether libtest is its harness, which lists and runs its tests one at a time; one that is
	/// not runs whole, as one test.
	libtest: bool,
	shuffle: bool,
	launch: Launch,
}

impl Binary {
	fn native_linux(&self) -> bool {
		cfg!(target_os = "linux") && self.preloads()
	}

	/// Whether the test preload can load into the binary: one built for this Linux or macOS host
	/// and run with no runner, which may run it elsewhere or strip the loader's variables, as
	/// `xcrun simctl spawn` does.
	fn preloads(&self) -> bool {
		cfg!(any(target_os = "linux", target_os = "macos"))
			&& matches!(&self.launch, Launch::Native { local: true, .. })
	}
}

/// What every launch shares.
struct Run<'a> {
	options: &'a Options,
	/// mbx, when its scheduler paces test binaries, which then each wait for a core of its.
	mbx: Option<PathBuf>,
	/// swole itself, which runs a batch mbx granted.
	exe: PathBuf,
	workspace: Option<PathBuf>,
	preload: Option<PathBuf>,
	cache: Option<cache::Cache>,
}

impl Run<'_> {
	/// How to run `binary` with `args`.
	fn spawn(
		&self,
		binary: &Binary,
		args: &[String],
		reserve: bool,
		trace: bool,
	) -> Result<(Option<cargo::Scratch>, process::Child), String> {
		let (mut argv, dir): (Vec<OsString>, Option<&Path>) = match &binary.launch {
			Launch::Native {
				executable,
				runner,
				dir,
				..
			} => {
				let mut argv = runner.clone();
				argv.push(executable.into());
				(argv, Some(dir))
			}
			Launch::Cross { args } => {
				let mut argv: Vec<OsString> = std::iter::once("cross".into())
					.chain(args.iter().map(Into::into))
					.collect();
				argv.push("--".into());
				(argv, None)
			}
		};
		argv.extend(args.iter().map(Into::into));
		let mut scratch = None;
		if binary.preloads() && (self.workspace.is_some() || self.preload.is_some()) {
			let batch = cargo::Scratch::create()?;
			let batch_dir = batch
				.0
				.canonicalize()
				.map_err(|e| format!("cannot resolve test scratch: {e}"))?;
			let mut prefix: Vec<OsString> = vec![
				self.exe.clone().into(),
				BATCH.into(),
				batch_dir.into(),
				self.workspace.as_deref().unwrap_or(Path::new("")).into(),
				self.preload.as_deref().unwrap_or(Path::new("")).into(),
				if self.options.warp {
					self.options.shuffle.unwrap_or(0).to_string().into()
				} else {
					OsString::new()
				},
				if trace { "trace".into() } else { OsString::new() },
			];
			prefix.append(&mut argv);
			argv = prefix;
			scratch = Some(batch);
		}
		if reserve && let Some(mbx) = &self.mbx {
			let prefix: [OsString; 6] = [
				mbx.into(),
				"reserve".into(),
				"--cpus".into(),
				"1".into(),
				"--".into(),
				self.exe.clone().into(),
			];
			argv.splice(0..0, prefix.into_iter().chain(std::iter::once(GRANTED.into())));
		}
		let mut command = Command::new(&argv[0]);
		command.args(&argv[1..]);
		if let Some(dir) = dir {
			command.current_dir(dir);
		}
		match &binary.launch {
			Launch::Native { env, .. } => {
				if self.workspace.is_some() && binary.native_linux() {
					// mbx needs its real environment to reserve the core. Only the test reads Cargo's
					// scrubbed environment, after the reservation and before executing any test code.
					let path = scratch.as_ref().expect("sandbox has scratch").0.join("env.json");
					let bytes = serde_json::to_vec(env).map_err(|e| format!("cannot encode batch environment: {e}"))?;
					std::fs::write(path, bytes).map_err(|e| format!("cannot write batch environment: {e}"))?;
				} else {
					command.env_clear().envs(env);
				}
			}
			Launch::Cross { .. } => {
				// A container's first process is otherwise a shell that ignores SIGTERM.
				let opts = std::env::var("CROSS_CONTAINER_OPTS").unwrap_or_default();
				if !opts.split_whitespace().any(|opt| opt == "--init") {
					command.env("CROSS_CONTAINER_OPTS", format!("{opts} --init").trim_start());
				}
			}
		}
		// Each would change what libtest prints, which says which test runs.
		for name in [
			"RUST_TEST_NOCAPTURE",
			"RUST_TEST_THREADS",
			"RUST_TEST_SHUFFLE",
			"RUST_TEST_SHUFFLE_SEED",
		] {
			command.env_remove(name);
		}
		Ok((scratch, process::spawn(command)?))
	}
}

pub const BATCH: &str = "__test-batch";

/// Applies native batch isolation inside the reservation, immediately before exec: Linux's
/// sandbox and preload, or macOS's preload alone.
pub fn batch(args: &[String]) -> Result<(), String> {
	#[cfg(target_os = "linux")]
	return sandbox::exec(args);
	#[cfg(not(target_os = "linux"))]
	return preload::exec(args);
}

/// Runs as the command mbx reserved a core for: says so, then becomes the batch.
pub fn granted(args: &[String]) -> Result<(), String> {
	use std::os::unix::process::CommandExt;
	let (program, args) = args.split_first().ok_or("the granted batch takes a command")?;
	println!("{}", libtest::GRANTED);
	std::io::stdout()
		.flush()
		.map_err(|e| format!("cannot write stdout: {e}"))?;
	let err = Command::new(program).args(args).exec();
	Err(format!("cannot run {program}: {err}"))
}

/// Runs `swole test`.
pub fn test(args: &[String]) -> Result<(), String> {
	if args
		.iter()
		.take_while(|arg| *arg != "--")
		.any(|arg| arg == "-h" || arg == "--help")
	{
		println!("{USAGE}");
		return Ok(());
	}
	let mut options = Options::parse(args)?;
	// Key the injected Cargo flags alongside the caller's flags, including on a pre-build hit.
	let dir = std::env::current_dir().map_err(|e| format!("cannot read the current directory: {e}"))?;
	cargo::test_profile_defaults(&dir, &mut options.cargo)?;
	let started = Instant::now();
	let jobs = match options.jobs {
		Some(jobs) => jobs,
		None => std::thread::available_parallelism()
			.map_err(|e| format!("cannot count this host's cores: {e}"))?
			.get(),
	};
	let request = match options.caches() {
		true => packages::Request::new(&options.cargo, options.clippy, options.allow_warnings)?,
		false => None,
	};
	if let Some(request) = &request
		&& replay(&options, request, jobs, started)?
	{
		return Ok(());
	}
	// Target discovery reads manifests and directories before Cargo starts the build.
	let mut since = SystemTime::now();
	let dir = Path::new(".");
	let default_targets = !options.selects_targets();
	let mut metadata = (options.caches() || default_targets || options.cross)
		.then(|| cargo::workspace_metadata(dir, &options.cargo))
		.transpose()?;
	let mut layout = metadata
		.as_ref()
		.filter(|_| options.caches())
		.map(|metadata| cargo::metadata_layout(dir, &options.cargo, metadata))
		.transpose()?;
	if let Some((workspace, target)) = &layout
		&& settle(dir, &options.cargo, workspace, target)
	{
		// First-run writes can move missing target directories' observations. Start
		// again after those writes so metadata and the build share the same inputs.
		since = SystemTime::now();
		let settled = cargo::workspace_metadata(dir, &options.cargo)?;
		layout = Some(cargo::metadata_layout(dir, &options.cargo, &settled)?);
		metadata = Some(settled);
	}
	let targets = metadata
		.as_ref()
		.filter(|_| default_targets)
		.map(|metadata| cargo::default_test_targets(dir, &options.cargo, metadata))
		.transpose()?
		.unwrap_or_default();
	let mut units = packages::Built::default();
	if let (Some(_), Some(metadata)) = (&request, &metadata) {
		units.note_planned(metadata, &targets)?;
	}
	let mut binaries = build(
		dir,
		&options,
		metadata.as_ref(),
		targets,
		layout.as_ref().map(|(workspace, _)| workspace.as_path()),
		&mut units,
	)?;
	let built = started.elapsed();
	let local = binaries.iter().any(Binary::native_linux);
	let preloaded = binaries.iter().any(Binary::preloads);
	if options.shuffle.is_some() {
		// Cargo reports artifacts as their builds finish, which a cached build can reorder.
		binaries.sort_by(|a, b| a.label.cmp(&b.label));
	} else {
		binaries.sort_by_key(|binary| binary.priority);
	}
	let preload = (preloaded && options.strict).then(crate::preload::test).transpose()?;
	let cache = match (&layout, &preload) {
		(Some((workspace, target)), Some(preload)) if local => Some(cache::Cache::new(
			cache::Roots::new(workspace, Some(target))?,
			preload,
			cache::io_uring()?,
			&options,
		)?),
		_ => None,
	};
	let run = Run {
		options: &options,
		mbx: mbx(),
		exe: crate::perf::helper()?,
		workspace: (local && options.sandbox)
			.then(|| cargo::workspace_root(dir, &options.cargo))
			.transpose()?,
		preload,
		cache,
	};
	let digests: Vec<Option<(String, bool)>> = parallel(jobs, &binaries, |binary| digest(&run, binary))
		.into_iter()
		.collect::<Result<_, _>>()?;
	pinned(
		binaries
			.iter()
			.zip(&digests)
			.filter(|(_, digest)| digest.as_ref().is_some_and(|(_, pinned)| *pinned))
			.map(|(binary, _)| binary.label.as_str()),
	);
	let listed = parallel(jobs, &binaries, |binary| list(&run, binary, options.shuffle.is_some()));
	let mut seed = options.shuffle;
	let mut selected = Vec::new();
	let mut recorded = Vec::new();
	for (index, (binary, tests)) in binaries.iter_mut().zip(listed).enumerate() {
		let (tests, shuffle) = tests?;
		binary.shuffle = shuffle;
		if let (
			Some(cache),
			Some((digest, pinned)),
			Launch::Native {
				triple,
				manifest,
				dir,
				env,
				..
			},
		) = (&run.cache, &digests[index], &binary.launch)
		{
			recorded.push(packages::Binary {
				label: binary.label.clone(),
				libtest: binary.libtest,
				triple: triple.clone(),
				digest: digest.clone(),
				dir: cache.roots().portable(&dir.to_string_lossy()),
				env: cache.environment(env),
				tests: tests.clone(),
				checkout: pinned.then(|| cache.roots().checkout()[0].clone()),
				manifest: manifest.clone(),
			});
		}
		let mut tests = select(&options.filters, binary.libtest, &binary.label, tests);
		if !tests.is_empty() {
			if let Some(seed) = &mut seed {
				shuffle_order(&mut tests, seed);
			}
			selected.push((index, tests));
		}
	}
	// A build whose every binary the cache keys is recorded, so the next run of the same request
	// finds what it made without building.
	if let (Some(cache), Some(request)) = (&run.cache, &request)
		&& recorded.len() == binaries.len()
	{
		packages::record(cache, request, &units, &recorded, since, built)?;
	}
	let total: usize = selected.iter().map(|(_, tests)| tests.len()).sum();
	if total == 0 {
		return Err(if options.filters.is_empty() {
			"the build made no test".to_owned()
		} else {
			format!("no test's name contains {}", options.filters.join(" or "))
		});
	}
	let cached = |binary: usize| digests[binary].is_some();
	let batches = if let Some(seed) = &mut seed {
		let mut batches = batches(selected, jobs, cached);
		shuffle_order(&mut batches, seed);
		batches
	} else {
		let first_untouched = selected.partition_point(|(index, _)| !binaries[*index].priority.fresh);
		let untouched = selected.split_off(first_untouched);
		let mut scheduled = batches(selected, jobs, cached);
		scheduled.extend(batches(untouched, jobs, cached));
		scheduled
	};
	eprintln!(
		"swole: running {total} test{} in {} batch{} from {} binar{}, {jobs} at once, each bounded by {}",
		plural(total, "", "s"),
		batches.len(),
		plural(batches.len(), "", "es"),
		binaries.len(),
		plural(binaries.len(), "y", "ies"),
		seconds(options.timeout)
	);
	let mut outcomes = Vec::new();
	let mut finished = 0;
	let next = AtomicUsize::new(0);
	std::thread::scope(|scope| -> Result<(), String> {
		let (sender, receiver) = std::sync::mpsc::channel();
		for _ in 0..jobs.min(batches.len()) {
			let sender = sender.clone();
			let (run, batches, binaries, next, digests) = (&run, &batches, &binaries, &next, &digests);
			scope.spawn(move || {
				loop {
					let index = next.fetch_add(1, Ordering::SeqCst);
					let Some(batch) = batches.get(index) else { break };
					let binary = &binaries[batch.binary];
					let digest = digests[batch.binary].as_ref().map(|(digest, _)| digest.as_str());
					let result = dispatch(run, binary, batch.binary, &batch.tests, digest);
					let stop = result.as_ref().map_or(true, |outcomes| {
						run.options.fail_fast
							&& outcomes
								.iter()
								.any(|outcome| matches!(outcome.verdict, Verdict::Failed(_)))
					});
					if stop {
						// Stop taking batches: the run already failed.
						next.store(batches.len(), Ordering::SeqCst);
					}
					if sender.send(result).is_err() || stop {
						break;
					}
				}
			});
		}
		drop(sender);
		for result in receiver {
			process::yield_to_interrupt();
			finished += 1;
			for outcome in result? {
				if let Verdict::Failed(failure) = &outcome.verdict {
					print!("{}", failure.show(&binaries[outcome.binary].label, &outcome));
				}
				outcomes.push(outcome);
			}
		}
		Ok(())
	})?;
	process::yield_to_interrupt();
	if let Some(cache) = &run.cache {
		let hits = cache.hits.load(Ordering::Relaxed);
		if hits > 0 {
			eprintln!(
				"swole: {hits} of {finished} batch{} passed before with the same inputs, so their passes replayed from the test cache",
				plural(finished, "", "es")
			);
		}
	}
	let count = |want: fn(&Verdict) -> bool| outcomes.iter().filter(|o| want(&o.verdict)).count();
	let failed = count(|v| matches!(v, Verdict::Failed(_)));
	let skipped = batches.len() - finished;
	let skipped = if skipped == 0 {
		String::new()
	} else {
		format!(
			"; skipped {skipped} batch{} after a failure (--no-fail-fast runs all)",
			plural(skipped, "", "es")
		)
	};
	println!(
		"swole: {} passed, {failed} failed, {} ignored in {}{skipped}",
		count(|v| matches!(v, Verdict::Passed)),
		count(|v| matches!(v, Verdict::Ignored)),
		seconds(started.elapsed())
	);
	if failed == 0 {
		return Ok(());
	}
	println!("failures:");
	for outcome in &outcomes {
		if let Verdict::Failed(failure) = &outcome.verdict {
			print!("{}", failure.show(&binaries[outcome.binary].label, outcome));
		}
	}
	Err(format!("{failed} test{} failed", plural(failed, "", "s")))
}

/// The tests of a binary, `tests`, that `filters` select: each whose name, or for a binary
/// libtest does not run its label, contains one.
fn select(filters: &[String], libtest: bool, label: &str, tests: Vec<String>) -> Vec<String> {
	tests
		.into_iter()
		.filter(|name| {
			let shown = if libtest { name } else { label };
			filters.is_empty() || filters.iter().any(|filter| shown.contains(filter.as_str()))
		})
		.collect()
}

/// Says which test binaries, `labels`, hold the checkout's path, whose passes replay only here.
fn pinned<'a>(labels: impl Iterator<Item = &'a str>) {
	let labels: Vec<&str> = labels.collect();
	if !labels.is_empty() {
		eprintln!(
			"swole: {} hold{} the checkout's path, as env!(\"CARGO_MANIFEST_DIR\") compiles it in, so {} passes \
			 replay only in this checkout: read it at run time, as std::env::var(\"CARGO_MANIFEST_DIR\")",
			labels.join(", "),
			plural(labels.len(), "s", ""),
			plural(labels.len(), "its", "their")
		);
	}
}

/// Replays the run without building, when the test cache holds a build of `request` whose every
/// package still holds what it did, and a pass of every batch the run would launch of what it
/// made; whether it did.
fn replay(options: &Options, request: &packages::Request, jobs: usize, started: Instant) -> Result<bool, String> {
	let Ok(preload) = crate::preload::test() else {
		return Ok(false);
	};
	// A host that cannot sandbox a test may still run every test through a configured runner,
	// which only Cargo's build tells, so a failed probe is a miss here rather than an error.
	let Ok(io_uring) = cache::io_uring() else {
		return Ok(false);
	};
	let roots = cache::Roots::new(&request.root, None)?;
	let mut cache = cache::Cache::new(roots, &preload, io_uring, options)?;
	let Some(mut binaries) = packages::lookup(&mut cache, request)? else {
		return Ok(false);
	};
	// The build's key holds no `RUST_LOG`, which each test inherits from the caller as Cargo
	// passes it on, so the batch keys take the caller's rather than the recorded build's.
	if let Some(log) = request.log() {
		let log = cache.environment(
			&log.map(|log| ("RUST_LOG".to_owned(), log.to_owned()))
				.into_iter()
				.collect(),
		);
		for binary in &mut binaries {
			binary.env.remove("RUST_LOG");
			binary.env.extend(log.clone());
		}
	}
	let mut selected = Vec::new();
	for (index, binary) in binaries.iter().enumerate() {
		let tests = select(&options.filters, binary.libtest, &binary.label, binary.tests.clone());
		if !tests.is_empty() {
			selected.push((index, tests));
		}
	}
	let total: usize = selected.iter().map(|(_, tests)| tests.len()).sum();
	if total == 0 {
		return Ok(false);
	}
	let batches = batches(selected, jobs, |_| true);
	let replayed = parallel(jobs, &batches, |batch| {
		let binary = &binaries[batch.binary];
		let launch = cache::Launch {
			hash: &binary.digest,
			triple: &binary.triple,
			dir: &binary.dir,
			env: &binary.env,
		};
		cache.lookup(&cache.key(&launch, &batch.tests), None)
	});
	let mut outcomes = Vec::new();
	for (batch, replayed) in batches.iter().zip(replayed) {
		let Some(statuses) = replayed? else {
			return Ok(false);
		};
		outcomes.extend(statuses.into_iter().map(|(_, status)| (batch.binary, status)));
	}
	let packages: BTreeSet<&Path> = binaries.iter().map(|binary| binary.manifest.as_path()).collect();
	eprintln!(
		"swole: the build's inputs match a recorded build of {} package{}, so Cargo did not run",
		packages.len(),
		plural(packages.len(), "", "s")
	);
	pinned(
		binaries
			.iter()
			.filter(|binary| binary.checkout.is_some())
			.map(|binary| binary.label.as_str()),
	);
	eprintln!(
		"swole: running {total} test{} in {} batch{} from {} binar{}, {jobs} at once, each bounded by {}",
		plural(total, "", "s"),
		batches.len(),
		plural(batches.len(), "", "es"),
		binaries.len(),
		plural(binaries.len(), "y", "ies"),
		seconds(options.timeout)
	);
	eprintln!(
		"swole: {0} of {0} batch{1} passed before with the same inputs, so their passes replayed from the test cache",
		batches.len(),
		plural(batches.len(), "", "es")
	);
	let ignored = outcomes.iter().filter(|(_, status)| *status == Status::Ignored).count();
	println!(
		"swole: {} passed, 0 failed, {ignored} ignored in {}",
		outcomes.len() - ignored,
		seconds(started.elapsed())
	);
	Ok(true)
}

fn plural(n: usize, one: &'static str, many: &'static str) -> &'static str {
	if n == 1 { one } else { many }
}

fn seconds(duration: Duration) -> String {
	let text = format!("{:.3}", duration.as_secs_f64());
	format!("{}s", text.trim_end_matches('0').trim_end_matches('.'))
}

/// Runs `work` on each of `items`, `jobs` at once, returning each result in order.
fn parallel<T: Sync, R: Send>(jobs: usize, items: &[T], work: impl Fn(&T) -> R + Sync) -> Vec<R> {
	let next = AtomicUsize::new(0);
	let results: Vec<std::sync::Mutex<Option<R>>> = items.iter().map(|_| std::sync::Mutex::new(None)).collect();
	std::thread::scope(|scope| {
		for _ in 0..jobs.min(items.len()) {
			scope.spawn(|| {
				loop {
					let index = next.fetch_add(1, Ordering::SeqCst);
					let Some(item) = items.get(index) else { break };
					*results[index].lock().expect("a result lock is never poisoned") = Some(work(item));
				}
			});
		}
	});
	results
		.into_iter()
		.map(|result| {
			result
				.into_inner()
				.expect("a result lock is never poisoned")
				.expect("every item ran")
		})
		.collect()
}

/// mbx's path, when its scheduler paces test binaries and this process is not already inside a
/// reservation of its, as `mbx reserve` marks what it runs with `MBX_SCHED_DISABLE`.
fn mbx() -> Option<PathBuf> {
	if std::env::var_os("MBX_SCHED_DISABLE").is_some() {
		return None;
	}
	let mbx = crate::which("mbx")?;
	let on = |key: &str| {
		Command::new(&mbx)
			.args(["settings", "get", key])
			.stderr(Stdio::null())
			.output()
			.is_ok_and(|out| out.status.success() && out.stdout.trim_ascii() == b"true")
	};
	(on("scheduler.enabled") && on("scheduler.tests")).then_some(mbx)
}

/// The clippy-driver beside the toolchain's rustc, or else on `PATH`.
fn clippy_driver(config: &cargo_config2::Config) -> Result<PathBuf, String> {
	// Under a wrapper, the path is the wrapper's and the compiler is its first argument.
	let rustc = config.rustc();
	let out = Command::new(&rustc.path)
		.args(&rustc.args)
		.args(["--print", "sysroot"])
		.stderr(Stdio::inherit())
		.output()
		.map_err(|e| format!("cannot run rustc: {e}"))?;
	let sysroot = String::from_utf8_lossy(&out.stdout);
	let beside = Path::new(sysroot.trim()).join("bin/clippy-driver");
	if out.status.success() && beside.is_file() {
		return Ok(beside);
	}
	crate::which("clippy-driver").ok_or_else(|| {
		"swole test lints with clippy-driver, which this toolchain lacks: add clippy to it, or pass --no-clippy"
			.to_owned()
	})
}

/// A test binary a Cargo message reports built.
struct Artifact {
	executable: PathBuf,
	fresh: bool,
	kind: String,
	name: String,
	manifest: PathBuf,
	test: bool,
}

impl Artifact {
	fn runs(&self, options: &Options) -> bool {
		match self.kind.as_str() {
			"bench" => options.runs_benches(),
			"example" => self.test || options.selects_targets(),
			_ => true,
		}
	}
}

/// The test binary a cargo message reports built, if it reports one.
fn artifact(message: &Value) -> Result<Option<Artifact>, String> {
	if message["reason"] != "compiler-artifact" || message["profile"]["test"] != true {
		return Ok(None);
	}
	let Some(executable) = message["executable"].as_str() else {
		return Ok(None);
	};
	let field = |value: &Value, what: &str| {
		value
			.as_str()
			.map(str::to_owned)
			.ok_or(format!("cargo reported a test binary without {what}"))
	};
	Ok(Some(Artifact {
		executable: PathBuf::from(executable),
		fresh: message["fresh"].as_bool().unwrap_or(false),
		kind: field(&message["target"]["kind"][0], "a kind")?,
		name: field(&message["target"]["name"], "a name")?,
		manifest: PathBuf::from(field(&message["manifest_path"], "a manifest")?),
		test: message["target"]["test"] == true,
	}))
}

/// What a package's manifest says of a test binary: its package's name and version, and
/// whether libtest is its harness.
fn manifest(manifests: &mut BTreeMap<PathBuf, toml::Table>, artifact: &Artifact) -> Result<(String, bool), String> {
	let path = &artifact.manifest;
	if !manifests.contains_key(path) {
		let text = std::fs::read_to_string(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
		let table = text
			.parse()
			.map_err(|e| format!("cannot parse {}: {e}", path.display()))?;
		manifests.insert(path.clone(), table);
	}
	let table = &manifests[path];
	let name = table
		.get("package")
		.and_then(|package| package.get("name"))
		.and_then(toml::Value::as_str)
		.ok_or(format!("{} names no package", path.display()))?;
	let section = match artifact.kind.as_str() {
		kind @ ("test" | "bin" | "bench" | "example") => kind,
		_ => "lib",
	};
	let target = match section {
		"lib" => table.get("lib"),
		_ => table.get(section).and_then(toml::Value::as_array).and_then(|targets| {
			targets
				.iter()
				.find(|target| target.get("name").and_then(toml::Value::as_str) == Some(artifact.name.as_str()))
		}),
	};
	let libtest = target
		.and_then(|target| target.get("harness"))
		.and_then(toml::Value::as_bool)
		.unwrap_or(true);
	Ok((name.to_owned(), libtest))
}

/// How a binary is named beside its tests.
fn label(package: &str, artifact: &Artifact) -> String {
	match artifact.kind.as_str() {
		"lib" | "rlib" | "dylib" | "cdylib" | "staticlib" | "proc-macro" => package.to_owned(),
		"test" => format!("{package}::{}", artifact.name),
		kind => format!("{package}::{kind}/{}", artifact.name),
	}
}

/// What swole adds to every cargo test it runs, besides target selection.
fn shared_args(options: &Options, config: &cargo_config2::Config, args: &mut Vec<String>) -> Result<(), String> {
	if options.clippy {
		if let Some(wrapper) = &config.build.rustc_workspace_wrapper {
			return Err(format!(
				"Cargo's configuration already wraps rustc in {}, which clippy-driver would replace: pass --no-clippy",
				wrapper.display()
			));
		}
		// Under cross, the container's toolchain has its own.
		let driver = if options.cross {
			PathBuf::from("clippy-driver")
		} else {
			clippy_driver(config)?
		};
		let driver = driver.to_str().ok_or("clippy-driver's path is not UTF-8")?;
		args.push("--config".to_owned());
		args.push(format!("build.rustc-workspace-wrapper={}", toml::Value::from(driver)));
	}
	if !options.allow_warnings {
		// Unlike `-D warnings`, this leaves the compiler's flags, and so every cached artifact, as
		// they are.
		args.push("--config".to_owned());
		args.push("build.warnings=\"deny\"".to_owned());
	}
	Ok(())
}

/// Runs `cargo` with `args`, returning each test binary its messages report built, and noting
/// every unit they report in `units`.
fn artifacts(mut cargo: Command, units: &mut packages::Built) -> Result<Vec<Artifact>, String> {
	let mut child = cargo
		.stdout(Stdio::piped())
		.spawn()
		.map_err(|e| format!("cannot run {:?}: {e}", cargo.get_program()))?;
	let stdout = child.stdout.take().expect("stdout is piped");
	let built = (|| {
		let mut built = Vec::new();
		for line in BufReader::new(stdout).lines() {
			let line = line.map_err(|e| format!("cannot read cargo's output: {e}"))?;
			let message: Value =
				serde_json::from_str(&line).map_err(|e| format!("cargo printed a line not JSON ({e}): {line}"))?;
			built.extend(artifact(&message)?);
			units.note(&message)?;
		}
		Ok::<_, String>(built)
	})();
	let built = match built {
		Ok(built) => built,
		Err(err) => {
			let _ = child.kill();
			let _ = child.wait();
			return Err(err);
		}
	};
	let status = child.wait().map_err(|e| format!("cannot wait for cargo: {e}"))?;
	if !status.success() {
		return Err(format!("the build failed ({status})"));
	}
	Ok(built)
}

/// Writes what Cargo writes into a fresh checkout as it builds, a missing target directory and
/// `Cargo.lock`, before the build the record's window opens on, since those change the workspace
/// root, which an absent input there, such as `benches`, is keyed by. A failure is left to the build
/// to report. With `--locked` or `--frozen`, Cargo writes no lockfile, so none is resolved.
fn settle(dir: &Path, cargo: &[String], workspace: &Path, target: &Path) -> bool {
	let created = !target.is_dir() && std::fs::create_dir_all(target).is_ok();
	let args = || cargo.iter().take_while(|arg| *arg != "--");
	if workspace.join("Cargo.lock").exists() || args().any(|arg| arg == "--locked" || arg == "--frozen") {
		return created;
	}
	// Resolves as the build does, without downloading any crate it may not build.
	let mut command = Command::new("cargo");
	command.arg("generate-lockfile");
	if let Some(path) = cargo::manifest_path(cargo) {
		command.args(["--manifest-path", path]);
	}
	let mut rest = args();
	while let Some(arg) = rest.next() {
		match arg.as_str() {
			"--offline" | "--ignore-rust-version" => _ = command.arg(arg),
			"--config" => _ = command.arg(arg).args(rest.next()),
			_ if arg.starts_with("--config=") => _ = command.arg(arg),
			_ => {}
		}
	}
	let _ = command
		.current_dir(dir)
		.stdout(Stdio::null())
		.stderr(Stdio::null())
		.status();
	created || workspace.join("Cargo.lock").exists()
}

/// Builds the tests of the workspace in `dir`, and returns how to launch each test binary,
/// noting each unit the build reports in `units`. With `remap`, the workspace's root, everything
/// rustc writes names it by a placeholder instead, so another checkout builds the same binaries.
fn build(
	dir: &Path,
	options: &Options,
	metadata: Option<&Value>,
	mut shared: Vec<String>,
	remap: Option<&Path>,
	units: &mut packages::Built,
) -> Result<Vec<Binary>, String> {
	// From the absolute directory, so the library walks up to every config Cargo reads.
	let absolute = dir
		.canonicalize()
		.map_err(|e| format!("cannot resolve {}: {e}", dir.display()))?;
	let config = cargo_config2::Config::load_with_cwd(&absolute)
		.map_err(|e| format!("cannot read Cargo's configuration: {e}"))?;
	// Cargo's configuration as a library reads it misses `--config`, which would decide the runner.
	if let Some(source) = cargo::configured_cli(dir, &options.cargo, cargo::Setting::Runner)? {
		return Err(format!(
			"{source} sets a runner, which swole would not chain: set it in a config file or CARGO_TARGET_<TRIPLE>_RUNNER"
		));
	}
	// Nor `build.target`, which would decide the triples the capturing runner is set for.
	if targets(&options.cargo).is_empty()
		&& let Some(source) = cargo::configured_cli(dir, &options.cargo, cargo::Setting::Target)?
	{
		return Err(format!(
			"{source} sets build.target, which swole cannot read there: pass --target"
		));
	}
	let host = config
		.host_triple()
		.map_err(|e| format!("cannot tell the host's target: {e}"))?
		.to_owned();
	// Cargo reads `host-tuple`, from `--target` or its configuration, as the host's, which the
	// library takes literally. Each keeps the target Cargo got, which for a target spec's path is
	// the spec its runner's `cfg` is probed with, not only its name.
	let targets: Vec<(String, cargo_config2::TargetTriple)> = config
		.build_target_for_config(targets(&options.cargo))
		.map_err(|e| format!("cannot tell which targets the build is for: {e}"))?
		.into_iter()
		.map(|target| match target.triple() {
			"host-tuple" => (host.clone(), cargo_config2::TargetTriple::from(host.clone())),
			triple => (triple.to_owned(), target),
		})
		.collect();
	let triples: Vec<String> = targets.iter().map(|(triple, _)| triple.clone()).collect();
	// Cargo builds and runs a proc-macro's tests for the host, through the host's runner.
	let mut launched = targets;
	if !triples.contains(&host) {
		launched.push((host.clone(), cargo_config2::TargetTriple::from(host.clone())));
	}
	let mut runners: BTreeMap<String, Vec<OsString>> = BTreeMap::new();
	for (triple, target) in &launched {
		let runner = config
			.runner(target)
			.map_err(|e| format!("cannot read {triple}'s runner: {e}"))?
			.map(|runner| {
				std::iter::once(runner.path.into_os_string())
					.chain(runner.args)
					.collect()
			})
			.unwrap_or_default();
		runners.insert(triple.clone(), runner);
	}
	let launched: Vec<String> = launched.into_iter().map(|(triple, _)| triple).collect();
	shared_args(options, &config, &mut shared)?;
	let mut manifests = BTreeMap::new();
	eprintln!("swole: building tests in {}", dir.display());
	if options.cross {
		let metadata = metadata.expect("cross needs host workspace metadata");
		return cross(options, &host, &triples, &launched, &runners, &shared, metadata);
	}
	let captures = cargo::Scratch::create()?;
	let helper = crate::perf::helper()?;
	let helper = helper.to_str().ok_or("swole's own path is not UTF-8")?;
	// Only the variables Cargo's config is found by matter, and none of them may be other than UTF-8.
	let env: BTreeMap<String, String> = std::env::vars_os()
		.filter_map(|(name, value)| Some((name.into_string().ok()?, value.into_string().ok()?)))
		.collect();
	let configured_env = if cfg!(target_os = "linux") && options.sandbox {
		cargo::launch_env_keys(dir, &options.cargo, &env)?
	} else {
		BTreeSet::new()
	};
	let mut command = Command::new("cargo");
	command.args(["test", "--message-format=json-render-diagnostics"]);
	// Only a native Linux test without a runner is cached, so a build for no such target leaves
	// the rustflags to Cargo. A proc-macro's host tests in a build for another target then miss
	// across checkouts.
	let cacheable =
		cfg!(target_os = "linux") && triples.contains(&host) && runners.get(&host).is_some_and(Vec::is_empty);
	let (remapped, linked) = match remap.filter(|_| cacheable) {
		Some(root) => (
			cargo::add_rustflags(&mut command, dir, &options.cargo, &env, &cargo::remap(root)?)?,
			cargo::unused_rpaths(&env, root)?,
		),
		None => (None, BTreeMap::new()),
	};
	command.envs(&linked);
	for triple in &launched {
		// The triple's own key on the command line wins over the environment's and every config
		// file's, string, array, or `cfg`, and only this Cargo reads it, not one a build script
		// runs. It takes the type a config file gives the key, since Cargo merges the two.
		let runner = if cargo::string_runner(&absolute, &env, triple)? {
			// Cargo splits a string on whitespace, and finding swole by name would depend on the
			// PATH Cargo's `[env]` may set, so it goes by an absolute path without whitespace.
			let named = match helper.contains(char::is_whitespace) {
				false => helper.to_owned(),
				true => {
					let link = captures.0.join("swole");
					if !link.exists() {
						std::os::unix::fs::symlink(helper, &link)
							.map_err(|e| format!("cannot link {}: {e}", link.display()))?;
					}
					match link.to_str() {
						Some(link) if !link.contains(char::is_whitespace) => link.to_owned(),
						_ => {
							return Err(format!(
								"a config file sets {triple}'s runner as a string, which neither swole's path, {helper}, nor the temporary directory's, {}, can go in: both hold whitespace",
								captures.0.display()
							));
						}
					}
				}
			};
			toml::Value::from(format!("{named} {} --target {triple}", cargo::CAPTURE))
		} else {
			toml::Value::Array(
				[helper, cargo::CAPTURE, "--target", triple]
					.into_iter()
					.map(toml::Value::from)
					.collect(),
			)
		};
		command.args([
			"--config",
			&format!("target.{}.runner={runner}", toml::Value::from(triple.as_str())),
		]);
	}
	command
		.args(&shared)
		.args(&options.cargo)
		.env(cargo::CAPTURE_DIR, &captures.0)
		.current_dir(dir);
	let built = artifacts(command, units)?;
	let mut launches = cargo::launches(&captures.0)?;
	let mut binaries = Vec::new();
	for artifact in built {
		if !artifact.runs(options) {
			launches.remove(&artifact.executable);
			continue;
		}
		let (package, libtest) = manifest(&mut manifests, &artifact)?;
		let mut label = label(&package, &artifact);
		let launch = launches.remove(&artifact.executable).ok_or(format!(
			"cargo never launched test binary {label}, or launched it through a runner other than swole's"
		))?;
		if let Some(arg) = launch.args.iter().find(|arg| *arg != "--quiet") {
			return Err(format!(
				"cargo passed test binary {label} {arg}, which swole passes itself"
			));
		}
		let triple = launch.target.ok_or(format!("cargo launched {label} for no target"))?;
		if launched.len() > 1 {
			label = format!("{label} ({triple})");
		}
		let local = triple == host && runners[&triple].is_empty();
		let mut launch_env = without_mbx_session(launch.env)?;
		// Cargo hands the test the rustflags swole built with, where the caller's belong.
		if remapped.is_some() && launch_env.get("CARGO_ENCODED_RUSTFLAGS") == remapped.as_ref() {
			match env.get("CARGO_ENCODED_RUSTFLAGS") {
				Some(caller) => launch_env.insert("CARGO_ENCODED_RUSTFLAGS".to_owned(), caller.clone()),
				None => launch_env.remove("CARGO_ENCODED_RUSTFLAGS"),
			};
		}
		for (name, ours) in &linked {
			if launch_env.get(name) == Some(ours) {
				launch_env.insert(name.clone(), env[name].clone());
			}
		}
		if cfg!(target_os = "linux") && local && options.sandbox {
			// Cargo prepends its build and sysroot directories to the ambient loader path.
			// Only its additions get Landlock read access, even when the caller includes "/".
			if let Some(inherited) = env.get("LD_LIBRARY_PATH")
				&& !configured_env.contains("LD_LIBRARY_PATH")
				&& let Some(paths) = launch_env.get_mut("LD_LIBRARY_PATH")
			{
				let inherited: BTreeSet<_> = std::env::split_paths(inherited).collect();
				let cargo = std::env::split_paths(paths).filter(|p| !inherited.contains(p));
				*paths = std::env::join_paths(cargo)
					.map_err(|e| format!("cannot isolate Cargo's library paths: {e}"))?
					.into_string()
					.map_err(|_| "Cargo's library path is not UTF-8")?;
			}
			// The caller's diagnostics reach a failing test: `RUST_BACKTRACE` only prints on a
			// panic, so the test cache keys it not; `RUST_LOG` can move what a test does, so it does.
			launch_env.retain(|name, value| {
				matches!(
					name.as_str(),
					"PATH"
						| "LD_LIBRARY_PATH"
						| "CARGO" | "CARGO_MANIFEST_DIR"
						| "CARGO_MANIFEST_PATH"
						| "RUST_BACKTRACE" | "RUST_LOG"
				) || name.starts_with("CARGO_PKG_")
					|| name.starts_with("CARGO_BIN_EXE_")
					|| configured_env.contains(name)
					|| env.get(name) != Some(value)
			});
			for name in [
				"LD_PRELOAD",
				"LD_AUDIT",
				"RUST_TEST_NOCAPTURE",
				"RUST_TEST_THREADS",
				"RUST_TEST_SHUFFLE",
				"RUST_TEST_SHUFFLE_SEED",
			] {
				launch_env.remove(name);
			}
		}
		let priority = options
			.shuffle
			.is_none()
			.then(|| BuildPriority::new(artifact.fresh, &artifact.executable));
		binaries.push(Binary {
			label,
			priority: priority.unwrap_or_default(),
			libtest,
			shuffle: false,
			launch: Launch::Native {
				executable: artifact.executable,
				triple: triple.clone(),
				manifest: artifact.manifest,
				local,
				runner: runners[&triple].clone(),
				dir: launch.dir,
				env: launch_env,
			},
		});
	}
	Ok(binaries)
}

/// Builds the tests through `cross`, and returns how to launch each test binary: a `cross test`
/// of the whole build, whose runner runs only that binary, so each launch selects the packages
/// and features the build did. `launched` adds the host, whose runner a proc-macro's tests take.
fn cross(
	options: &Options,
	host: &str,
	triples: &[String],
	launched: &[String],
	runners: &BTreeMap<String, Vec<OsString>>,
	shared: &[String],
	metadata: &Value,
) -> Result<Vec<Binary>, String> {
	let configured: BTreeSet<String> = runners
		.iter()
		.filter(|(_, runner)| !runner.is_empty())
		.map(|(triple, _)| triple.clone())
		.collect();
	unchainable(host, triples, &configured, false)?;
	let (workspace, target) = cargo::metadata_layout(Path::new("."), &options.cargo, metadata)?;
	let members = members(metadata, &workspace)?;
	let mut command = Command::new("cross");
	command
		.args(["test", "--no-run", "--message-format=json-render-diagnostics"])
		.args(shared)
		.args(&options.cargo);
	let built = artifacts(command, &mut packages::Built::default())?;
	unchainable(
		host,
		triples,
		&configured,
		built.iter().any(|artifact| artifact.kind == "proc-macro"),
	)?;
	let mut binaries = Vec::new();
	let mut manifests = BTreeMap::new();
	for mut artifact in built {
		if !artifact.runs(options) {
			continue;
		}
		// The container's Cargo reports each path under its own mount of the workspace, such as
		// cross's `/project`. The executable runs there, but swole reads the manifest here.
		artifact.manifest = on_host(&artifact.manifest, &members)
			.ok_or(format!(
				"cross built a test binary of {}, which is no member of the workspace here",
				artifact.manifest.display()
			))?
			.to_owned();
		let (package, libtest) = manifest(&mut manifests, &artifact)?;
		let executable = artifact
			.executable
			.to_str()
			.ok_or("cross built a test binary at a path not UTF-8")?;
		let mut args: Vec<String> = std::iter::once("test".to_owned())
			.chain(shared.iter().cloned())
			.chain(options.cargo.iter().cloned())
			.collect();
		for triple in launched {
			// The runner cross's image sets, which the triple's key here replaces, is still in
			// the environment, so the script chains it, word-split as Cargo splits it.
			let variable = runner_variable(triple);
			// Cargo exits 101 however a test binary failed, so the script says how this one ended:
			// a shell's 128 plus the signal, for a crash.
			let script = format!(
				"case \"$1\" in {}) ;; *) exit 0 ;; esac; ${{{variable}}} \"$@\"; status=$?; printf '\\n{}%s\\001\\n' \"$status\"; exit \"$status\"",
				quote(executable),
				libtest::EXITED.replace('\u{1}', "\\001"),
			);
			let runner = toml::Value::Array(["sh", "-c", &script, "sh"].into_iter().map(toml::Value::from).collect());
			args.push("--config".to_owned());
			args.push(format!("target.{}.runner={runner}", toml::Value::from(triple.as_str())));
		}
		let priority = options.shuffle.is_none().then(|| {
			let local = cross_artifact_on_host(&artifact.executable, &workspace, &target);
			BuildPriority::new(artifact.fresh, &local)
		});
		binaries.push(Binary {
			label: label(&package, &artifact),
			priority: priority.unwrap_or_default(),
			libtest,
			shuffle: false,
			launch: Launch::Cross { args },
		});
	}
	Ok(binaries)
}

/// Refuses a runner Cargo's configuration sets that swole cannot chain under cross: a target's,
/// which cross's image would run in place of its own, and the host's once the build made a
/// proc-macro's tests, which run on the host through it.
fn unchainable(host: &str, triples: &[String], configured: &BTreeSet<String>, proc_macro: bool) -> Result<(), String> {
	if let Some(triple) = triples.iter().find(|triple| configured.contains(*triple)) {
		return Err(format!(
			"Cargo's configuration sets a runner for {triple}, which cross's image would run in place of its own"
		));
	}
	if proc_macro && !triples.iter().any(|triple| triple == host) && configured.contains(host) {
		return Err(format!(
			"Cargo's configuration sets a runner for {host}, which a proc-macro's tests run through, and swole's own runner for them would conflict with"
		));
	}
	Ok(())
}

/// The host's path of each workspace member's manifest and its path relative to the workspace.
fn members(metadata: &Value, root: &Path) -> Result<Vec<(PathBuf, PathBuf)>, String> {
	metadata["packages"]
		.as_array()
		.ok_or("cargo metadata listed no packages")?
		.iter()
		.map(|package| {
			let path = PathBuf::from(
				package["manifest_path"]
					.as_str()
					.ok_or("cargo metadata listed a package without a manifest")?,
			);
			let relative = path
				.strip_prefix(root)
				.map_err(|_| format!("{} is outside the workspace", path.display()))?
				.to_owned();
			Ok((path, relative))
		})
		.collect()
}

/// Translates cross's build-output mount, or its legacy project mount for an explicit target dir.
fn cross_artifact_on_host(executable: &Path, workspace: &Path, target: &Path) -> PathBuf {
	if executable.starts_with(target) || executable.starts_with(workspace) {
		return executable.to_owned();
	}
	if let Ok(relative) = executable.strip_prefix("/target") {
		target.join(relative)
	} else if let Ok(relative) = executable.strip_prefix("/project") {
		workspace.join(relative)
	} else {
		executable.to_owned()
	}
}

/// The host's path of a member's `manifest`, wherever the workspace was mounted: the member whose
/// path within the workspace it ends with, the longest when several do.
fn on_host<'a>(manifest: &Path, members: &'a [(PathBuf, PathBuf)]) -> Option<&'a Path> {
	members
		.iter()
		.filter(|(_, relative)| manifest.ends_with(relative))
		.max_by_key(|(_, relative)| relative.components().count())
		.map(|(path, _)| path.as_path())
}

/// A launch's environment as the caller gave it, without the build session mbx's Cargo shim
/// overlays, which has closed by the time the test runs: as mbx itself launches `cargo run`
/// (`application_environment` in mbx's `cli/launch.rs`), restoring each value it overwrote,
/// keeping Cargo's own `CARGO`, and putting the caller's PATH back behind what Cargo added.
fn without_mbx_session(mut env: BTreeMap<String, String>) -> Result<BTreeMap<String, String>, String> {
	let Some(restore) = env.remove("MBX_SESSION_RESTORE") else {
		return Ok(env);
	};
	let utf8 = |value: OsString| {
		value
			.into_string()
			.map_err(|value| format!("mbx restores {} to a value not UTF-8", value.to_string_lossy()))
	};
	let bad = |e| format!("cannot read mbx's MBX_SESSION_RESTORE: {e}");
	let restore: Vec<(OsString, Option<OsString>)> = serde_json::from_str(&restore).map_err(bad)?;
	let build: Option<OsString> = match env.get("MBX_SESSION_PATH") {
		Some(path) => serde_json::from_str(path).map_err(|e| format!("cannot read mbx's MBX_SESSION_PATH: {e}"))?,
		None => None,
	};
	let cargo = env.get("CARGO").cloned();
	let launch = env.get("PATH").cloned();
	for (name, value) in restore {
		let name = utf8(name)?;
		match value {
			Some(value) => env.insert(name, utf8(value)?),
			None => env.remove(&name),
		};
	}
	env.remove("MBX_LAUNCH_CAPTURE");
	env.remove("MBX_LAUNCH_FORWARD");
	if let Some(cargo) = cargo {
		env.insert("CARGO".to_owned(), cargo);
	}
	if let (Some(build), Some(launch)) = (build, launch) {
		let build: Vec<PathBuf> = std::env::split_paths(&build).collect();
		let mut paths: Vec<PathBuf> = std::env::split_paths(&launch).collect();
		// A PATH Cargo's `[env]` replaced the build's with stays as Cargo set it.
		let path = if paths.ends_with(&build) {
			paths.truncate(paths.len() - build.len());
			paths.extend(std::env::split_paths(env.get("PATH").map_or("", String::as_str)));
			utf8(std::env::join_paths(paths).map_err(|e| format!("cannot restore the caller's PATH: {e}"))?)?
		} else {
			launch
		};
		env.insert("PATH".to_owned(), path);
	}
	Ok(env)
}

/// The environment variable that sets `triple`'s runner.
fn runner_variable(triple: &str) -> String {
	format!("CARGO_TARGET_{}_RUNNER", triple.to_uppercase().replace(['-', '.'], "_"))
}

/// `text` quoted for a POSIX shell.
fn quote(text: &str) -> String {
	format!("'{}'", text.replace('\'', "'\\''"))
}

/// The least time listing a binary's tests gets: a short `--timeout` bounds each test, but a
/// runner such as `simctl spawn` may take longer than that just to start the binary.
const LIST_TIMEOUT_FLOOR: Duration = Duration::from_secs(30);

/// How long listing a binary's tests may run under `--timeout`, still finite for a hung runner.
fn list_budget(timeout: Duration) -> Duration {
	timeout.max(LIST_TIMEOUT_FLOOR)
}

/// The tests `binary` lists, or its own label when libtest is not its harness.
fn list(run: &Run, binary: &Binary, probe_shuffle: bool) -> Result<(Vec<String>, bool), String> {
	list_within(run, binary, probe_shuffle, list_budget(run.options.timeout))
}

/// `list`, failing if the binary's listing runs past `budget`.
fn list_within(
	run: &Run,
	binary: &Binary,
	probe_shuffle: bool,
	budget: Duration,
) -> Result<(Vec<String>, bool), String> {
	if !binary.libtest {
		return Ok((vec![binary.label.clone()], false));
	}
	let mut args = ["--list", "--format", "terse"].map(str::to_owned).to_vec();
	if run.options.ignored {
		args.push("--ignored".to_owned());
	}
	if probe_shuffle {
		args.extend(shuffle_args(run.options.shuffle.expect("probe has a seed")));
	}
	let (scratch, mut child) = run.spawn(binary, &args, false, false)?;
	let deadline = Instant::now() + budget;
	let mut out = Vec::new();
	let mut err = Vec::new();
	// A runner may exit zero once terminated, which lists only part of the tests.
	let mut timed_out = false;
	let status = loop {
		match child.next(deadline)? {
			process::Next::Output(bytes) => out.extend(bytes),
			// A runner may log without end: only its last is kept, to show.
			process::Next::Error(bytes) => {
				err.extend(bytes);
				if err.len() > libtest::MAX_KEPT {
					err.drain(..err.len() - libtest::MAX_KEPT);
				}
			}
			process::Next::Timeout => {
				timed_out = true;
				child.terminate();
			}
			process::Next::Done(status) => break status,
		}
	};
	let out = String::from_utf8_lossy(&out);
	if timed_out || !status.success() {
		if probe_shuffle
			&& !timed_out
			&& String::from_utf8_lossy(&err).lines().any(|line| {
				line == "error: the option `Z` is only accepted on the nightly compiler"
					|| line == "error: Unrecognized option: 'shuffle'"
					|| line == "error: Unrecognized option: 'shuffle-seed'"
			}) {
			return list_within(run, binary, false, budget);
		}
		let why = if timed_out {
			format!("ran past {}", seconds(budget))
		} else {
			process::describe(status)
		};
		let hint = if run.workspace.is_some() && binary.native_linux() {
			" (pass --no-sandbox if the binary needs host files or environment)"
		} else {
			""
		};
		return Err(format!(
			"test binary {} failed listing its tests ({why}){hint}:\n{}{}",
			binary.label,
			indent(&out),
			indent(&String::from_utf8_lossy(&err))
		));
	}
	verify_preload(run, binary, scratch.as_ref())?;
	Ok((libtest::listed(&out), probe_shuffle))
}

/// Some of one binary's tests, which run in one process at a time.
struct Batch {
	binary: usize,
	tests: Vec<String>,
}

/// Fisher-Yates with a seeded SplitMix64 stream, independent of host word size.
fn shuffle_order<T>(values: &mut [T], seed: &mut u64) {
	for i in (1..values.len()).rev() {
		*seed = seed.wrapping_add(0x9e37_79b9_7f4a_7c15);
		let mut x = *seed;
		x = (x ^ (x >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
		x = (x ^ (x >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
		values.swap(i, ((x ^ (x >> 31)) % (i as u64 + 1)) as usize);
	}
}

/// How many batches the test cache keys a binary's tests by, whatever `--jobs` is, so hosts of any
/// core count share passes: a batch is keyed by its exact tests. A slow binary still fills 32 cores
/// on a cold run.
const CACHED_BATCHES: usize = 32;

/// Splits each binary's `tests` into a batch for each of `jobs` (`CACHED_BATCHES` for a cached
/// binary), or one a test when it has fewer: how long a test runs is unknown, and one slow test
/// should not hold others behind it, while a process launch costs little beside a test. A binary
/// whose passes the test cache keys (`cached`) gets batches that do not depend on the host. Each
/// batch takes every `count`th test, so a module of slow tests spreads across batches rather than
/// filling one. The batches take turns across binaries, so each binary starts early rather than
/// one binary's batches holding every core.
fn batches(selected: Vec<(usize, Vec<String>)>, jobs: usize, cached: impl Fn(usize) -> bool) -> Vec<Batch> {
	let mut split: Vec<std::vec::IntoIter<Batch>> = Vec::new();
	for (binary, tests) in selected {
		let count = if cached(binary) { CACHED_BATCHES } else { jobs }.min(tests.len());
		let chunks: Vec<Batch> = (0..count)
			.map(|first| Batch {
				binary,
				tests: tests.iter().skip(first).step_by(count).cloned().collect(),
			})
			.collect();
		split.push(chunks.into_iter());
	}
	let mut batches = Vec::new();
	while !split.is_empty() {
		split.retain_mut(|chunks| match chunks.next() {
			Some(batch) => {
				batches.push(batch);
				true
			}
			None => false,
		});
	}
	batches
}

/// What became of a test.
enum Verdict {
	Passed,
	Ignored,
	Failed(Failure),
}

/// Why a test failed, and what it printed.
struct Failure {
	why: String,
	output: String,
	/// When it failed after other tests in its process, whether it passed alone.
	alone: Option<bool>,
	/// Whether libtest reported it failed but a later crash or hang lost its output.
	lost: bool,
	/// Whether a libtest run it started hid its result, which its run alone decides.
	hidden: bool,
}

impl Failure {
	fn show(&self, binary: &str, outcome: &Outcome) -> String {
		let name = if outcome.test.is_empty() {
			binary.to_owned()
		} else if outcome.test == binary {
			outcome.test.clone()
		} else {
			format!("{binary} {}", outcome.test)
		};
		let alone = match self.alone {
			Some(true) => {
				"\n    it passes alone, so a test before it in its process left state that broke it: \
				 share no global state between tests"
			}
			Some(false) => "\n    it fails alone too",
			None => "",
		};
		format!(
			"FAIL [{}] {name}: {}{alone}\n{}",
			seconds(outcome.time),
			self.why,
			indent(&self.output)
		)
	}
}

fn indent(text: &str) -> String {
	text.lines().map(|line| format!("    {line}\n")).collect()
}

/// A test's verdict.
struct Outcome {
	binary: usize,
	/// Its name, or empty for its binary as a whole.
	test: String,
	verdict: Verdict,
	time: Duration,
}

/// One process's run of some of a binary's tests.
struct Attempt {
	/// Each test that ended, in order, with how long it ran.
	results: Vec<(String, Status, Duration)>,
	/// The test running when the process ended or hung, with how long it ran.
	running: Option<(String, Duration)>,
	/// Whether a libtest run the running test started opened on stdout, which may have hidden
	/// its result.
	nested: bool,
	/// Whether the bound ran out.
	timed_out: bool,
	status: ExitStatus,
	/// How long the process ran.
	elapsed: Duration,
	parser: Parser,
	/// The last the process wrote to stderr.
	errors: Vec<u8>,
	/// What the process and its children observed, when traced.
	trace: Option<cache::Trace>,
}

impl Attempt {
	/// Whether the process exited zero inside its bound, which libtest does only once each test
	/// it ran passed.
	fn clean(&self) -> bool {
		!self.timed_out && self.status.success()
	}

	/// Whether the process exited as libtest does once a test it ran failed.
	fn failing(&self) -> bool {
		!self.timed_out && self.status.code() == Some(101)
	}

	/// How the process ended, when it did not end clean.
	fn ended(&self, timeout: &str) -> String {
		match self.timed_out {
			true => format!("ran past {timeout}"),
			false => format!("exited with {}", process::describe(self.status)),
		}
	}

	/// Why the test still running when the process ended has no result.
	fn unfinished(&self, timeout: &str) -> String {
		if self.timed_out {
			format!("ran past {timeout}, so it was killed")
		} else if self.nested && self.failing() {
			// libtest exited as it does once a test failed, with this one unreported.
			"libtest's result for it was lost among the output of a libtest run it started that never finished"
				.to_owned()
		} else {
			format!("crashed: {}", process::describe(self.status))
		}
	}

	/// What libtest captured of the test `name`, with the last its process wrote straight to
	/// stderr, as a logger does, which other tests of a batch share; or the last the process
	/// printed when libtest captured nothing.
	fn output(&self, name: &str) -> String {
		match (self.parser.captured.get(name), self.errors.is_empty()) {
			(Some(captured), true) => captured.clone(),
			(Some(captured), false) => format!(
				"{captured}\nstderr of its process:\n{}",
				String::from_utf8_lossy(&self.errors)
			),
			(None, _) => self.tail(),
		}
	}

	/// The last the process printed, without mbx's grant.
	fn tail(&self) -> String {
		let out: String = String::from_utf8_lossy(&self.parser.tail)
			.split_inclusive('\n')
			.filter(|line| *line != format!("{}\n", libtest::GRANTED) && !line.starts_with(libtest::EXITED))
			.collect();
		match self.errors.is_empty() {
			true => out,
			false => format!("{out}\nstderr:\n{}", String::from_utf8_lossy(&self.errors)),
		}
	}
}

fn shuffle_args(seed: u64) -> [String; 5] {
	[
		"-Z".into(),
		"unstable-options".into(),
		"--shuffle".into(),
		"--shuffle-seed".into(),
		seed.to_string(),
	]
}

/// The dynamic loader can ignore LD_PRELOAD, including for static binaries, and dyld
/// DYLD_INSERT_LIBRARIES, for a binary with the hardened runtime. The constructor must confirm it
/// loaded before a successful process can count as a pass.
fn verify_preload(run: &Run, binary: &Binary, scratch: Option<&cargo::Scratch>) -> Result<(), String> {
	if binary.preloads()
		&& run.preload.is_some()
		&& !std::fs::read(scratch.expect("strict batch has scratch").0.join(preload::WITNESS)).is_ok_and(|b| b == b"1")
	{
		let fix = if cfg!(target_os = "macos") {
			"sign it without the hardened runtime"
		} else {
			"use a dynamically linked GNU/Linux test"
		};
		return Err(format!(
			"{} never loaded the test preload: {fix} or pass --real-time",
			binary.label
		));
	}
	Ok(())
}

/// Runs `tests` of `binary` in one process, one at a time, each under the bound, with the
/// preload tracing what the process observes when `trace`.
fn attempt(run: &Run, binary: &Binary, tests: &[String], trace: bool) -> Result<Attempt, String> {
	let mut args: Vec<String> = if binary.libtest {
		// Pretty, whatever `--quiet` a Cargo under cross passes on, since it names each test, and
		// plain, though a runner may give the test a terminal.
		["--test-threads=1", "--format=pretty", "--color=never", "--exact"]
			.into_iter()
			.chain(run.options.ignored.then_some("--ignored"))
			.map(str::to_owned)
			.chain(tests.iter().cloned())
			.collect()
	} else {
		Vec::new()
	};
	if binary.shuffle {
		args.extend(shuffle_args(run.options.shuffle.expect("shuffle has a seed")));
	}
	let (scratch, mut child) = run.spawn(binary, &args, true, trace)?;
	let start = Instant::now();
	let timeout = run.options.timeout;
	let mut parser = Parser::default();
	// Until mbx grants a core, the wait is its, not the binary's.
	let mut granted = run.mbx.is_none();
	let mut mark = Instant::now();
	let mut running: Option<(String, Instant)> = None;
	let mut results: Vec<(String, Status, Duration)> = Vec::new();
	// How many libtest runs are open on stdout: this binary's, and those of children a test ran,
	// such as the binary itself run again, whose lines are not this run's.
	let mut depth = 0usize;
	let mut nested = false;
	let mut errors = Vec::new();
	let mut timed_out = false;
	// How the test binary itself ended, which `--cross`'s runner says.
	let mut exited = None;
	let status = loop {
		// No bound while waiting for mbx: a day stands in for none.
		let deadline = if granted {
			mark + timeout
		} else {
			Instant::now() + Duration::from_secs(86_400)
		};
		match child.next(deadline)? {
			process::Next::Output(bytes) => {
				let now = Instant::now();
				for event in parser.feed(&bytes) {
					// A binary not libtest's is bounded whole.
					if !binary.libtest && !matches!(event, Event::Granted | Event::Exited(_)) {
						continue;
					}
					match event {
						// Only `--cross`'s runner prints the binary's exit, last: a native test's
						// output that resembles it is not.
						Event::Exited(code) => {
							if matches!(binary.launch, Launch::Cross { .. }) {
								exited = Some(code);
							}
						}
						Event::Granted => {
							granted = true;
							mark = now;
						}
						Event::Running => {
							depth += 1;
							match running {
								None => mark = now,
								Some(_) => nested = depth > 1,
							}
						}
						Event::Summary => depth = depth.saturating_sub(1),
						// Only a test asked for, from this binary's own run, while none runs, is
						// credited. A test a nested run hides runs again in a fresh process. Once the
						// bound ran out, the test that ran past it keeps its verdict, whatever it
						// prints while it dies.
						Event::Started(name) => {
							if !timed_out && running.is_none() && depth <= 1 && tests.contains(&name) {
								running = Some((name, now));
								nested = false;
								mark = now;
							} else if running.is_some() {
								// Tests still move behind a nested run, or output that ate a result: the
								// bound times each, and a hang prints none of these.
								mark = now;
							}
						}
						// A nested run's result for the same name is not this test's, which may still
						// fail, crash, or hang after it.
						Event::Finished(name, status) => {
							if !timed_out
								&& depth <= 1 && let Some((test, start)) = &running
								&& *test == name
							{
								results.push((name, status, now - *start));
								running = None;
								mark = now;
							} else if running.is_some() {
								mark = now;
							}
						}
					}
				}
			}
			process::Next::Error(bytes) => {
				errors.extend(bytes);
				if errors.len() > libtest::MAX_KEPT {
					errors.drain(..errors.len() - libtest::MAX_KEPT);
				}
			}
			process::Next::Timeout => {
				timed_out = true;
				child.terminate();
			}
			process::Next::Done(status) => break status,
		}
	};
	let status = match exited {
		Some(code) if !timed_out => process::exited(code),
		_ => status,
	};
	if status.success() {
		verify_preload(run, binary, scratch.as_ref())?;
	}
	let trace = match &scratch {
		Some(scratch) if trace => {
			let dir = scratch
				.0
				.canonicalize()
				.map_err(|e| format!("cannot resolve test scratch: {e}"))?;
			let records = match std::fs::read(dir.join("trace")) {
				Ok(records) => records,
				// A batch that never started its binary traced nothing, and passed nothing either.
				Err(_) if !status.success() => Vec::new(),
				Err(e) => return Err(format!("{} left no trace of what it read: {e}", binary.label)),
			};
			Some(cache::Trace {
				records,
				tmp: dir.join("tmp"),
			})
		}
		_ => None,
	};
	Ok(Attempt {
		results,
		running: running.map(|(name, start)| (name, start.elapsed())),
		nested,
		timed_out,
		status,
		elapsed: start.elapsed(),
		parser,
		errors,
		trace,
	})
}

/// What a run of `name` alone says of it: its status, or why it failed and what it printed.
/// libtest exits zero only once each test it ran passed, and 101 once one failed, which, asked
/// for one, is that one.
fn alone(attempt: &Attempt, name: &str, timeout: &str) -> Result<Status, (String, String)> {
	let result = attempt
		.results
		.iter()
		.find(|(test, ..)| test == name)
		.map(|(_, status, _)| *status);
	if attempt.clean() {
		return Ok(match result {
			Some(Status::Ignored) => Status::Ignored,
			_ => Status::Ok,
		});
	}
	if attempt.failing() {
		return Err(("failed".to_owned(), attempt.output(name)));
	}
	let why = match result {
		Some(_) => format!("its process then {}", attempt.ended(timeout)),
		None => attempt.unfinished(timeout),
	};
	Err((why, attempt.tail()))
}

/// An attempt that ended unclean, which owes a failure among the tests it gave no result for.
struct Owed {
	why: String,
	tail: String,
	unresolved: Vec<String>,
}

/// The digest of `binary` the test cache keys its batches by, when it caches them, and whether
/// the binary holds the checkout's path where it can read it at run time, as a path `env!`
/// compiled in, which its build's remap of the workspace's paths cannot reach: its bytes, and so
/// its passes, are then this checkout's alone.
fn digest(run: &Run, binary: &Binary) -> Result<Option<(String, bool)>, String> {
	let (Some(cache), Launch::Native { executable, .. }) = (&run.cache, &binary.launch) else {
		return Ok(None);
	};
	if !binary.native_linux() {
		return Ok(None);
	}
	let file = std::fs::File::open(executable).map_err(|e| format!("cannot read {}: {e}", executable.display()))?;
	// SAFETY: Cargo is done writing the binary, and nothing of swole's writes it.
	let bytes =
		unsafe { memmap2::Mmap::map(&file) }.map_err(|e| format!("cannot map {}: {e}", executable.display()))?;
	Ok(Some(image_digest(&bytes, cache.roots().checkout())))
}

const ELF64_SHDR_RANGES: [(usize, usize); 2] = {
	use object::elf::FileHeader64;
	let shoff = std::mem::offset_of!(FileHeader64<object::Endianness>, e_shoff);
	let shentsize = std::mem::offset_of!(FileHeader64<object::Endianness>, e_shentsize);
	let shstrndx = std::mem::offset_of!(FileHeader64<object::Endianness>, e_shstrndx);
	[(shoff, shoff + 8), (shentsize, shstrndx + 2)]
};

const ELF32_SHDR_RANGES: [(usize, usize); 2] = {
	use object::elf::FileHeader32;
	let shoff = std::mem::offset_of!(FileHeader32<object::Endianness>, e_shoff);
	let shentsize = std::mem::offset_of!(FileHeader32<object::Endianness>, e_shentsize);
	let shstrndx = std::mem::offset_of!(FileHeader32<object::Endianness>, e_shstrndx);
	[(shoff, shoff + 4), (shentsize, shstrndx + 2)]
};

/// Hashes an executable's loaded ELF image (class, endianness, architecture, entry point,
/// loader-relevant program headers, and `PT_LOAD` segment bytes with ELF header section-table
/// fields zeroed and any `.note.gnu.build-id` range excluded) and checks whether its loaded bytes
/// embed any checkout path. Falls back to hashing the whole file if `bytes` is not an ELF with
/// `PT_LOAD` segments.
fn image_digest(bytes: &[u8], checkout: &[PathBuf]) -> (String, bool) {
	use object::elf;
	use std::os::unix::ffi::OsStrExt;
	let has_checkout = |slice: &[u8]| {
		checkout
			.iter()
			.any(|root| memchr::memmem::find(slice, root.as_os_str().as_bytes()).is_some())
	};
	if bytes.get(..4) == Some(elf::ELFMAG.as_slice()) {
		let parsed = match bytes.get(4).copied() {
			Some(class) if class == elf::ELFCLASS64.0 => {
				hash_elf::<elf::FileHeader64<object::Endianness>>(bytes, ELF64_SHDR_RANGES, &has_checkout)
			}
			Some(class) if class == elf::ELFCLASS32.0 => {
				hash_elf::<elf::FileHeader32<object::Endianness>>(bytes, ELF32_SHDR_RANGES, &has_checkout)
			}
			_ => None,
		};
		if let Some(result) = parsed {
			return result;
		}
	}
	(blake3::hash(bytes).to_hex().to_string(), has_checkout(bytes))
}

fn hash_elf<Elf: object::read::elf::FileHeader<Endian = object::Endianness>>(
	bytes: &[u8],
	zero_ranges: [(usize, usize); 2],
	has_checkout: &impl Fn(&[u8]) -> bool,
) -> Option<(String, bool)> {
	use object::Endian;
	use object::elf;
	use object::read::elf::{ProgramHeader, SectionHeader};

	let header = Elf::parse(bytes).ok()?;
	let endian = header.endian().ok()?;
	let phdrs = header.program_headers(endian, bytes).ok()?;
	let mut load_ranges: Vec<(usize, usize)> = Vec::new();
	for phdr in phdrs {
		if phdr.p_type(endian) == elf::PT_LOAD {
			let (offset, filesz) = phdr.file_range(endian);
			let start = usize::try_from(offset).ok()?;
			let len = usize::try_from(filesz).ok()?;
			let end = start.checked_add(len)?;
			if end > bytes.len() {
				return None;
			}
			load_ranges.push((start, end));
		}
	}
	if load_ranges.is_empty() {
		return None;
	}

	// Exclude `.note.gnu.build-id` when section headers are present, since linkers compute build-id
	// over the full output including non-loaded `.debug_*` sections.
	let mut excluded: Vec<(usize, usize)> = Vec::new();
	if let Ok(sections) = header.sections(endian, bytes) {
		for section in sections.iter() {
			if section.sh_type(endian) == elf::SHT_NOBITS {
				continue;
			}
			if sections.section_name(endian, section).ok() == Some(b".note.gnu.build-id")
				&& let Some((offset, size)) = section.file_range(endian)
				&& size > 0
			{
				let start = usize::try_from(offset).ok()?;
				let len = usize::try_from(size).ok()?;
				let end = start.checked_add(len)?;
				if end > bytes.len() {
					return None;
				}
				excluded.push((start, end));
			}
		}
	}
	excluded.sort_unstable();
	let mut merged: Vec<(usize, usize)> = Vec::with_capacity(excluded.len());
	for (start, end) in excluded {
		if let Some(last) = merged.last_mut()
			&& start <= last.1
		{
			last.1 = last.1.max(end);
		} else {
			merged.push((start, end));
		}
	}

	let mut hasher = blake3::Hasher::new();
	hasher.update(b"swole-elf-image-v1\0");
	hasher.update(&[
		if header.is_type_64() {
			elf::ELFCLASS64.0
		} else {
			elf::ELFCLASS32.0
		},
		if endian.is_little_endian() {
			elf::ELFDATA2LSB.0
		} else {
			elf::ELFDATA2MSB.0
		},
	]);
	hasher.update(&header.e_machine(endian).0.to_le_bytes());
	hasher.update(&header.e_entry(endian).into().to_le_bytes());

	for phdr in phdrs {
		let p_type = phdr.p_type(endian);
		if matches!(
			p_type,
			elf::PT_LOAD | elf::PT_INTERP | elf::PT_DYNAMIC | elf::PT_TLS | elf::PT_GNU_STACK | elf::PT_GNU_RELRO
		) {
			hasher.update(b"P");
			hasher.update(&p_type.0.to_le_bytes());
			hasher.update(&phdr.p_flags(endian).0.to_le_bytes());
			hasher.update(&phdr.p_vaddr(endian).into().to_le_bytes());
			hasher.update(&phdr.p_memsz(endian).into().to_le_bytes());
			hasher.update(&phdr.p_filesz(endian).into().to_le_bytes());
		}
	}

	let mut pinned = false;
	for (seg_start, seg_end) in load_ranges {
		pinned |= has_checkout(&bytes[seg_start..seg_end]);
		hasher.update(b"L");
		hasher.update(&((seg_end - seg_start) as u64).to_le_bytes());
		let mut cursor = seg_start;
		for &(ex_start, ex_end) in &merged {
			if ex_end <= cursor {
				continue;
			}
			if ex_start >= seg_end {
				break;
			}
			let chunk_end = ex_start.min(seg_end);
			if chunk_end > cursor {
				hash_chunk(&mut hasher, bytes, seg_start, cursor, chunk_end, zero_ranges);
			}
			cursor = ex_end.min(seg_end);
		}
		if cursor < seg_end {
			hash_chunk(&mut hasher, bytes, seg_start, cursor, seg_end, zero_ranges);
		}
		hasher.update(b"E");
	}

	Some((hasher.finalize().to_hex().to_string(), pinned))
}

fn hash_chunk(
	hasher: &mut blake3::Hasher,
	bytes: &[u8],
	seg_start: usize,
	start: usize,
	end: usize,
	zero_ranges: [(usize, usize); 2],
) {
	hasher.update(b"C");
	hasher.update(&((start - seg_start) as u64).to_le_bytes());
	hasher.update(&((end - start) as u64).to_le_bytes());
	let mut pos = start;
	for (z_start, z_end) in zero_ranges {
		let zs = z_start.max(pos).min(end);
		let ze = z_end.max(pos).min(end);
		if zs > pos {
			hasher.update(&bytes[pos..zs]);
		}
		if ze > zs {
			let zeros = [0u8; 8];
			hasher.update(&zeros[..ze - zs]);
		}
		pos = pos.max(ze);
	}
	if pos < end {
		hasher.update(&bytes[pos..end]);
	}
}

/// Runs a batch, or replays the pass the test cache holds for it, which `digest` keys when the
/// binary is cached; and records a pass it can, failing the batch when what its processes
/// observed cannot be keyed.
fn dispatch(
	run: &Run,
	binary: &Binary,
	index: usize,
	tests: &[String],
	digest: Option<&str>,
) -> Result<Vec<Outcome>, String> {
	let cached = match (&run.cache, digest, &binary.launch) {
		(
			Some(cache),
			Some(hash),
			Launch::Native {
				executable,
				triple,
				dir,
				env,
				..
			},
		) => {
			let dir = &dir.to_string_lossy();
			let env = &cache.environment(env);
			Some((
				cache,
				executable.as_path(),
				cache.key(&cache::Launch { hash, triple, dir, env }, tests),
			))
		}
		_ => None,
	};
	if let Some((cache, executable, key)) = &cached
		&& let Some(statuses) = cache.lookup(key, Some(executable))?
	{
		return Ok(statuses
			.into_iter()
			.map(|(test, status)| Outcome {
				binary: index,
				test,
				verdict: match status {
					Status::Ignored => Verdict::Ignored,
					_ => Verdict::Passed,
				},
				time: Duration::ZERO,
			})
			.collect());
	}
	let started = Instant::now();
	let since = SystemTime::now();
	let mut traces = Vec::new();
	let mut outcomes = run_batch(binary, index, tests, run.options.timeout, |tests| {
		let mut attempt = attempt(run, binary, tests, cached.is_some())?;
		traces.extend(attempt.trace.take());
		Ok(attempt)
	})?;
	let Some((cache, executable, key)) = &cached else {
		return Ok(outcomes);
	};
	let mut statuses: BTreeMap<&str, Status> = BTreeMap::new();
	for outcome in &outcomes {
		match outcome.verdict {
			Verdict::Passed => statuses.insert(&outcome.test, Status::Ok),
			Verdict::Ignored => statuses.insert(&outcome.test, Status::Ignored),
			Verdict::Failed(_) => return Ok(outcomes),
		};
	}
	// libtest runs a batch's tests in its own order; the pass records them in the batch's.
	let Some(statuses) = tests
		.iter()
		.map(|test| Some((test.clone(), *statuses.get(test.as_str())?)))
		.collect::<Option<Vec<_>>>()
	else {
		return Ok(outcomes);
	};
	// The library and program directories the launch searches hold the host's toolchain, which a
	// test reaches without naming it; a directory holding the checkout would let anything in.
	let mut host = Vec::new();
	if let Launch::Native { env, .. } = &binary.launch {
		for name in ["LD_LIBRARY_PATH", "PATH"] {
			for dir in env.get(name).map(std::env::split_paths).into_iter().flatten() {
				if !dir.is_absolute() || cache.roots().checkout().iter().any(|root| root.starts_with(&dir)) {
					continue;
				}
				host.extend(dir.canonicalize().ok());
				host.push(dir);
			}
		}
	}
	let pass = cache::Pass {
		executable,
		traces: &traces,
		host: &host,
		statuses: &statuses,
		since,
		elapsed: started.elapsed(),
	};
	if let Err(why) = cache.record(key, pass) {
		outcomes.push(Outcome {
			binary: index,
			test: String::new(),
			verdict: Verdict::Failed(Failure {
				why,
				output: String::new(),
				alone: None,
				lost: false,
				hidden: false,
			}),
			time: started.elapsed(),
		});
	}
	Ok(outcomes)
}

/// Runs a batch: `tests` of `binary`, its `index`, each `launch`ed in as many processes as
/// crashes and hangs take, then each that failed after other tests in its process alone.
///
/// libtest's stdout only says which test a verdict is for; the exit status and the bound decide
/// it. A process that exits zero inside its bound ran nothing that failed. One that ends any
/// other way owes a failure that no run alone clears: a run alone only says which test broke.
fn run_batch(
	binary: &Binary,
	index: usize,
	tests: &[String],
	bound: Duration,
	mut launch: impl FnMut(&[String]) -> Result<Attempt, String>,
) -> Result<Vec<Outcome>, String> {
	let timeout = seconds(bound);
	let mut outcomes: Vec<(Outcome, bool)> = Vec::new();
	let mut owed: Vec<Owed> = Vec::new();
	let mut remaining: Vec<String> = tests.to_vec();
	let failed = |test: &str, why: String, output: String, time: Duration| Outcome {
		binary: index,
		test: test.to_owned(),
		verdict: Verdict::Failed(Failure {
			why,
			output,
			alone: None,
			lost: false,
			hidden: false,
		}),
		time,
	};
	let passed = |test: &str, time: Duration| Outcome {
		binary: index,
		test: test.to_owned(),
		verdict: Verdict::Passed,
		time,
	};
	while !remaining.is_empty() {
		let attempt = launch(&remaining)?;
		if !binary.libtest {
			let outcome = match attempt.clean() {
				true => passed(&binary.label, attempt.elapsed),
				false => failed(&binary.label, attempt.ended(&timeout), attempt.tail(), attempt.elapsed),
			};
			outcomes.push((outcome, false));
			break;
		}
		let mut done: BTreeSet<String> = BTreeSet::new();
		for (position, (name, status, time)) in attempt.results.iter().enumerate() {
			// The attempt credits each asked test once. A child's bare `ok` or `FAILED` can stand
			// in for its result line, so the exit has the last word: zero, and it passed; 101, and
			// it failed if its harness listed it.
			done.insert(name.clone());
			let status = match status {
				Status::Failed if attempt.clean() => &Status::Ok,
				Status::Ok | Status::Ignored if attempt.failing() && attempt.parser.listed.contains(name) => {
					&Status::Failed
				}
				status => status,
			};
			let outcome = match status {
				Status::Ok => passed(name, *time),
				Status::Ignored => Outcome {
					verdict: Verdict::Ignored,
					..passed(name, *time)
				},
				Status::Failed => {
					let lost = !attempt.parser.captured.contains_key(name);
					let output = match lost {
						true => String::new(),
						false => attempt.output(name),
					};
					let mut outcome = failed(name, "failed".to_owned(), output, *time);
					if let Verdict::Failed(failure) = &mut outcome.verdict {
						failure.lost = lost;
					}
					outcome
				}
			};
			outcomes.push((outcome, position > 0));
		}
		let unresolved: Vec<String> = remaining.iter().filter(|name| !done.contains(*name)).cloned().collect();
		// libtest lists each test that failed after its tests; asked for one, it is that one.
		let listed: Vec<&String> = unresolved
			.iter()
			.filter(|name| attempt.failing() && (remaining.len() == 1 || attempt.parser.listed.contains(*name)))
			.collect();
		let explained = attempt.failing()
			&& (!listed.is_empty()
				|| attempt
					.results
					.iter()
					.any(|(name, status, _)| *status == Status::Failed || attempt.parser.listed.contains(name)));
		let running = attempt.running.as_ref();
		for name in listed {
			// Its result line was hidden, but its own harness says it failed.
			done.insert(name.clone());
			let time = running
				.filter(|(test, _)| test == name)
				.map_or(Duration::ZERO, |(_, time)| *time);
			outcomes.push((
				failed(name, "failed".to_owned(), attempt.output(name), time),
				remaining.len() > 1,
			));
		}
		if let Some((name, time)) = running
			&& !done.contains(name)
		{
			done.insert(name.clone());
			let preceded = !attempt.results.is_empty();
			if attempt.clean() {
				// libtest ran it, then exited zero.
				outcomes.push((passed(name, *time), preceded));
			} else {
				let mut outcome = failed(name, attempt.unfinished(&timeout), attempt.tail(), *time);
				if let Verdict::Failed(failure) = &mut outcome.verdict {
					// A libtest run it started, or output that ate its result, hid what it did, and
					// either another test's failure ended the process or other tests may have run
					// hidden after it: its run alone tells what it did, and what the process owes
					// stays owed.
					failure.hidden = (attempt.nested || explained) && remaining.len() > 1;
				}
				outcomes.push((outcome, preceded));
			}
		}
		if !attempt.clean() && !explained {
			owed.push(Owed {
				why: attempt.ended(&timeout),
				tail: attempt.tail(),
				unresolved,
			});
		}
		if done.is_empty() {
			// The binary never started a test, so another process would not either.
			let why = if attempt.timed_out {
				format!("its binary hung for {timeout} before running it")
			} else if attempt.status.success() {
				"its binary never ran it: no test has that name".to_owned()
			} else {
				format!(
					"its binary exited with {} before running it",
					process::describe(attempt.status)
				)
			};
			let tail = attempt.tail();
			for name in remaining.drain(..) {
				outcomes.push((failed(&name, why.clone(), tail.clone(), Duration::ZERO), false));
			}
		}
		remaining.retain(|name| !done.contains(name));
	}
	// A failure after other tests in its process reruns alone, to tell whether it broke itself,
	// as does one whose output a later crash or hang lost before libtest printed it, and one whose
	// result was hidden.
	let mut finished = Vec::new();
	for (mut outcome, preceded) in outcomes {
		if let Verdict::Failed(failure) = &mut outcome.verdict
			&& (preceded || failure.lost || failure.hidden)
			&& !outcome.test.is_empty()
		{
			let solo = launch(std::slice::from_ref(&outcome.test))?;
			let result = alone(&solo, &outcome.test, &timeout);
			if failure.hidden {
				match result {
					Ok(status) => {
						outcome.verdict = match status {
							Status::Ignored => Verdict::Ignored,
							_ => Verdict::Passed,
						};
						outcome.time = solo.elapsed;
					}
					Err((why, output)) => (failure.why, failure.output) = (why, output),
				}
			} else {
				if preceded {
					failure.alone = Some(matches!(result, Ok(Status::Ok)));
				}
				if failure.lost {
					let output = match result {
						Err((_, output)) => output,
						Ok(_) => solo.tail(),
					};
					failure.output = format!("(from its run alone)\n{output}");
				}
			}
		}
		finished.push(outcome);
	}
	// Whatever its output said, a process that did not end as it should failed something.
	for owed in owed {
		let blamed = finished
			.iter()
			.any(|outcome| matches!(outcome.verdict, Verdict::Failed(_)) && owed.unresolved.contains(&outcome.test));
		if blamed {
			continue;
		}
		let why = match owed.unresolved.as_slice() {
			[] => format!("its process {} after its tests", owed.why),
			names => format!(
				"its process {} while one of {} ran, though each passed alone: one breaks only beside the others, or \
				 a libtest run it started on stdout hid which, so capture that child's output",
				owed.why,
				names.join(", ")
			),
		};
		finished.push(failed("", why, owed.tail, Duration::ZERO));
	}
	Ok(finished)
}

#[cfg(test)]
mod tests {
	use super::*;

	fn args(list: &[&str]) -> Vec<String> {
		list.iter().map(|s| (*s).to_owned()).collect()
	}

	/// How a scripted process ended.
	#[derive(Clone, Copy, Debug)]
	enum End {
		Exit(i32),
		Signal(i32),
		Timeout,
	}

	/// A process that credited `results`, was running `running` (behind a nested run of its own
	/// when `nested`), whose harness listed `listed` failed, and ended as `end`.
	fn scripted(results: &[(&str, Status)], running: Option<&str>, nested: bool, listed: &[&str], end: End) -> Attempt {
		use std::os::unix::process::ExitStatusExt;
		let status = match end {
			End::Exit(code) => ExitStatus::from_raw(code << 8),
			End::Signal(signal) => ExitStatus::from_raw(signal),
			End::Timeout => ExitStatus::from_raw(15),
		};
		let mut parser = Parser::default();
		parser.listed = listed.iter().map(|name| (*name).to_owned()).collect();
		Attempt {
			results: results
				.iter()
				.map(|(name, status)| ((*name).to_owned(), *status, Duration::ZERO))
				.collect(),
			running: running.map(|name| (name.to_owned(), Duration::ZERO)),
			nested,
			timed_out: matches!(end, End::Timeout),
			status,
			elapsed: Duration::ZERO,
			parser,
			errors: Vec::new(),
			trace: None,
		}
	}

	/// A test's run alone, each the same way.
	#[derive(Clone, Copy, Debug)]
	enum Solo {
		Pass,
		Fail,
		Crash,
		Hang,
	}

	fn solo(name: &str, solo: Solo) -> Attempt {
		match solo {
			Solo::Pass => scripted(&[(name, Status::Ok)], None, false, &[], End::Exit(0)),
			Solo::Fail => scripted(&[(name, Status::Failed)], None, false, &[name], End::Exit(101)),
			Solo::Crash => scripted(&[], Some(name), false, &[], End::Signal(6)),
			Solo::Hang => scripted(&[], Some(name), false, &[], End::Timeout),
		}
	}

	/// The batch `a, b, c` whose first process is `first`, and every later one, each of one test,
	/// runs as `alone`, with whether any process ended unclean.
	fn batch(first: Attempt, alone: Solo) -> (Vec<Outcome>, bool) {
		let binary = Binary {
			label: "fx".to_owned(),
			priority: BuildPriority::default(),
			libtest: true,
			shuffle: false,
			launch: Launch::Cross { args: Vec::new() },
		};
		let mut first = Some(first);
		let mut unclean = false;
		let outcomes = run_batch(&binary, 0, &args(&["a", "b", "c"]), Duration::from_secs(1), |tests| {
			let attempt = match first.take() {
				Some(first) => first,
				None => match tests {
					[name] => solo(name, alone),
					_ => panic!("a later process runs {tests:?}"),
				},
			};
			unclean |= !attempt.clean();
			Ok(attempt)
		})
		.unwrap();
		(outcomes, unclean)
	}

	fn failed(outcomes: &[Outcome]) -> Vec<&str> {
		outcomes
			.iter()
			.filter(|outcome| matches!(outcome.verdict, Verdict::Failed(_)))
			.map(|outcome| outcome.test.as_str())
			.collect()
	}

	#[test]
	fn fails_whenever_a_process_ends_unclean() {
		for nested in [false, true] {
			for end in [End::Exit(0), End::Exit(101), End::Signal(6), End::Timeout] {
				for listed in [&[][..], &["b"], &["c"]] {
					for alone in [Solo::Pass, Solo::Fail, Solo::Crash, Solo::Hang] {
						let first = scripted(&[("a", Status::Ok)], Some("b"), nested, listed, end);
						let (outcomes, unclean) = batch(first, alone);
						let shape = format!("nested {nested}, {end:?}, listed {listed:?}, alone {alone:?}");
						// Each test has one verdict, besides any the process owes.
						let mut named: Vec<&str> = outcomes
							.iter()
							.map(|outcome| outcome.test.as_str())
							.filter(|test| !test.is_empty())
							.collect();
						named.sort_unstable();
						assert_eq!(named, ["a", "b", "c"], "{shape}");
						assert_eq!(!failed(&outcomes).is_empty(), unclean, "{shape}");
					}
				}
			}
		}
	}

	#[test]
	fn tells_each_shape_apart() {
		// A test that ran its own binary, whose run never closed, hid what ran after it, which
		// exited zero: every test it ran passed, and the rest run again.
		let (outcomes, _) = batch(
			scripted(&[("a", Status::Ok)], Some("b"), true, &[], End::Exit(0)),
			Solo::Pass,
		);
		assert!(failed(&outcomes).is_empty());
		// It crashed instead: whichever test it was, the crash fails the batch, though each passed
		// alone.
		let (outcomes, _) = batch(
			scripted(&[("a", Status::Ok)], Some("b"), true, &[], End::Signal(6)),
			Solo::Pass,
		);
		assert_eq!(failed(&outcomes), [""]);
		// Another test its harness listed failed accounts for the exit, so the hidden one's run
		// alone decides it.
		let (outcomes, _) = batch(
			scripted(&[("a", Status::Ok)], Some("b"), true, &["c"], End::Exit(101)),
			Solo::Pass,
		);
		assert_eq!(failed(&outcomes), ["c"]);
		let Verdict::Failed(failure) = &outcomes.iter().find(|outcome| outcome.test == "c").unwrap().verdict else {
			unreachable!()
		};
		assert_eq!(failure.alone, Some(true));
		// With no nested run, the test running when its process crashed broke it.
		let (outcomes, _) = batch(
			scripted(&[("a", Status::Ok)], Some("b"), false, &[], End::Signal(6)),
			Solo::Pass,
		);
		assert_eq!(failed(&outcomes), ["b"]);
		// A child's bare `ok` stood in for a test's result, but its harness listed it failed.
		let (outcomes, _) = batch(
			scripted(
				&[("a", Status::Ok), ("b", Status::Ok)],
				Some("c"),
				false,
				&["a"],
				End::Exit(101),
			),
			Solo::Pass,
		);
		assert_eq!(failed(&outcomes), ["a"]);
		// A child's bare `FAILED` did, yet the process exited zero.
		let (outcomes, _) = batch(
			scripted(
				&[("a", Status::Failed), ("b", Status::Ok)],
				Some("c"),
				false,
				&[],
				End::Exit(0),
			),
			Solo::Pass,
		);
		assert!(failed(&outcomes).is_empty());
		// Exiting 101 asked for one test fails that one.
		let (outcomes, _) = batch(
			scripted(&[("a", Status::Ok), ("b", Status::Ok)], None, false, &[], End::Exit(0)),
			Solo::Fail,
		);
		assert_eq!(failed(&outcomes), ["c"]);
	}

	#[test]
	fn restores_the_environment_mbx_overlaid() {
		let env = |pairs: &[(&str, &str)]| -> BTreeMap<String, String> {
			pairs
				.iter()
				.map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
				.collect()
		};
		let os = |text: &str| serde_json::json!({ "Unix": text.as_bytes() });
		let restore = serde_json::json!([
			[os("MBX_SOCKET"), null],
			[os("RUSTC_WRAPPER"), os("/caller/wrapper")],
			[os("PATH"), os("/caller/bin")],
			[os("CARGO"), null],
			[os("MBX_SESSION_PATH"), null],
			[os("MBX_SESSION_RESTORE"), null],
		]);
		let restored = without_mbx_session(env(&[
			("MBX_SESSION_RESTORE", &restore.to_string()),
			(
				"MBX_SESSION_PATH",
				&serde_json::json!(os("/shim:/build/bin")).to_string(),
			),
			("MBX_SOCKET", "/tmp/session.sock"),
			("RUSTC_WRAPPER", "/session/mbx-rustc"),
			("CARGO", "/toolchain/cargo"),
			("PATH", "/cargo/added:/shim:/build/bin"),
			("CARGO_MANIFEST_DIR", "/w"),
		]))
		.unwrap();
		// Cargo's own additions stay ahead of the caller's PATH, and its CARGO stays.
		assert_eq!(
			restored,
			env(&[
				("RUSTC_WRAPPER", "/caller/wrapper"),
				("CARGO", "/toolchain/cargo"),
				("PATH", "/cargo/added:/caller/bin"),
				("CARGO_MANIFEST_DIR", "/w"),
			])
		);
		// A PATH Cargo's `[env]` forced, which the build's no longer ends, stays.
		let forced = without_mbx_session(env(&[
			("MBX_SESSION_RESTORE", &restore.to_string()),
			(
				"MBX_SESSION_PATH",
				&serde_json::json!(os("/shim:/build/bin")).to_string(),
			),
			("PATH", "/project/tools"),
		]))
		.unwrap();
		assert_eq!(forced["PATH"], "/project/tools");
		// Without mbx's overlay, the environment stands.
		let plain = env(&[("MBX_SOCKET", "/mine"), ("PATH", "/bin")]);
		assert_eq!(without_mbx_session(plain.clone()).unwrap(), plain);
	}

	#[test]
	fn reads_a_timeout() {
		assert_eq!(duration("500ms").unwrap(), Duration::from_millis(500));
		assert_eq!(duration("60s").unwrap(), Duration::from_secs(60));
		assert_eq!(duration("5m").unwrap(), Duration::from_secs(300));
		for bad in [
			"60",
			"s",
			"1.5s",
			"0s",
			"-1s",
			"2h",
			"999999999999999999m",
			"18446744073709551615s",
		] {
			assert!(duration(bad).is_err(), "{bad}");
		}
	}

	#[test]
	fn options_keep_filters_and_cargo_args_apart() {
		let options = Options::parse(&args(&[
			"foo",
			"--timeout",
			"2s",
			"bar",
			"--no-clippy",
			"--",
			"-p",
			"a",
		]))
		.unwrap();
		assert_eq!(options.filters, ["foo", "bar"]);
		assert_eq!(options.timeout, Duration::from_secs(2));
		assert!(!options.clippy && !options.allow_warnings);
		assert_eq!(options.cargo, ["-p", "a"]);
		for refused in [
			&["--", "--doc"][..],
			&["--", "--no-run"],
			&["--", "--message-format=short"],
			&["--", "-p", "a", "--", "--nocapture"],
			&["--cross"],
			&["--bogus"],
		] {
			assert!(Options::parse(&args(refused)).is_err(), "{refused:?}");
		}
		let cross = Options::parse(&args(&["--cross", "--", "--target=aarch64-linux-android"])).unwrap();
		assert!(cross.cross);
		assert_eq!(targets(&cross.cargo), ["aarch64-linux-android"]);
	}

	fn names(n: usize) -> Vec<String> {
		(0..n).map(|i| format!("t{i:03}")).collect()
	}

	#[test]
	fn splits_each_binary_across_cores() {
		let batches = batches(vec![(0, names(400)), (1, names(3)), (2, names(1))], 8, |_| false);
		let of = |binary: usize| {
			batches
				.iter()
				.filter(|batch| batch.binary == binary)
				.collect::<Vec<_>>()
		};
		assert_eq!(of(0).len(), 8);
		assert!(of(0).iter().all(|batch| batch.tests.len() == 50));
		assert_eq!(of(1).len(), 3);
		assert_eq!(of(2).len(), 1);
		// A run of neighbors, such as one module's tests, spreads across batches.
		assert_eq!(
			of(1).iter().map(|batch| batch.tests.clone()).collect::<Vec<_>>(),
			[["t000"], ["t001"], ["t002"]]
		);
		assert_eq!(of(0)[0].tests[..2], ["t000", "t008"]);
		// Every test runs once.
		let mut all: Vec<_> = of(0).iter().flat_map(|batch| batch.tests.clone()).collect();
		all.sort();
		assert_eq!(all, names(400));
		// Each binary starts before any binary's second batch.
		let first: Vec<usize> = batches[..3].iter().map(|batch| batch.binary).collect();
		assert_eq!(first, [0, 1, 2]);
		assert_eq!(batches_of(vec![(0, names(100))], 3), 3);
	}

	fn batches_of(selected: Vec<(usize, Vec<String>)>, jobs: usize) -> usize {
		batches(selected, jobs, |_| false).len()
	}

	#[test]
	fn splits_a_cached_binary_the_same_whatever_the_jobs() {
		let selected = || vec![(0, names(400)), (1, names(100)), (2, names(3))];
		// Binary 1 is uncached, so it follows `--jobs`.
		let cached = |binary: usize| binary != 1;
		let of = |jobs: usize, binary: usize| -> Vec<Vec<String>> {
			batches(selected(), jobs, cached)
				.into_iter()
				.filter(|batch| batch.binary == binary)
				.map(|batch| batch.tests)
				.collect()
		};
		for binary in [0, 2] {
			let one = of(1, binary);
			assert_eq!(one.len(), CACHED_BATCHES.min(selected()[binary].1.len()));
			for jobs in [2, 4, 64] {
				assert_eq!(of(jobs, binary), one);
			}
		}
		assert_eq!(of(1, 1).len(), 1);
		assert_eq!(of(4, 1).len(), 4);
		// Every test still runs once.
		let mut all: Vec<_> = of(1, 0).concat();
		all.sort();
		assert_eq!(all, names(400));
	}

	#[test]
	fn refuses_only_a_runner_cross_cannot_chain() {
		let host = "x86_64-unknown-linux-gnu";
		let target = args(&["aarch64-linux-android"]);
		let configured = |triples: &[&str]| triples.iter().map(|triple| (*triple).to_owned()).collect();
		// The host's runner matters only once a proc-macro's tests were built, which run on it.
		assert!(unchainable(host, &target, &configured(&[host]), false).is_ok());
		assert!(unchainable(host, &target, &configured(&[host]), true).is_err());
		assert!(unchainable(host, &target, &configured(&[]), true).is_ok());
		// The target's own is cross's image's to set.
		assert!(unchainable(host, &target, &configured(&["aarch64-linux-android"]), false).is_err());
		// Building for the host, the host's runner is the target's.
		assert!(unchainable(host, &args(&[host]), &configured(&[host]), false).is_err());
	}

	#[test]
	fn finds_a_mounted_manifest_on_the_host() {
		let members = vec![
			(PathBuf::from("/home/me/ws/Cargo.toml"), PathBuf::from("Cargo.toml")),
			(PathBuf::from("/home/me/ws/a/Cargo.toml"), PathBuf::from("a/Cargo.toml")),
			(
				PathBuf::from("/home/me/ws/x/a/Cargo.toml"),
				PathBuf::from("x/a/Cargo.toml"),
			),
		];
		let found = |path: &str| on_host(Path::new(path), &members).map(Path::to_owned);
		// Under cross's `/project`, and where a newer cross mounts it, at the same path.
		assert_eq!(found("/project/Cargo.toml"), Some("/home/me/ws/Cargo.toml".into()));
		assert_eq!(found("/project/a/Cargo.toml"), Some("/home/me/ws/a/Cargo.toml".into()));
		assert_eq!(
			found("/project/x/a/Cargo.toml"),
			Some("/home/me/ws/x/a/Cargo.toml".into())
		);
		assert_eq!(
			found("/home/me/ws/x/a/Cargo.toml"),
			Some("/home/me/ws/x/a/Cargo.toml".into())
		);
		assert_eq!(found("/project/b/Cargo.lock"), None);

		let workspace = Path::new("/home/me/ws");
		let target = Path::new("/home/me/build");
		assert_eq!(
			cross_artifact_on_host(Path::new("/target/triple/debug/deps/test"), workspace, target),
			target.join("triple/debug/deps/test")
		);
		assert_eq!(
			cross_artifact_on_host(Path::new("/project/custom/debug/deps/test"), workspace, target),
			workspace.join("custom/debug/deps/test")
		);
	}

	#[test]
	fn reads_a_built_test_binary() {
		let message = serde_json::json!({
			"reason": "compiler-artifact",
			"manifest_path": "/w/a/Cargo.toml",
			"target": {"name": "run", "kind": ["test"]},
			"profile": {"test": true},
			"fresh": true,
			"executable": "/w/target/debug/deps/run-0123",
		});
		let built = artifact(&message).unwrap().unwrap();
		assert_eq!(built.executable, Path::new("/w/target/debug/deps/run-0123"));
		assert!(built.fresh);
		assert_eq!(label("a", &built), "a::run");
		// A binary built for an integration test to run is no test binary.
		let bin = serde_json::json!({
			"reason": "compiler-artifact",
			"target": {"name": "a", "kind": ["bin"]},
			"profile": {"test": false},
			"executable": "/w/target/debug/a",
		});
		assert!(artifact(&bin).unwrap().is_none());
	}

	#[test]
	fn tells_a_binary_libtest_does_not_run() {
		let mut manifests = BTreeMap::new();
		let path = PathBuf::from("/w/a/Cargo.toml");
		manifests.insert(
			path.clone(),
			"[package]\nname = \"a\"\n[[test]]\nname = \"custom\"\nharness = false\n[[test]]\nname = \"plain\"\n"
				.parse()
				.unwrap(),
		);
		let of = |kind: &str, name: &str| Artifact {
			executable: PathBuf::new(),
			fresh: false,
			kind: kind.to_owned(),
			name: name.to_owned(),
			manifest: path.clone(),
			test: true,
		};
		assert_eq!(
			manifest(&mut manifests, &of("test", "custom")).unwrap(),
			("a".to_owned(), false)
		);
		assert_eq!(
			manifest(&mut manifests, &of("test", "plain")).unwrap(),
			("a".to_owned(), true)
		);
		assert_eq!(
			manifest(&mut manifests, &of("lib", "a")).unwrap(),
			("a".to_owned(), true)
		);
	}

	#[test]
	fn shows_a_duration_briefly() {
		assert_eq!(seconds(Duration::from_secs(60)), "60s");
		assert_eq!(seconds(Duration::from_millis(1500)), "1.5s");
		assert_eq!(seconds(Duration::from_millis(1)), "0.001s");
	}

	#[test]
	fn lists_for_at_least_the_floor() {
		let floor = Duration::from_secs(30);
		assert_eq!(list_budget(Duration::from_millis(200)), floor);
		assert_eq!(list_budget(floor), floor);
		assert_eq!(list_budget(Duration::from_secs(60)), Duration::from_secs(60));
	}

	/// A libtest binary whose runner, a shell script, first runs `script`.
	#[cfg(unix)]
	fn slow_binary(script: &str) -> Binary {
		Binary {
			priority: BuildPriority::default(),
			label: "fx".to_owned(),
			libtest: true,
			shuffle: false,
			launch: Launch::Native {
				executable: PathBuf::from("fx"),
				triple: String::new(),
				manifest: PathBuf::new(),
				local: false,
				runner: ["sh", "-c", script, "sh"].map(OsString::from).to_vec(),
				dir: PathBuf::from("."),
				// The launch clears the environment, and sleep is found through PATH.
				env: BTreeMap::from([("PATH".to_owned(), std::env::var("PATH").unwrap())]),
			},
		}
	}

	#[cfg(unix)]
	fn list_under(
		timeout: &str,
		binary: &Binary,
		budget: impl Fn(Duration) -> Duration,
	) -> Result<Vec<String>, String> {
		let options = Options::parse(&args(&["--timeout", timeout])).unwrap();
		let run = Run {
			options: &options,
			mbx: None,
			exe: PathBuf::new(),
			workspace: None,
			preload: None,
			cache: None,
		};
		list_within(&run, binary, false, budget(options.timeout)).map(|(tests, _)| tests)
	}

	#[test]
	#[cfg(unix)]
	fn lists_a_slow_runner_past_a_short_timeout() {
		// The runner takes longer to list than --timeout gives a test.
		let binary = slow_binary("sleep 0.5 && echo 'tests::a: test'");
		assert_eq!(list_under("100ms", &binary, list_budget).unwrap(), ["tests::a"]);
	}

	#[test]
	#[cfg(unix)]
	fn fails_a_listing_that_runs_past_its_budget() {
		let binary = slow_binary("exec sleep 30; echo 'tests::a: test'");
		let err = list_under("100ms", &binary, |_| Duration::from_millis(300)).unwrap_err();
		assert!(err.contains("failed listing its tests (ran past 0.3s)"), "{err}");
	}

	#[test]
	#[cfg(target_os = "linux")]
	fn loaded_elf_digest_ignores_debuginfo_and_build_id_and_tracks_loaded_segments() {
		use object::elf;
		use object::read::elf::{FileHeader, ProgramHeader, SectionHeader};

		// Non-ELF input falls back to whole-file blake3.
		let plain = b"#!/bin/sh\necho hi\n";
		let (plain_hash, plain_pinned) = image_digest(plain, &[PathBuf::from("/bin/sh")]);
		assert_eq!(plain_hash, blake3::hash(plain).to_hex().to_string());
		assert!(plain_pinned);

		// A real ELF binary (this test runner executable itself).
		let exe = std::env::current_exe().unwrap();
		let original = std::fs::read(&exe).unwrap();
		let scratch = cargo::Scratch::create().unwrap();

		// 1. Debug-stripping moves e_shoff/e_shnum/e_shstrndx and removes non-loaded sections,
		//    leaving the loaded-ELF digest identical.
		let stripped_debug = scratch.0.join("stripped-debug");
		let status = Command::new("objcopy")
			.args(["--strip-debug"])
			.arg(&exe)
			.arg(&stripped_debug)
			.status()
			.unwrap();
		assert!(status.success(), "objcopy --strip-debug failed");
		let stripped_bytes = std::fs::read(&stripped_debug).unwrap();
		assert_ne!(original, stripped_bytes);
		let orig_hdr = elf::FileHeader64::<object::Endianness>::parse(original.as_slice()).unwrap();
		let strip_hdr = elf::FileHeader64::<object::Endianness>::parse(stripped_bytes.as_slice()).unwrap();
		let endian = orig_hdr.endian().unwrap();
		assert_ne!(orig_hdr.e_shoff(endian), strip_hdr.e_shoff(endian));
		assert_eq!(image_digest(&original, &[]).0, image_digest(&stripped_bytes, &[]).0);

		// Appending non-loaded bytes after the end of the file (and changing section headers)
		// leaves the digest unchanged and does not mark checkout-pinned. Build the marker at run
		// time so the literal does not appear in this test binary's own `.rodata`.
		let fake_checkout = PathBuf::from(["/unique", "nonloaded", "checkout", "marker"].join("-"));
		let mut trailing = original.clone();
		trailing.extend_from_slice(fake_checkout.as_os_str().as_encoded_bytes());
		let (trailing_hash, trailing_pinned) = image_digest(&trailing, std::slice::from_ref(&fake_checkout));
		assert_eq!(trailing_hash, image_digest(&original, &[]).0);
		assert!(!trailing_pinned);

		// 2. Changing `.note.gnu.build-id` bytes inside PT_LOAD leaves the digest unchanged.
		let sections = orig_hdr.sections(endian, original.as_slice()).unwrap();
		if let Some(build_id) = sections
			.iter()
			.find(|s| sections.section_name(endian, *s).ok() == Some(b".note.gnu.build-id"))
			&& let Some((off, size)) = build_id.file_range(endian)
			&& size > 0
		{
			let mut edited = original.clone();
			edited[(off + size - 1) as usize] ^= 0xff;
			assert_eq!(image_digest(&original, &[]).0, image_digest(&edited, &[]).0);
		}

		// 3. Changing a `.text` byte (same-size edit) changes the digest.
		let text = sections
			.iter()
			.find(|s| sections.section_name(endian, *s).ok() == Some(b".text"))
			.expect(".text section");
		let (text_off, text_size) = text.file_range(endian).expect(".text file range");
		assert!(text_size > 0);
		let mut edited_text = original.clone();
		edited_text[text_off as usize] ^= 0xff;
		assert_ne!(image_digest(&original, &[]).0, image_digest(&edited_text, &[]).0);

		// 4. Stripping section headers still hashes PT_LOAD bytes and catches same-size `.text`
		//    edits (and detects checkout paths in PT_LOAD).
		let stripped_shdrs = scratch.0.join("stripped-shdrs");
		let status = Command::new("objcopy")
			.args(["--strip-section-headers"])
			.arg(&exe)
			.arg(&stripped_shdrs)
			.status()
			.unwrap();
		assert!(status.success(), "objcopy --strip-section-headers failed");
		let shdrless = std::fs::read(&stripped_shdrs).unwrap();
		let shdrless_hdr = elf::FileHeader64::<object::Endianness>::parse(shdrless.as_slice()).unwrap();
		assert_eq!(shdrless_hdr.e_shnum(endian), 0);
		let mut shdrless_edited = shdrless.clone();
		let text_phdr = shdrless_hdr
			.program_headers(endian, shdrless.as_slice())
			.unwrap()
			.iter()
			.find(|p| p.p_type(endian) == elf::PT_LOAD && p.p_flags(endian).0 & elf::PF_X.0 != 0)
			.expect("executable PT_LOAD");
		let (exec_off, exec_size) = text_phdr.file_range(endian);
		assert!(exec_size > 0);
		shdrless_edited[exec_off as usize] ^= 0xff;
		assert_ne!(image_digest(&shdrless, &[]).0, image_digest(&shdrless_edited, &[]).0);

		// 5. Changing e_entry or PT_LOAD p_memsz changes the digest.
		let mut edited_entry = stripped_bytes.clone();
		let entry_off = std::mem::offset_of!(elf::FileHeader64<object::Endianness>, e_entry);
		edited_entry[entry_off] ^= 1;
		assert_ne!(image_digest(&stripped_bytes, &[]).0, image_digest(&edited_entry, &[]).0);

		// 6. ELF without PT_LOAD falls back to whole-file blake3.
		let mut no_phdrs = stripped_bytes[..64].to_vec();
		let phnum_off = std::mem::offset_of!(elf::FileHeader64<object::Endianness>, e_phnum);
		no_phdrs[phnum_off..phnum_off + 2].copy_from_slice(&0u16.to_le_bytes());
		assert_eq!(
			image_digest(&no_phdrs, &[]).0,
			blake3::hash(&no_phdrs).to_hex().to_string()
		);
	}
}
