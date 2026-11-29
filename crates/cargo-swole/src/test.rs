//! `swole test`: builds a Cargo workspace's tests once, linted by clippy-driver with warnings
//! denied, then runs them in parallel batches of one binary's tests, one test at a time a
//! process, so each test runs under a bound and a crash or hang names its test and the rest of
//! its batch still run.

mod libtest;
mod process;

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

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

options:
  --timeout <dur>   how long each test, and each binary's start-up, may run, as 500ms, 60s, or
                    5m (default: 60s); a binary that is not libtest's is bounded whole
  --jobs <n>        how many batches run at once (default: every core)
  --no-clippy       build without clippy-driver's lints
  --allow-warnings  let a build that warns run its tests
  --ignored         run only the tests marked #[ignore], such as those needing hardware
  --cross           build and run through cross, whose containers get --init so a signal
                    reaches the test (needs --target)";

/// What to test, and how.
struct Options {
	filters: Vec<String>,
	timeout: Duration,
	jobs: Option<usize>,
	clippy: bool,
	allow_warnings: bool,
	/// Whether to run only the ignored tests, as libtest's `--ignored`.
	ignored: bool,
	cross: bool,
	cargo: Vec<String>,
}

impl Options {
	fn parse(args: &[String]) -> Result<Self, String> {
		let mut options = Options {
			filters: Vec::new(),
			timeout: Duration::from_secs(60),
			jobs: None,
			clippy: true,
			allow_warnings: false,
			ignored: false,
			cross: false,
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
				"--allow-warnings" => options.allow_warnings = true,
				"--ignored" => options.ignored = true,
				"--cross" => options.cross = true,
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
		Ok(options)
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
		runner: Vec<OsString>,
		dir: PathBuf,
		env: BTreeMap<String, String>,
	},
	/// `cross test` with these arguments, which run only this binary.
	Cross { args: Vec<String> },
}

/// A test binary the build made.
struct Binary {
	/// The package and target, as a test's name is shown beside.
	label: String,
	/// Whether libtest is its harness, which lists and runs its tests one at a time; one that is
	/// not runs whole, as one test.
	libtest: bool,
	launch: Launch,
}

/// What every launch shares.
struct Run<'a> {
	options: &'a Options,
	/// mbx, when its scheduler paces test binaries, which then each wait for a core of its.
	mbx: Option<PathBuf>,
	/// swole itself, which runs a batch mbx granted.
	exe: PathBuf,
}

