//! `swole check`: builds and lints a Cargo workspace's tests exactly as `swole test` does, without
//! running any, so the `swole test` after it compiles nothing.
//!
//! [`BuildConfig`] is the one place both commands decide how Cargo compiles: the lints, the
//! targets, the profile defaults and the workspace's path remap. Whatever only running tests needs
//! (the capturing runner, the sandbox, the preload) stays in `swole test`.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::cargo;

pub const USAGE: &str = "\
usage: swole check [options] [-- cargo test args...]

Builds the Cargo workspace's tests as swole test does, linted by clippy-driver with warnings
denied, with benches and examples beside them, and the same profile defaults and path remap, but
runs none, so a swole test after a check that ran Cargo, with the same options, compiles
nothing. A recorded swole test build of the same request whose every package still holds skips
Cargo on native Linux, leaving target/ as it is (--no-cache warms it).

options:
  --no-clippy       build without clippy-driver's lints
  --allow-warnings  let a build that warns pass
  --no-cache        neither look up a recorded build nor remap the workspace's path, as
                    swole test builds without its cache (--no-cache, --no-sandbox,
                    --real-time, --time-warp or --shuffle)
  --cross           build through cross (needs --target)";

/// What decides how `swole check` and `swole test` compile, so both make the same `rustc`
/// invocations and so share every compiled artifact.
pub(crate) struct BuildConfig {
	pub(crate) clippy: bool,
	pub(crate) allow_warnings: bool,
	pub(crate) cross: bool,
	/// The workspace's root, which everything rustc writes names by a placeholder instead, so
	/// another checkout builds the same bytes; only for a native Linux build whose host tests run
	/// without a configured runner, as the test cache keys only those.
	pub(crate) remap: Option<PathBuf>,
	/// Cargo's own arguments.
	pub(crate) cargo: Vec<String>,
}

impl BuildConfig {
	pub(crate) fn new() -> Self {
		Self {
			clippy: true,
			allow_warnings: false,
			cross: false,
			remap: None,
			cargo: Vec::new(),
		}
	}

	/// Takes `arg` when it is one of the build's own options, saying whether it was.
	pub(crate) fn option(&mut self, arg: &str) -> bool {
		match arg {
			"--no-clippy" => self.clippy = false,
			"--allow-warnings" => self.allow_warnings = true,
			"--cross" => self.cross = true,
			_ => return false,
		}
		true
	}

	/// Refuses Cargo arguments neither command builds with, before any `--`.
	pub(crate) fn validate(&self) -> Result<(), String> {
		for arg in self.cargo.iter().take_while(|arg| *arg != "--") {
			let refused = match arg.as_str() {
				"--doc" => "doc tests are no libtest binary swole can run",
				_ if arg.starts_with("--message-format") => "swole reads Cargo's messages itself",
				_ => continue,
			};
			return Err(format!("cargo test {arg}: {refused}"));
		}
		if self.cross && targets(&self.cargo).is_empty() {
			return Err("--cross builds for another target: name it with -- --target <triple>".to_owned());
		}
		Ok(())
	}

	/// Whether the caller's Cargo arguments select targets, which leaves out swole's defaults.
	pub(crate) fn selects_targets(&self) -> bool {
		self.cargo.iter().any(|arg| cargo::test_target_flag(arg))
	}

	/// The Cargo build of the workspace in `dir`, with `targets` selecting what it builds where the
	/// caller selects nothing: `cargo test`, or `cross test`, with every flag and variable that
	/// moves what it compiles, before what only one command adds. With `no_run`, Cargo runs none
	/// of what it builds, which moves nothing it compiles.
	pub(crate) fn build(&self, dir: &Path, targets: Vec<String>, no_run: bool) -> Result<Build, String> {
		// From the absolute directory, so the library walks up to every config Cargo reads.
		let absolute = dir
			.canonicalize()
			.map_err(|e| format!("cannot resolve {}: {e}", dir.display()))?;
		// Without Windows' verbatim `\\?\` prefix, under which a configured relative path's `..`
		// would not resolve.
		#[cfg(windows)]
		let absolute = crate::windows::ordinary(&absolute)?;
		let config = cargo_config2::Config::load_with_cwd(&absolute)
			.map_err(|e| format!("cannot read Cargo's configuration: {e}"))?;
		// Cargo's configuration as a library reads it misses `--config`, which would decide the runner.
		if let Some(source) = cargo::configured_cli(dir, &self.cargo, cargo::Setting::Runner)? {
			return Err(format!(
				"{source} sets a runner, which swole would not chain: set it in a config file or CARGO_TARGET_<TRIPLE>_RUNNER"
			));
		}
		// Nor `build.target`, which would decide the triples the build is for.
		if self::targets(&self.cargo).is_empty()
			&& let Some(source) = cargo::configured_cli(dir, &self.cargo, cargo::Setting::Target)?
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
		let built: Vec<(String, cargo_config2::TargetTriple)> = config
			.build_target_for_config(self::targets(&self.cargo))
			.map_err(|e| format!("cannot tell which targets the build is for: {e}"))?
			.into_iter()
			.map(|target| match target.triple() {
				"host-tuple" => (host.clone(), cargo_config2::TargetTriple::from(host.clone())),
				triple => (triple.to_owned(), target),
			})
			.collect();
		let triples: Vec<String> = built.iter().map(|(triple, _)| triple.clone()).collect();
		// Cargo builds and runs a proc-macro's tests for the host, through the host's runner.
		let mut launched = built;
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
		let mut shared = targets;
		self.lints(&config, &mut shared)?;
		// Only the variables Cargo's config is found by matter, and none of them may be other than UTF-8.
		let env: BTreeMap<String, String> = std::env::vars_os()
			.filter_map(|(name, value)| Some((name.into_string().ok()?, value.into_string().ok()?)))
			.collect();
		let mut command = Command::new(if self.cross { "cross" } else { "cargo" });
		command.arg("test");
		if no_run {
			command.arg("--no-run");
		}
		command.arg("--message-format=json-render-diagnostics");
		// Only a native Linux test without a runner is cached, so a build for no such target leaves
		// the rustflags to Cargo. A proc-macro's host tests in a build for another target then miss
		// across checkouts.
		let cacheable =
			cfg!(target_os = "linux") && triples.contains(&host) && runners.get(&host).is_some_and(Vec::is_empty);
		#[cfg(unix)]
		let (remapped, linked) = match self.remap.as_deref().filter(|_| cacheable) {
			Some(root) => (
				cargo::add_rustflags(&mut command, dir, &self.cargo, &env, &cargo::remap(root)?)?,
				cargo::unused_rpaths(&env, root)?,
			),
			None => (None, BTreeMap::new()),
		};
		#[cfg(not(unix))]
		let (remapped, linked) = {
			let _ = cacheable;
			(None, BTreeMap::new())
		};
		command.envs(&linked).args(&shared).args(&self.cargo).current_dir(dir);
		Ok(Build {
			command,
			absolute,
			env,
			host,
			triples,
			launched,
			runners,
			shared,
			remapped,
			linked,
		})
	}

	/// Adds what swole lints every build with to `args`: clippy-driver as the workspace's rustc,
	/// unless `--no-clippy`, and warnings denied, unless `--allow-warnings`.
	fn lints(&self, config: &cargo_config2::Config, args: &mut Vec<String>) -> Result<(), String> {
		if self.clippy {
			if let Some(wrapper) = &config.build.rustc_workspace_wrapper {
				return Err(format!(
					"Cargo's configuration already wraps rustc in {}, which clippy-driver would replace: pass --no-clippy",
					wrapper.display()
				));
			}
			// Under cross, the container's toolchain has its own.
			let driver = if self.cross {
				PathBuf::from("clippy-driver")
			} else {
				clippy_driver(config)?
			};
			let driver = driver.to_str().ok_or("clippy-driver's path is not UTF-8")?;
			args.push("--config".to_owned());
			args.push(format!("build.rustc-workspace-wrapper={}", toml::Value::from(driver)));
		}
		if !self.allow_warnings {
			// Unlike `-D warnings`, this leaves the compiler's flags, and so every cached artifact, as
			// they are.
			args.push("--config".to_owned());
			args.push("build.warnings=\"deny\"".to_owned());
		}
		Ok(())
	}
}

/// A Cargo build of the workspace's tests, as [`BuildConfig::build`] makes it.
#[cfg_attr(
	not(unix),
	expect(dead_code, reason = "only swole test, which needs Unix, reads more than the command")
)]
pub(crate) struct Build {
	/// `cargo test` or `cross test`, with JSON messages on stdout, every flag and variable that
	/// moves what it compiles, and the caller's arguments.
	pub(crate) command: Command,
	/// The directory the build runs from, resolved.
	pub(crate) absolute: PathBuf,
	/// The caller's environment, where UTF-8.
	pub(crate) env: BTreeMap<String, String>,
	pub(crate) host: String,
	/// The targets the build is for.
	pub(crate) triples: Vec<String>,
	/// The targets whose runners launch its tests: its own, and the host's for a proc-macro's.
	pub(crate) launched: Vec<String>,
	/// Each launched target's configured runner, empty where none is.
	pub(crate) runners: BTreeMap<String, Vec<OsString>>,
	/// What swole adds to the caller's arguments: target selection and lints.
	pub(crate) shared: Vec<String>,
	/// The `CARGO_ENCODED_RUSTFLAGS` the remap set, if it set them.
	pub(crate) remapped: Option<String>,
	/// The linker variables the remap changed, with their new values.
	pub(crate) linked: BTreeMap<String, String>,
}