impl Run<'_> {
	/// How to run `binary` with `args`.
	fn command(&self, binary: &Binary, args: &[String], reserve: bool) -> Command {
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
				command.env_clear().envs(env);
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
		command
	}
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
	let options = Options::parse(args)?;
	let started = Instant::now();
	let dir = Path::new(".");
	let binaries = build(dir, &options)?;
	let jobs = match options.jobs {
		Some(jobs) => jobs,
		None => std::thread::available_parallelism()
			.map_err(|e| format!("cannot count this host's cores: {e}"))?
			.get(),
	};
	let run = Run {
		options: &options,
		mbx: mbx(),
		exe: crate::perf::helper()?,
	};
	let listed = parallel(jobs, &binaries, |binary| list(&run, binary));
	let mut selected = Vec::new();
	for (index, (binary, tests)) in binaries.iter().zip(listed).enumerate() {
		let tests: Vec<String> = tests?
			.into_iter()
			.filter(|name| {
				let shown = if binary.libtest { name } else { &binary.label };
				options.filters.is_empty() || options.filters.iter().any(|filter| shown.contains(filter.as_str()))
			})
			.collect();
		if !tests.is_empty() {
			selected.push((index, tests));
		}
	}
	let total: usize = selected.iter().map(|(_, tests)| tests.len()).sum();
	if total == 0 {
		return Err(if options.filters.is_empty() {
			"the build made no test".to_owned()
		} else {
			format!("no test's name contains {}", options.filters.join(" or "))
		});
	}
	let batches = batches(selected, jobs);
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
	let next = AtomicUsize::new(0);
	std::thread::scope(|scope| -> Result<(), String> {
		let (sender, receiver) = std::sync::mpsc::channel();
		for _ in 0..jobs.min(batches.len()) {
			let sender = sender.clone();
			let (run, batches, binaries, next) = (&run, &batches, &binaries, &next);
			scope.spawn(move || {
				loop {
					let index = next.fetch_add(1, Ordering::SeqCst);
					let Some(batch) = batches.get(index) else { break };
					let result = run_batch(run, &binaries[batch.binary], batch.binary, &batch.tests);
					let failed = result.is_err();
					if sender.send(result).is_err() || failed {
						// Stop taking batches: the run already failed.
						next.store(batches.len(), Ordering::SeqCst);
						break;
					}
				}
			});
		}
		drop(sender);
		for result in receiver {
			process::yield_to_interrupt();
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
	let count = |want: fn(&Verdict) -> bool| outcomes.iter().filter(|o| want(&o.verdict)).count();
	let failed = count(|v| matches!(v, Verdict::Failed(_)));
	println!(
		"swole: {} passed, {failed} failed, {} ignored in {}",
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
	kind: String,
	name: String,
	manifest: PathBuf,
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
		kind: field(&message["target"]["kind"][0], "a kind")?,
		name: field(&message["target"]["name"], "a name")?,
		manifest: PathBuf::from(field(&message["manifest_path"], "a manifest")?),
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

/// What swole adds to every cargo test it runs: the targets libtest runs unless the caller
/// names some, and the lints.
fn shared_args(options: &Options, config: &cargo_config2::Config) -> Result<Vec<String>, String> {
	let mut args = Vec::new();
	let selects = options.cargo.iter().any(|arg| {
		let flag = arg.split('=').next().unwrap_or(arg);
		[
			"--lib",
			"--bin",
			"--bins",
			"--test",
			"--tests",
			"--bench",
			"--benches",
			"--example",
			"--examples",
			"--all-targets",
		]
		.contains(&flag)
	});
	if !selects {
		// Every target libtest runs, leaving out benchmarks, examples, and doc tests.
		args.push("--tests".to_owned());
	}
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
	Ok(args)
}

/// Runs `cargo` with `args`, returning each test binary its messages report built.
fn artifacts(mut cargo: Command) -> Result<Vec<Artifact>, String> {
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

/// Builds the tests of the workspace in `dir`, and returns how to launch each test binary.
fn build(dir: &Path, options: &Options) -> Result<Vec<Binary>, String> {
	// From the absolute directory, so the library walks up to every config Cargo reads.
	let absolute = dir
		.canonicalize()
		.map_err(|e| format!("cannot resolve {}: {e}", dir.display()))?;
	let config = cargo_config2::Config::load_with_cwd(&absolute)
		.map_err(|e| format!("cannot read Cargo's configuration: {e}"))?;
	// Cargo's configuration as a library reads it misses `--config`, which would decide the runner.
	if let Some(source) = cargo::configured_cli(dir, &options.cargo, cargo::Key::Runner)? {
		return Err(format!(
			"{source} sets a runner, which swole would not chain: set it in a config file or CARGO_TARGET_<TRIPLE>_RUNNER"
		));
	}
	// Nor `build.target`, which would decide the triples the capturing runner is set for.
	if targets(&options.cargo).is_empty()
		&& let Some(source) = cargo::configured_cli(dir, &options.cargo, cargo::Key::Target)?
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
	// library takes literally.
	let triples: Vec<String> = config
		.build_target_for_config(targets(&options.cargo))
		.map_err(|e| format!("cannot tell which targets the build is for: {e}"))?
		.iter()
		.map(|target| match target.triple() {
			"host-tuple" => host.clone(),
			triple => triple.to_owned(),
		})
		.collect();
	// Cargo builds and runs a proc-macro's tests for the host, through the host's runner.
	let mut launched = triples.clone();
	if !launched.contains(&host) {
		launched.push(host);
	}
	let shared = shared_args(options, &config)?;
	let mut manifests = BTreeMap::new();
	eprintln!("swole: building tests in {}", dir.display());
	if options.cross {
		return cross(options, &config, &triples, &launched, &shared, &mut manifests);
	}
	let captures = cargo::Captures::create()?;
	let helper = crate::perf::helper()?;
	let helper = helper.to_str().ok_or("swole's own path is not UTF-8")?;
	// Only the variables Cargo's config is found by matter, and none of them may be other than UTF-8.
	let env: BTreeMap<String, String> = std::env::vars_os()
		.filter_map(|(name, value)| Some((name.into_string().ok()?, value.into_string().ok()?)))
		.collect();
	let mut command = Command::new("cargo");
	command.args(["test", "--message-format=json-render-diagnostics"]);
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
	let built = artifacts(command)?;
	let mut launches = cargo::launches(&captures.0)?;
	let mut runners: BTreeMap<String, Vec<OsString>> = BTreeMap::new();
	for triple in &launched {
		let runner = config
			.runner(triple.as_str())
			.map_err(|e| format!("cannot read {triple}'s runner: {e}"))?
			.map(|runner| {
				std::iter::once(runner.path.into_os_string())
					.chain(runner.args)
					.collect()
			})
			.unwrap_or_default();
		runners.insert(triple.clone(), runner);
	}
	let mut binaries = Vec::new();
	for artifact in built {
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
		binaries.push(Binary {
			label,
			libtest,
			launch: Launch::Native {
				executable: artifact.executable,
				runner: runners[&triple].clone(),
				dir: launch.dir,
				env: without_mbx_session(launch.env)?,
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
	config: &cargo_config2::Config,
	triples: &[String],
	launched: &[String],
	shared: &[String],
	manifests: &mut BTreeMap<PathBuf, toml::Table>,
) -> Result<Vec<Binary>, String> {
	for triple in launched {
		if config
			.runner(triple.as_str())
			.map_err(|e| format!("cannot read {triple}'s runner: {e}"))?
			.is_some()
		{
			let why = match triples.contains(triple) {
				true => "which cross's image would run in place of its own",
				false => "which a proc-macro's tests run through, and swole's own runner for them would conflict with",
			};
			return Err(format!("Cargo's configuration sets a runner for {triple}, {why}"));
		}
	}
	let mut command = Command::new("cross");
	command
		.args(["test", "--no-run", "--message-format=json-render-diagnostics"])
		.args(shared)
		.args(&options.cargo);
	let built = artifacts(command)?;
	let mut binaries = Vec::new();
	for artifact in built {
		let (package, libtest) = manifest(manifests, &artifact)?;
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
			let script = format!(
				"case \"$1\" in {}) ;; *) exit 0 ;; esac; exec ${{{variable}}} \"$@\"",
				quote(executable)
			);
			let runner = toml::Value::Array(["sh", "-c", &script, "sh"].into_iter().map(toml::Value::from).collect());
			args.push("--config".to_owned());
			args.push(format!("target.{}.runner={runner}", toml::Value::from(triple.as_str())));
		}
		binaries.push(Binary {
			label: label(&package, &artifact),
			libtest,
			launch: Launch::Cross { args },
		});
	}
	Ok(binaries)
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

/// The tests `binary` lists, or its own label when libtest is not its harness.
fn list(run: &Run, binary: &Binary) -> Result<Vec<String>, String> {
	if !binary.libtest {
		return Ok(vec![binary.label.clone()]);
	}
	let mut args = ["--list", "--format", "terse"].map(str::to_owned).to_vec();
	if run.options.ignored {
		args.push("--ignored".to_owned());
	}
	let mut child = process::spawn(run.command(binary, &args, false))?;
	let deadline = Instant::now() + run.options.timeout;
	let mut out = Vec::new();
	let mut err = Vec::new();
	// A runner may exit zero once terminated, which lists only part of the tests.
	let mut timed_out = false;
	let status = loop {
		match child.next(deadline)? {
			process::Next::Output(bytes) => out.extend(bytes),
			process::Next::Error(bytes) => err.extend(bytes),
			process::Next::Timeout => {
				timed_out = true;
				child.terminate();
			}
			process::Next::Done(status) => break status,
		}
	};
	let out = String::from_utf8_lossy(&out);
	if timed_out || !status.success() {
		let why = if timed_out {
			format!("ran past {}", seconds(run.options.timeout))
		} else {
			process::describe(status)
		};
		return Err(format!(
			"test binary {} failed listing its tests ({why}):\n{}{}",
			binary.label,
			indent(&out),
			indent(&String::from_utf8_lossy(&err))
		));
	}
	Ok(libtest::listed(&out))
}

/// Some of one binary's tests, which run in one process at a time.
struct Batch {
	binary: usize,
	tests: Vec<String>,
}

/// Splits each binary's `tests` into a batch for each of `jobs`, or one a test when it has
/// fewer: how long a test runs is unknown, and one slow test should not hold others behind it,
/// while a process launch costs little beside a test. Each batch takes every `count`th test, so
/// a module of slow tests spreads across batches rather than filling one. The batches take turns
/// across binaries, so each binary starts early rather than one binary's batches holding every
/// core.
fn batches(selected: Vec<(usize, Vec<String>)>, jobs: usize) -> Vec<Batch> {
	let mut split: Vec<std::vec::IntoIter<Batch>> = Vec::new();
	for (binary, tests) in selected {
		let count = jobs.min(tests.len());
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
}

impl Attempt {
	/// Why the test still running when the process ended has no result.
	fn unfinished(&self, timeout: &str) -> String {
		if self.timed_out {
			format!("ran past {timeout}, so it was killed")
		} else if self.nested && matches!(self.status.code(), Some(0 | 101)) {
			// libtest exited as it does once its tests ran, with this one unreported.
			"libtest's result for it was lost among the output of a libtest run it started that never finished"
				.to_owned()
		} else {
			format!("crashed: {}", process::describe(self.status))
		}
	}

	/// The last the process printed, without mbx's grant.
	fn tail(&self) -> String {
		let out = String::from_utf8_lossy(&self.parser.tail).replacen(&format!("{}\n", libtest::GRANTED), "", 1);
		match self.errors.is_empty() {
			true => out,
			false => format!("{out}\nstderr:\n{}", String::from_utf8_lossy(&self.errors)),
		}
	}
}

/// Runs `tests` of `binary` in one process, one at a time, each under the bound.
fn attempt(run: &Run, binary: &Binary, tests: &[String]) -> Result<Attempt, String> {
	let args: Vec<String> = if binary.libtest {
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
	let mut child = process::spawn(run.command(binary, &args, true))?;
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
					if !binary.libtest && event != Event::Granted {
						continue;
					}
					match event {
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
						// Only a test asked for, from this binary's own run, while none runs. A test
						// a nested run hides runs again in a fresh process. Once the bound ran out, the
						// test that ran past it keeps its verdict, whatever it prints while it dies.
						Event::Started(name) => {
							if !timed_out && running.is_none() && depth <= 1 && tests.contains(&name) {
								running = Some((name, now));
								nested = false;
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
	// A test that ran its own binary, whose run never closed, hides its result among that run's.
	// Run alone, the outer run's summary, its last, and its exit status still tell it.
	if let [only] = tests
		&& nested
		&& !timed_out
		&& let Some((name, start)) = &running
		&& name == only
		&& let Some(alone) = parser.summary.as_deref().and_then(|summary| alone(summary, status))
	{
		results.push((name.clone(), alone, start.elapsed()));
		running = None;
	}
	Ok(Attempt {
		results,
		running: running.map(|(name, start)| (name, start.elapsed())),
		nested,
		timed_out,
		status,
		elapsed: start.elapsed(),
		parser,
		errors,
	})
}

/// The result a libtest run of one test sums up as `summary` and exits with `status`, if they agree.
fn alone(summary: &str, status: ExitStatus) -> Option<Status> {
	if summary.starts_with("test result: ok. 1 passed; 0 failed;") && status.success() {
		Some(Status::Ok)
	} else if summary.starts_with("test result: FAILED. 0 passed; 1 failed;") && status.code() == Some(101) {
		Some(Status::Failed)
	} else {
		None
	}
}

/// Runs a batch: `tests` of `binary`, its `index`, in as many processes as crashes and hangs
/// take, then each that failed after other tests in its process alone.
fn run_batch(run: &Run, binary: &Binary, index: usize, tests: &[String]) -> Result<Vec<Outcome>, String> {
	let timeout = seconds(run.options.timeout);
	let mut outcomes: Vec<(Outcome, bool)> = Vec::new();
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
	while !remaining.is_empty() {
		let attempt = attempt(run, binary, &remaining)?;
		if !binary.libtest {
			let verdict = if attempt.timed_out {
				Some(format!("ran past {timeout}"))
			} else if !attempt.status.success() {
				Some(process::describe(attempt.status))
			} else {
				None
			};
			let outcome = match verdict {
				Some(why) => failed(&binary.label, why, attempt.tail(), attempt.elapsed),
				None => Outcome {
					binary: index,
					test: binary.label.clone(),
					verdict: Verdict::Passed,
					time: attempt.elapsed,
				},
			};
			outcomes.push((outcome, false));
			break;
		}
		let mut done: BTreeSet<String> = BTreeSet::new();
		for (position, (name, status, time)) in attempt.results.iter().enumerate() {
			// The attempt credits each asked test once.
			done.insert(name.clone());
			let verdict = match status {
				Status::Ok => Verdict::Passed,
				Status::Ignored => Verdict::Ignored,
				Status::Failed => {
					let captured = attempt.parser.captured.get(name);
					let mut outcome = failed(name, "failed".to_owned(), captured.cloned().unwrap_or_default(), *time);
					if let Verdict::Failed(failure) = &mut outcome.verdict {
						failure.lost = captured.is_none();
					}
					outcomes.push((outcome, position > 0));
					continue;
				}
			};
			outcomes.push((
				Outcome {
					binary: index,
					test: name.clone(),
					verdict,
					time: *time,
				},
				position > 0,
			));
		}
		let progressed = !done.is_empty() || attempt.running.is_some();
		let abnormal = attempt.timed_out || !attempt.status.success();
		if let Some((name, time)) = &attempt.running {
			done.insert(name.clone());
			let preceded = !attempt.results.is_empty();
			if attempt.nested && attempt.status.code() == Some(101) && attempt.parser.listed.contains(name) {
				// A libtest run it started hid its result line, but its own harness lists it failed.
				let output = attempt
					.parser
					.captured
					.get(name)
					.cloned()
					.unwrap_or_else(|| attempt.tail());
				outcomes.push((failed(name, "failed".to_owned(), output, *time), preceded));
			} else {
				let mut outcome = failed(name, attempt.unfinished(&timeout), attempt.tail(), *time);
				if let Verdict::Failed(failure) = &mut outcome.verdict {
					// A libtest run it started hid what it did, and may hide what later tests did, such
					// as a crash or hang: its run alone tells it.
					failure.hidden = attempt.nested && remaining.len() > 1;
				}
				outcomes.push((outcome, preceded));
			}
		}
		remaining.retain(|name| !done.contains(name));
		if remaining.is_empty() {
			let failures = attempt.results.iter().any(|(_, status, _)| *status == Status::Failed);
			if abnormal && attempt.running.is_none() && !failures {
				// Every test passed, yet the process did not end as it should.
				let why = if attempt.timed_out {
					format!("hung for {timeout} after its tests")
				} else {
					format!("exited with {} after its tests", process::describe(attempt.status))
				};
				outcomes.push((failed("", why, attempt.tail(), Duration::ZERO), false));
			}
			break;
		}
		if !progressed {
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
	}
	// A failure after other tests in its process reruns alone, to tell whether it broke itself,
	// as does one whose output a later crash or hang lost before libtest printed it.
	let mut finished = Vec::new();
	for (mut outcome, preceded) in outcomes {
		if let Verdict::Failed(failure) = &mut outcome.verdict
			&& (preceded || failure.lost || failure.hidden)
			&& !outcome.test.is_empty()
		{
			let alone = attempt(run, binary, std::slice::from_ref(&outcome.test))?;
			if failure.hidden {
				let result = alone.results.iter().find(|(name, ..)| *name == outcome.test);
				match result {
					Some((_, Status::Ok, time)) => {
						finished.push(Outcome {
							verdict: Verdict::Passed,
							time: *time,
							..outcome
						});
						continue;
					}
					Some((_, Status::Ignored, time)) => {
						finished.push(Outcome {
							verdict: Verdict::Ignored,
							time: *time,
							..outcome
						});
						continue;
					}
					Some((_, Status::Failed, _)) => {
						failure.why = "failed".to_owned();
						failure.output = alone
							.parser
							.captured
							.get(&outcome.test)
							.cloned()
							.unwrap_or_else(|| alone.tail());
					}
					None => {
						failure.why = alone.unfinished(&timeout);
						failure.output = alone.tail();
					}
				}
				finished.push(outcome);
				continue;
			}
			let passed = !alone.timed_out
				&& alone.status.success()
				&& alone
					.results
					.iter()
					.any(|(name, status, _)| *name == outcome.test && *status == Status::Ok);
			if preceded {
				failure.alone = Some(passed);
			}
			if failure.lost {
				failure.output = match alone.parser.captured.get(&outcome.test) {
					Some(captured) => format!("(from its run alone)\n{captured}"),
					None => format!("(from its run alone)\n{}", alone.tail()),
				};
			}
		}
		finished.push(outcome);
	}
	Ok(finished)
}

#[cfg(test)]
mod tests {
	use super::*;

	fn args(list: &[&str]) -> Vec<String> {
		list.iter().map(|s| (*s).to_owned()).collect()
	}

	#[test]
	fn tells_a_hidden_result_from_its_run_alone() {
		use std::os::unix::process::ExitStatusExt;
		let (ok, failed, crashed) = (
			ExitStatus::from_raw(0),
			ExitStatus::from_raw(101 << 8),
			ExitStatus::from_raw(6),
		);
		let passed = "test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 9 filtered out";
		let lost = "test result: FAILED. 0 passed; 1 failed; 0 ignored; 0 measured; 9 filtered out";
		assert_eq!(alone(passed, ok), Some(Status::Ok));
		assert_eq!(alone(lost, failed), Some(Status::Failed));
		// A summary and an exit that disagree, or a run of more than the one test, tell nothing.
		assert_eq!(alone(passed, failed), None);
		assert_eq!(alone(passed, crashed), None);
		assert_eq!(alone(lost, ok), None);
		assert_eq!(alone("test result: ok. 2 passed; 0 failed;", ok), None);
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
		let batches = batches(vec![(0, names(400)), (1, names(3)), (2, names(1))], 8);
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
		batches(selected, jobs).len()
	}

	#[test]
	fn reads_a_built_test_binary() {
		let message = serde_json::json!({
			"reason": "compiler-artifact",
			"manifest_path": "/w/a/Cargo.toml",
			"target": {"name": "run", "kind": ["test"]},
			"profile": {"test": true},
			"executable": "/w/target/debug/deps/run-0123",
		});
		let built = artifact(&message).unwrap().unwrap();
		assert_eq!(built.executable, Path::new("/w/target/debug/deps/run-0123"));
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
			kind: kind.to_owned(),
			name: name.to_owned(),
			manifest: path.clone(),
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
}