/// The triples Cargo's `--target` flags among `args` name.
pub(crate) fn targets(args: &[String]) -> Vec<String> {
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
	let beside = Path::new(sysroot.trim())
		.join("bin")
		.join(format!("clippy-driver{}", std::env::consts::EXE_SUFFIX));
	if out.status.success() && beside.is_file() {
		return Ok(beside);
	}
	crate::which("clippy-driver").ok_or_else(|| {
		"swole lints with clippy-driver, which this toolchain lacks: add clippy to it, or pass --no-clippy".to_owned()
	})
}

/// What `swole check` builds, and how.
struct Options {
	build: BuildConfig,
	cache: bool,
}

impl Options {
	fn parse(args: &[String]) -> Result<Self, String> {
		let mut options = Options {
			build: BuildConfig::new(),
			cache: true,
		};
		let mut args = args.iter();
		while let Some(arg) = args.next() {
			match arg.as_str() {
				"--no-cache" => options.cache = false,
				"--" => options.build.cargo = args.by_ref().cloned().collect(),
				arg if options.build.option(arg) => {}
				_ => return Err(format!("unknown argument {arg}\n\n{USAGE}")),
			}
		}
		if options.build.cargo.iter().any(|arg| arg == "--") {
			return Err("swole check runs no test binary to pass arguments to: drop the second --".to_owned());
		}
		// Idempotent, and left out so the request keys as `swole test`'s.
		options.build.cargo.retain(|arg| arg != "--no-run");
		options.build.validate()?;
		Ok(options)
	}

	/// Whether the build looks up `swole test`'s recorded builds and remaps the workspace's path
	/// as `swole test` does when it caches.
	fn caches(&self) -> bool {
		cfg!(target_os = "linux") && self.cache && !self.build.cross
	}
}

/// Runs `swole check`.
pub fn check(args: &[String]) -> Result<(), String> {
	if args
		.iter()
		.take_while(|arg| *arg != "--")
		.any(|arg| arg == "-h" || arg == "--help")
	{
		println!("{USAGE}");
		return Ok(());
	}
	let mut options = Options::parse(args)?;
	let cwd = std::env::current_dir().map_err(|e| format!("cannot read the current directory: {e}"))?;
	cargo::test_profile_defaults(&cwd, &mut options.build.cargo)?;
	#[cfg(target_os = "linux")]
	if options.caches() && recorded(&options.build)? {
		return Ok(());
	}
	let dir = Path::new(".");
	let default_targets = !options.build.selects_targets();
	let metadata = (default_targets || options.caches())
		.then(|| cargo::workspace_metadata(dir, &options.build.cargo))
		.transpose()?;
	let targets = metadata
		.as_ref()
		.filter(|_| default_targets)
		.map(|metadata| cargo::default_test_targets(dir, &options.build.cargo, metadata))
		.transpose()?
		.unwrap_or_default();
	if options.caches()
		&& let Some(metadata) = &metadata
	{
		options.build.remap = Some(cargo::metadata_layout(dir, &options.build.cargo, metadata)?.0);
	}
	eprintln!("swole: checking tests in {}", dir.display());
	let mut build = options.build.build(dir, targets, true)?;
	// Cargo's JSON messages hold nothing a check reports; the diagnostics render on stderr.
	let status = build
		.command
		.stdout(Stdio::null())
		.status()
		.map_err(|e| format!("cannot run {:?}: {e}", build.command.get_program()))?;
	if !status.success() {
		return Err(format!("the build failed ({status})"));
	}
	eprintln!("swole: built and linted every test target, running none");
	Ok(())
}

/// Whether the test cache holds a `swole test` build of the request `build` makes whose every
/// package still holds what it did, which it then says.
#[cfg(target_os = "linux")]
fn recorded(build: &BuildConfig) -> Result<bool, String> {
	use crate::test::{cache, packages};
	let Some(request) = packages::Request::new(&build.cargo, build.clippy, build.allow_warnings)? else {
		return Ok(false);
	};
	let mut store = cache::Store::open(cache::Roots::new(&request.root, None)?)?;
	let Some(binaries) = packages::lookup(&mut store, &request)? else {
		return Ok(false);
	};
	let packages: std::collections::BTreeSet<&Path> = binaries.iter().map(|binary| binary.manifest.as_path()).collect();
	eprintln!(
		"swole: the build's inputs match a recorded swole test build of {} package{}, so Cargo did not run \
		 (--no-cache builds anyway)",
		packages.len(),
		if packages.len() == 1 { "" } else { "s" }
	);
	Ok(true)
}
