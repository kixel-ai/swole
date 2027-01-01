//! A base commit's counts against the working tree's, on this host, from one directory.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, SystemTime};

use crate::ScratchFile;
use crate::cargo::{Member, Members};
use crate::fingerprint::Fnv;
use crate::lifecycle::Capture as _;
use crate::{Counter, Counts, Options, cargo, measure, metrics};

#[cfg(test)]
mod manifest_test;

/// The repository and shared compare worktree resolved for one `base` commit.
struct Repo {
	top: PathBuf,
	real: PathBuf,
	prefix: String,
	sha: String,
	tree: PathBuf,
}

impl Repo {
	fn open(base: &str) -> Result<Self, String> {
		let top = PathBuf::from(git(Path::new("."), &["rev-parse", "--show-toplevel"])?);
		// Git can print the common directory relative to the invocation directory.
		let common = PathBuf::from(git(Path::new("."), &["rev-parse", "--git-common-dir"])?);
		// Where the run is within the repository, so both sides run from the same place in the worktree.
		let prefix = git(Path::new("."), &["rev-parse", "--show-prefix"])?;
		let sha = git(
			Path::new("."),
			&[
				"rev-parse",
				"--verify",
				"--end-of-options",
				&format!("{base}^{{commit}}"),
			],
		)
		.map_err(|err| {
			format!(
				"{err}\n{base} was read as <base>, which must be a git commit. To choose benchmarks by name, pass \
				 --filter <pattern> (or --benchmarks <file|->) to swole sim or swole bench."
			)
		})?;
		let real = canonical(&top)?;
		let tree = worktree(&real, &canonical(&common)?)?;
		Ok(Self {
			top,
			real,
			prefix,
			sha,
			tree,
		})
	}

	/// Locks the shared worktree so another compare or time of this repository waits.
	fn lock(&self) -> Result<crate::lifecycle::LockedFile, String> {
		use std::fs::TryLockError;

		let path = self.tree.with_added_extension("lock");
		let mut options = File::options();
		options.create(true).write(true).truncate(false);
		// A Windows waiter denies deletion while its handle is open.
		#[cfg(windows)]
		{
			use std::os::windows::fs::OpenOptionsExt;
			use windows_sys::Win32::Storage::FileSystem::{FILE_SHARE_READ, FILE_SHARE_WRITE};
			options.share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE);
		}
		loop {
			let lock = options
				.open(&path)
				.map_err(|e| format!("cannot create {}: {e}", path.display()))?;
			match lock.try_lock() {
				Ok(()) => Ok(()),
				Err(TryLockError::WouldBlock) => {
					eprintln!("swole: another swole run holds {}, so waiting for it", path.display());
					crate::lifecycle::lock(&lock)
				}
				Err(TryLockError::Error(e)) => Err(e),
			}
			.map_err(|e| format!("cannot lock compare's worktree: {e}"))?;
			// A sweep may have unlinked the file between open and lock. Only the
			// named lock protects a checkout another run may already have recreated.
			if still_named(&lock).map_err(|e| format!("cannot stat {}: {e}", path.display()))? {
				let _ = lock.set_modified(SystemTime::now());
				return Ok(crate::lifecycle::LockedFile::new(lock));
			}
		}
	}
}

fn still_named(lock: &File) -> std::io::Result<bool> {
	#[cfg(unix)]
	{
		use std::os::unix::fs::MetadataExt;
		Ok(lock.metadata()?.nlink() != 0)
	}
	#[cfg(windows)]
	{
		let _ = lock;
		Ok(true)
	}
}

/// Counts `base`, then a snapshot of the working tree, both in one worktree of their own, under
/// `sim`, and prints each change. One directory counts both, so a path a
/// build compiles in, such as a panic's location, is the same on both sides and moves neither count.
pub fn compare(base: &str, options: &Options) -> Result<(), String> {
	// Probed before anything builds, so a host that cannot count fails first.
	let counter = Counter::new()?;
	let repo = Repo::open(base)?;
	// Taken first, so the head is the working tree as it was when compare started, however
	// long it waits for the lock or the base takes to count.
	let head = snapshot(
		&repo.top,
		&repo.tree.with_added_extension(format!("index-{}", std::process::id())),
	)?;
	let lock = repo.lock()?;
	sweep_worktrees(&crate::cache()?, &repo.tree);
	let Repo {
		top,
		real,
		prefix,
		sha,
		tree,
	} = repo;
	let mut both = options.clone();
	both.cargo = rebase(&options.cargo, &real, &tree, &prefix)?;
	// Parsed before either side counts, so a selector compare cannot resolve fails first.
	let args = parse(&both.cargo)?;
	let dir = tree.join(&prefix);
	checkout(&top, &tree, &sha, &prefix, &both.cargo)?;
	eprintln!(
		"swole: counting {base} ({}) in {}",
		&sha[..12.min(sha.len())],
		tree.display()
	);
	let picked = pick(&dir, &both, &args, base, Some(&tree))?;
	// A wanted benchmark may be new at the head or gone from it, but must be on one side.
	let mut before = count(&dir, &both, &counter, &picked, base, false)?;
	checkout(&top, &tree, &head, &prefix, &both.cargo)?;
	eprintln!(
		"swole: counting the working tree ({}) in {}",
		&head[..12.min(head.len())],
		tree.display()
	);
	let head_picked = pick(&dir, &both, &args, "the working tree", Some(&tree))?;
	neither(base, &picked, &head_picked)?;
	let mut after = count(&dir, &both, &counter, &head_picked, "the working tree", true)?;
	drop(lock);
	// The working tree's alone, since nobody can fix a base's.
	if before.counts.is_empty() && !after.foreign.is_empty() {
		return Err(cargo::foreign("no benchmark ran", &after.foreign));
	}
	if let Some(wanted) = &options.benchmarks {
		// Even where the other side counted it, which would otherwise read as added or removed.
		let vanished: Vec<&str> = before.skipped.union(&after.skipped).map(String::as_str).collect();
		if !vanished.is_empty() {
			return Err(counter.vanished(&vanished));
		}
		wanted.absent(before.counts.keys().chain(after.counts.keys()), false)?;
	}
	if before.counts.is_empty() && after.counts.is_empty() {
		return Err("no benchmark ran".to_owned());
	}
	// An empty side ran no benchmark process and therefore observed no benchmark libc.
	if before.counts.is_empty() {
		before.fingerprint = after.fingerprint.clone();
		before.environment = after.environment.clone();
		before.host = after.host.clone();
	} else if after.counts.is_empty() {
		after.fingerprint = before.fingerprint.clone();
		after.environment = before.environment.clone();
		after.host = before.host.clone();
	}
	crate::recorded::compare(&before.details, &after.details)?;
	comparable(&before, &after)?;
	if !options.json {
		let (rendered, order) = table(&before, &after);
		let mut output = format!("{}{rendered}", crate::fingerprint_line(&after.fingerprint));
		let mut caveats = Counts::none(&counter);
		caveats.threaded = before.threaded.union(&after.threaded).cloned().collect();
		let mut changed = Vec::new();
		for name in before.self_timed.union(&after.self_timed) {
			if metrics::SimCompareGuard::new(&before, &after, name).scope_changed {
				let side = if before.self_timed.contains(name) {
					"base"
				} else {
					"head"
				};
				changed.push(format!("{name} ({side} is self-timed)"));
			} else {
				caveats.self_timed.insert(name.clone());
			}
		}
		output.push_str(&crate::caveats(&caveats));
		if !changed.is_empty() {
			output.push_str(&format!(
				"\nScope changed for {}. Only the self-timed side counts the whole call including setup and teardown.\n",
				changed.join(", ")
			));
		}

		let pick = metrics::Pick::new(order, options.all_details, true);
		let (base_shown, head_shown) = (before.shown(), after.shown());
		let mut paired = BTreeMap::new();
		let mut attribution_names = Vec::new();
		for name in pick.names() {
			let guard = metrics::SimCompareGuard::new(&before, &after, name);
			if guard.comparable() {
				attribution_names.push(name.clone());
				continue;
			}
			// Details only applies an override to a measure present on both sides.
			let rows = head_shown[name]
				.iter()
				.filter(|m| guard.reason(&m.name).is_some())
				.map(|m| {
					(
						m.name.clone(),
						metrics::Paired {
							change: "unresolved".to_owned(),
							held: false,
						},
					)
				})
				.collect();
			paired.insert(name.clone(), rows);
		}
		output.push_str(&metrics::details(
			crate::Mode::Sim,
			Some(&base_shown),
			&head_shown,
			&paired,
			&pick,
		));
		output.push_str(&crate::attribution::table(&before, &after, &attribution_names));
		output.push_str(&crate::attribution::sites(&before, &after, &attribution_names));
		crate::write_stdout(&output)?;
	}
	options.write_report(|| metrics::report(&after, Some(&before), &counter, Some(&sha)))
}

/// A base commit checked out alone in compare's worktree for a time, which builds the working
/// tree where it is beside it, held from any other compare or time until dropped.
pub struct Checkout {
	/// The commit as the run names it.
	pub base: String,
	/// The commit's full ID.
	pub sha: String,
	/// Where to build it: the same place within the worktree as the run is within the repository.
	pub dir: PathBuf,
	/// The options to build it with, its Cargo args moved into the worktree and its target
	/// directory there.
	pub options: Options,
	/// Held until dropped, so no other compare or time checks out another commit under this one.
	_lock: crate::lifecycle::LockedFile,
}

impl Checkout {
	/// Checks `base` out, waiting for any other compare or time of this repository to finish.
	pub fn new(base: &str, options: &Options) -> Result<Self, String> {
		let repo = Repo::open(base)?;
		let lock = repo.lock()?;
		sweep_worktrees(&crate::cache()?, &repo.tree);
		let Repo {
			top,
			real,
			prefix,
			sha,
			tree,
		} = repo;
		// What a compare of these options builds stays warm, though this builds into the default.
		checkout(
			&top,
			&tree,
			&sha,
			&prefix,
			&rebase(&options.cargo, &real, &tree, &prefix)?,
		)?;
		Ok(Self {
			base: base.to_owned(),
			sha,
			dir: tree.join(&prefix),
			options: base_options(options, &real, &tree, &prefix)?,
			_lock: lock,
		})
	}

	/// The commit's ID, abbreviated.
	pub fn short(&self) -> &str {
		&self.sha[..12.min(self.sha.len())]
	}

	/// What the base and the working tree where the run is each build of their Cargo args, the
	/// working tree's those of `options`, as compare selects each side.
	pub fn select(&self, options: &Options) -> Result<Sides, String> {
		let before = pick(&self.dir, &self.options, &parse(&self.options.cargo)?, &self.base, None)?;
		Sides::with_head(&self.base, before, options)
	}
}

/// Move the manifest into the base and keep its executables separate even when a Cargo
/// config, CARGO_TARGET_DIR or --target-dir would put both builds at the same path.
fn base_options(options: &Options, top: &Path, tree: &Path, prefix: &str) -> Result<Options, String> {
	let mut moved = options.clone();
	let target = tree.join("target");
	let target = target.to_str().ok_or("the base's target path is not UTF-8")?;
	moved.cargo = retarget(&rebase(&options.cargo, top, tree, prefix)?, target);
	Ok(moved)
}

/// The Cargo args each side builds, `None` for a side with nothing they select.
pub struct Sides {
	/// The base's, in its worktree.
	pub base: Option<Vec<String>>,
	/// The working tree's.
	pub head: Option<Vec<String>>,
}

impl Sides {
	/// A caller-prepared folder corresponds to the invocation directory, even outside Git.
	pub fn prepared(folder: &str, options: &Options) -> Result<Self, String> {
		let dir = Path::new(folder);
		std::fs::read_dir(dir).map_err(|e| format!("cannot read --base-dir {folder}: {e}"))?;
		let dir = canonical(dir)?;
		let top = canonical(Path::new("."))?;
		let moved = base_options(options, &top, &dir, "")?;
		// Cargo could walk up from an empty folder and silently build the head twice.
		let manifest = dir.join(crate::cargo::manifest_path(&moved.cargo)?.unwrap_or("Cargo.toml"));
		let path = manifest
			.canonicalize()
			.map_err(|e| format!("cannot resolve --base-dir manifest {}: {e}", manifest.display()))?;
		if !path.starts_with(&dir) {
			return Err(format!("{} is outside --base-dir {folder}", manifest.display()));
		}
		let before = pick_in(&dir, &moved, &parse(&moved.cargo)?, folder, None)?;
		Self::with_head(folder, before, options)
	}

	fn with_head(base: &str, before: Selection, options: &Options) -> Result<Self, String> {
		// The run's own directory is the working tree's whether or not Git tracks it yet.
		let after = pick_in(
			Path::new("."),
			options,
			&parse(&options.cargo)?,
			"the working tree",
			None,
		)?;
		neither(base, &before, &after)?;
		Ok(Self {
			base: before.args,
			head: after.args,
		})
	}
}

/// Fails on a selector neither `before`, the side `base`, nor `after`, the working tree, has.
fn neither(base: &str, before: &Selection, after: &Selection) -> Result<(), String> {
	let neither: Vec<&str> = before.lacks.intersection(&after.lacks).map(String::as_str).collect();
	if neither.is_empty() {
		return Ok(());
	}
	Err(format!(
		"neither {base} nor the working tree has {}",
		neither.join(", ")
	))
}

/// Cargo `args` building into `target`, in place of any `--target-dir` they name.
fn retarget(args: &[String], target: &str) -> Vec<String> {
	let mut out = Vec::with_capacity(args.len() + 1);
	let mut args = args.iter();
	while let Some(arg) = args.next() {
		if arg == "--" {
			out.push(format!("--target-dir={target}"));
			out.push(arg.clone());
			out.extend(args.by_ref().cloned());
			return out;
		}
		if arg == "--target-dir" {
			args.next();
		} else if !arg.starts_with("--target-dir=") {
			out.push(arg.clone());
		}
	}
	out.push(format!("--target-dir={target}"));
	out
}

/// A Cargo argument as compare's selection reads it.
#[derive(Debug, PartialEq)]
enum Arg {
	/// `-p`'s or `--package`'s package name.
	Package(String),
	/// `--bench`'s target name.
	Bench(String),
	/// `--exclude`'s package name.
	Exclude(String),
	/// The features of one `-F` or `--features`, each on its own.
	Features(Vec<String>),
	/// Any other argument, passed through as it is.
	Other(String),
}

/// Reads the Cargo `args` before their `--`, refusing a package or benchmark target the selection
/// cannot resolve by its name alone, such as `name@1.0` or a glob, rather than passing it to a side
/// that may lack it.
fn parse(args: &[String]) -> Result<Vec<Arg>, String> {
	let mut out = Vec::new();
	let mut args = args.iter();
	while let Some(arg) = args.next() {
		if arg == "--" {
			out.push(Arg::Other(arg.clone()));
			out.extend(args.by_ref().cloned().map(Arg::Other));
			break;
		}
		// `-p name`, `-pname`, `-p=name`, `--package name`, or `--package=name`, and the same
		// forms of `-F` and `--bench`.
		let value = |short: &str, long: &str, args: &mut std::slice::Iter<String>| -> Result<Option<String>, String> {
			if arg == long || (!short.is_empty() && arg == short) {
				return args
					.next()
					.filter(|value| !value.starts_with('-'))
					.cloned()
					.map(Some)
					.ok_or(format!("compare needs {arg} to name its value"));
			}
			if let Some(value) = arg.strip_prefix(long).and_then(|rest| rest.strip_prefix('=')) {
				return Ok(Some(value.to_owned()));
			}
			if !short.is_empty()
				&& let Some(value) = arg.strip_prefix(short)
			{
				return Ok(Some(value.strip_prefix('=').unwrap_or(value).to_owned()));
			}
			Ok(None)
		};
		let named = |what: &str, name: String| {
			if !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
				Ok(name)
			} else {
				Err(format!(
					"compare selects each side's {what} by name, and cannot resolve {name:?}: name each one"
				))
			}
		};
		out.push(if let Some(name) = value("-p", "--package", &mut args)? {
			Arg::Package(named("packages", name)?)
		} else if let Some(name) = value("", "--bench", &mut args)? {
			Arg::Bench(named("benchmark targets", name)?)
		} else if let Some(name) = value("", "--exclude", &mut args)? {
			Arg::Exclude(named("excluded packages", name)?)
		} else if let Some(list) = value("-F", "--features", &mut args)? {
			Arg::Features(
				list.split(|c: char| c == ',' || c.is_whitespace())
					.filter(|feature| !feature.is_empty())
					.map(str::to_owned)
					.collect(),
			)
		} else {
			Arg::Other(arg.clone())
		});
	}
	Ok(out)
}

/// What one side builds: the Cargo args, or none when it has nothing they select, and what of
/// the selection it lacks.
struct Selection {
	args: Option<Vec<String>>,
	/// Each `-p name`, `--bench name`, and `feature name` the side lacks.
	lacks: BTreeSet<String>,
	/// Each `--bench name` in `lacks` whose target the side has, with the `required-features` its
	/// selection leaves off.
	unmet: BTreeMap<String, Vec<String>>,
	/// Each `--bench name` kept though swole cannot tell whether the side enables its
	/// `required-features`, which Cargo then decides.
	undecided: BTreeSet<String>,
}

/// What a side's selection asks of Cargo beyond its members' metadata.
trait Resolve {
	/// The features of the package `package`, which `member`'s manifest calls `called`.
	fn dependency(&mut self, member: &str, called: &str, package: &str) -> Result<BTreeSet<String>, String>;
	/// The features of each `cargo tree` root row of each member Cargo builds of the selectors `tree`.
	fn enabled(&mut self, tree: &[String]) -> Result<BTreeMap<String, BTreeSet<BTreeSet<String>>>, String>;
}

/// The side in `dir`, built with `args`, as Cargo resolves it, each read once and only when asked.
struct Side<'a> {
	dir: &'a Path,
	args: &'a [String],
	dependencies: Option<BTreeMap<String, Vec<crate::cargo::Edge>>>,
	enabled: Option<BTreeMap<String, BTreeSet<BTreeSet<String>>>>,
}

impl Resolve for Side<'_> {
	fn dependency(&mut self, member: &str, called: &str, package: &str) -> Result<BTreeSet<String>, String> {
		if self.dependencies.is_none() {
			self.dependencies = Some(crate::cargo::dependencies(self.dir, self.args)?);
		}
		let edges = self.dependencies.as_ref().and_then(|edges| edges.get(member));
		let mut found: Vec<&crate::cargo::Edge> = edges
			.into_iter()
			.flatten()
			.filter(|edge| edge.package == package)
			.collect();
		// A member depends on two versions of one package only under two names.
		if found.len() > 1 {
			found.retain(|edge| edge.called == called.replace('-', "_"));
		}
		match found[..] {
			[edge] => Ok(edge.features.clone()),
			_ => Err(format!(
				"compare cannot tell which package {member}'s dependency {called} resolves to: cargo metadata resolves it to {} of {package}",
				found.len()
			)),
		}
	}

	fn enabled(&mut self, tree: &[String]) -> Result<BTreeMap<String, BTreeSet<BTreeSet<String>>>, String> {
		if self.enabled.is_none() {
			self.enabled = Some(crate::cargo::enabled(self.dir, self.args, tree)?);
		}
		Ok(self.enabled.clone().unwrap_or_default())
	}
}

/// The Cargo `args` for a side whose workspace has `members`: each package, benchmark target,
/// and feature it lacks is left out, and a selection left with no package or no target selects
/// nothing. A feature stays when a package Cargo builds, or the dependency a `package/feature`
/// names, declares it, as `resolve` tells of a dependency outside the workspace; a named target
/// stays when the features the side keeps enable its `required-features`, as `resolve` tells when
/// its own features alone do not, and when `resolve` cannot tell, and fails when only some of the
/// packages with the name do, unless beside `--benches` or `--all-targets`. It refuses a
/// `package/feature` under resolver 1, which applies it to the current package too, so the side
/// could count it where the other does not.
fn select(args: &[Arg], members: &Members, resolve: &mut dyn Resolve) -> Result<Selection, String> {
	if members.legacy
		&& let Some(feature) = args.iter().find_map(|arg| match arg {
			Arg::Features(list) => list.iter().find(|feature| feature.contains('/')),
			_ => None,
		}) {
		return Err(format!(
			"compare cannot select --features {feature} per side under Cargo's resolver 1: set resolver = \"2\" or later"
		));
	}
	let packages: Vec<&String> = args
		.iter()
		.filter_map(|arg| match arg {
			Arg::Package(name) => Some(name),
			_ => None,
		})
		.collect();
	let kept: BTreeSet<&str> = packages
		.iter()
		.map(|name| name.as_str())
		.filter(|name| members.packages.contains_key(*name))
		.collect();
	let flag = |names: &[&str]| {
		args.iter()
			.take_while(|arg| **arg != Arg::Other("--".to_owned()))
			.any(|arg| matches!(arg, Arg::Other(arg) if names.contains(&arg.as_str())))
	};
	let whole = flag(&["--workspace", "--all"]);
	// Each builds every benchmark target of the packages, so one named target a side lacks
	// still leaves it a selection.
	let every_bench = flag(&["--benches", "--all-targets"]);
	let excluded: BTreeSet<&str> = args
		.iter()
		.filter_map(|arg| match arg {
			Arg::Exclude(name) => Some(name.as_str()),
			_ => None,
		})
		.collect();
	// Cargo looks for `--bench` among the packages it builds: every member but those excluded
	// under `--workspace`, which overrides `-p`, else those `-p` selects, else the default ones.
	let builds: BTreeMap<&str, &Member> = members
		.packages
		.iter()
		.filter(|(name, _)| {
			if whole {
				!excluded.contains(name.as_str())
			} else if !packages.is_empty() {
				kept.contains(name.as_str())
			} else {
				members.default.contains(*name)
			}
		})
		.map(|(name, member)| (name.as_str(), member))
		.collect();
	let mut has = |feature: &str| -> Result<bool, String> {
		// `package/feature` or `package?/feature` names a package Cargo builds, or a dependency
		// of one, which may be another member.
		let Some((package, feature)) = feature.split_once('/') else {
			// Resolver 1 gives a bare feature to the current package, whichever `-p` selects.
			return Ok(members.legacy || builds.values().any(|member| member.features.contains_key(feature)));
		};
		let package = package.strip_suffix('?').unwrap_or(package);
		if let Some(member) = builds.get(package) {
			return Ok(member.features.contains_key(feature));
		}
		for (name, dependency) in builds
			.iter()
			.filter_map(|(name, member)| Some((*name, member.dependencies.get(package)?)))
		{
			let declares = match members.packages.get(&dependency.package) {
				Some(member) if dependency.path => member.features.contains_key(feature),
				_ => resolve
					.dependency(name, package, &dependency.package)?
					.contains(feature),
			};
			if declares {
				return Ok(true);
			}
		}
		Ok(false)
	};
	let mut selection = Selection {
		args: None,
		lacks: BTreeSet::new(),
		unmet: BTreeMap::new(),
		undecided: BTreeSet::new(),
	};
	// Each `--features` as the side keeps it, read first, since a target's `required-features`
	// may come from one after it.
	let mut kept_features = Vec::new();
	for arg in args {
		if let Arg::Features(list) = arg {
			let mut kept = Vec::new();
			for feature in list {
				if has(feature)? {
					kept.push(feature.as_str());
				} else {
					selection.lacks.insert(format!("feature {feature}"));
				}
			}
			kept_features.push(kept);
		}
	}
	let features: Vec<&str> = kept_features.iter().flatten().copied().collect();
	let (all, no_default) = (flag(&["--all-features"]), flag(&["--no-default-features"]));
	// The selectors `cargo tree` reports the features of, as the side builds them.
	let mut tree = Vec::new();
	let mut kept_tree = kept_features.iter();
	let mut rest = args.iter().take_while(|arg| **arg != Arg::Other("--".to_owned()));
	while let Some(arg) = rest.next() {
		match arg {
			Arg::Package(name) if kept.contains(name.as_str()) => tree.extend(["-p".to_owned(), name.clone()]),
			Arg::Exclude(name) => tree.extend(["--exclude".to_owned(), name.clone()]),
			Arg::Features(_) => {
				let kept = kept_tree.next().expect("a kept list for each --features");
				if !kept.is_empty() {
					tree.extend(["--features".to_owned(), kept.join(",")]);
				}
			}
			Arg::Other(flag) if flag == "--target" => {
				tree.push(flag.clone());
				if let Some(Arg::Other(triple)) = rest.next() {
					tree.push(triple.clone());
				}
			}
			Arg::Other(flag)
				if flag.starts_with("--target=")
					|| ["--workspace", "--all", "--all-features", "--no-default-features"].contains(&flag.as_str()) =>
			{
				tree.push(flag.clone());
			}
			_ => {}
		}
	}
	// The `required-features` of `package`'s target it leaves off, if any, by its own features.
	let unmet = |package: &str, required: &[String]| {
		// A `package/feature` naming another member Cargo builds is that member's alone.
		let own: Vec<&str> = features
			.iter()
			.copied()
			.filter(|feature| {
				feature.split_once('/').is_none_or(|(named, _)| {
					let named = named.strip_suffix('?').unwrap_or(named);
					named == package || !builds.contains_key(named)
				})
			})
			.collect();
		let on = activated(builds[package], package, &own, all, no_default);
		let off: Vec<String> = required.iter().filter(|r| !on.contains(*r)).cloned().collect();
		(!off.is_empty()).then_some(off)
	};
	let mut out = Vec::new();
	let mut kept_features = kept_features.into_iter();
	let mut has_bench = false;
	for arg in args {
		match arg {
			Arg::Package(name) if kept.contains(name.as_str()) => out.extend(["-p".to_owned(), name.clone()]),
			Arg::Package(name) => {
				selection.lacks.insert(format!("-p {name}"));
			}
			Arg::Bench(name) => {
				let mut verdicts = Vec::new();
				for (package, member) in &builds {
					let Some(bench) = member.benches.get(name) else {
						continue;
					};
					let verdict = match unmet(package, &bench.required) {
						None => Verdict::On,
						// Features other members' dependencies unify into it may turn on the rest.
						Some(off) => {
							let enabled = resolve.enabled(&tree)?;
							unified(enabled.get(*package), off)
						}
					};
					verdicts.push((*package, verdict));
				}
				let lacked = format!("--bench {name}");
				let on: Vec<&str> = verdicts
					.iter()
					.filter(|(_, verdict)| matches!(verdict, Verdict::On))
					.map(|(package, _)| *package)
					.collect();
				let off: Vec<(&str, &Vec<String>)> = verdicts
					.iter()
					.filter_map(|(package, verdict)| match verdict {
						Verdict::Off(off) => Some((*package, off)),
						_ => None,
					})
					.collect();
				if verdicts.is_empty() {
					selection.lacks.insert(lacked);
				} else if off.is_empty() || (every_bench && !on.is_empty()) {
					// Beside `--benches` or `--all-targets`, Cargo builds whichever of them it can.
					if on.len() < verdicts.len() && !every_bench {
						selection.undecided.insert(lacked);
					}
					has_bench = true;
					out.extend(["--bench".to_owned(), name.clone()]);
				} else if on.is_empty() && off.len() == verdicts.len() {
					selection.unmet.insert(lacked.clone(), off[0].1.clone());
					selection.lacks.insert(lacked);
				} else if on.is_empty() {
					// Some are off and the rest undecided, which Cargo decides.
					selection.undecided.insert(lacked);
					has_bench = true;
					out.extend(["--bench".to_owned(), name.clone()]);
				} else {
					// Cargo fails on a named target whose features are off, whichever package it is in.
					let off: Vec<&str> = off.iter().map(|(package, _)| *package).collect();
					return Err(format!(
						"--bench {name} names a target {} builds and one {} lacks the required features of: select one package with -p",
						on.join(", "),
						off.join(", ")
					));
				}
			}
			Arg::Features(_) => {
				let kept = kept_features.next().expect("a kept list for each --features");
				if !kept.is_empty() {
					out.extend(["--features".to_owned(), kept.join(",")]);
				}
			}
			Arg::Exclude(name) => out.extend(["--exclude".to_owned(), name.clone()]),
			Arg::Other(arg) => out.push(arg.clone()),
		}
	}
	let wants_bench = args.iter().any(|arg| matches!(arg, Arg::Bench(_)));
	// Under `--workspace`, Cargo builds the members `--exclude` leaves, and fails with none left.
	let built = if whole {
		members.packages.keys().any(|name| !excluded.contains(name.as_str()))
	} else {
		packages.is_empty() || !kept.is_empty()
	};
	if built && (!wants_bench || has_bench || every_bench) {
		selection.args = Some(out);
	}
	Ok(selection)
}

/// Whether a side enables a benchmark target's `required-features`.
enum Verdict {
	On,
	/// Off, with the features some row of the package's lacks, as no row has them all.
	Off(Vec<String>),
	/// The package's root rows disagree, or it has none, so Cargo decides.
	Undecided,
}

/// Whether the features `off`, which a package's own features leave off, are on in `rows`, its
/// `cargo tree` root rows: on when every row has them all, off when no row does, and undecided
/// when the rows disagree, since `cargo tree` does not tell its target build from a host build.
/// A `dependency/feature` is undecided too, since the rows list only the package's own features.
fn unified(rows: Option<&BTreeSet<BTreeSet<String>>>, off: Vec<String>) -> Verdict {
	let Some(rows) = rows.filter(|rows| !rows.is_empty()) else {
		return Verdict::Undecided;
	};
	let own: Vec<&String> = off.iter().filter(|feature| !feature.contains('/')).collect();
	let has = |row: &BTreeSet<String>| own.iter().all(|feature| row.contains(*feature));
	if !rows.iter().any(has) {
		let missing = own
			.into_iter()
			.filter(|feature| rows.iter().any(|row| !row.contains(*feature)));
		Verdict::Off(missing.cloned().collect())
	} else if own.len() == off.len() && rows.iter().all(has) {
		Verdict::On
	} else {
		Verdict::Undecided
	}
}

/// What `member`, the package `name`, has on of the features `kept` on the command line, with
/// `--all-features` and `--no-default-features` as `all` and `no_default` say: each feature Cargo
/// activates, following what each enables, and each `dependency/feature` among them, as a target's
/// `required-features` may name. Features other members' dependencies unify into it stay out:
/// `cargo tree` tells those, when these leave a target's off.
fn activated(member: &Member, name: &str, kept: &[&str], all: bool, no_default: bool) -> BTreeSet<String> {
	let mut queue: Vec<&str> = Vec::new();
	if all {
		queue.extend(member.features.keys().map(String::as_str));
	}
	if !no_default {
		queue.push("default");
	}
	for feature in kept {
		match feature.split_once('/') {
			Some((package, feature)) if package.strip_suffix('?').unwrap_or(package) == name => queue.push(feature),
			_ => queue.push(feature),
		}
	}
	let mut on = BTreeSet::new();
	while let Some(value) = queue.pop() {
		if value.starts_with("dep:") {
			continue;
		}
		if let Some((dependency, feature)) = value.split_once('/') {
			// `dependency/feature` turns on the dependency's own implicit feature, if it has one,
			// where `dependency?/feature` does not.
			let dependency = dependency.strip_suffix('?').unwrap_or(dependency);
			on.insert(format!("{dependency}/{feature}"));
			if !value.contains("?/") {
				queue.push(dependency);
			}
			continue;
		}
		if let Some(enables) = member.features.get(value)
			&& on.insert(value.to_owned())
		{
			queue.extend(enables.iter().map(String::as_str));
		}
	}
	on
}

/// What the side checked out under `dir`, which the log calls `side`, builds of `args`, the Cargo
/// args of `options`: what its workspace has of them, from its metadata, which Cargo reads in
/// milliseconds.
fn pick(dir: &Path, options: &Options, args: &[Arg], side: &str, sim_tree: Option<&Path>) -> Result<Selection, String> {
	if !options.programs.is_empty() {
		return Ok(Selection {
			args: Some(options.cargo.clone()),
			lacks: BTreeSet::new(),
			unmet: BTreeMap::new(),
			undecided: BTreeSet::new(),
		});
	}
	// A directory only one side has, such as a new package's, selects nothing on the other. The
	// directory counts only when the side's revision tracks it, since an earlier side's build may
	// have left its output there.
	if !dir.exists() || git(dir, &["ls-tree", "HEAD", "--", "."])?.is_empty() {
		return none(args, side, dir.display().to_string());
	}
	pick_in(dir, options, args, side, sim_tree)
}

/// What the side in `dir`, which has that directory, builds of `args`, as `pick` says.
fn pick_in(
	dir: &Path,
	options: &Options,
	args: &[Arg],
	side: &str,
	sim_tree: Option<&Path>,
) -> Result<Selection, String> {
	// A manifest only one side has selects nothing on the other.
	if let Some(manifest) = crate::cargo::manifest_path(&options.cargo)?.filter(|manifest| !dir.join(manifest).exists())
	{
		return none(args, side, format!("--manifest-path {manifest}"));
	}
	let mut cargo = Side {
		dir,
		args: &options.cargo,
		dependencies: None,
		enabled: None,
	};
	let mut selection = select(args, &crate::cargo::members(dir, &options.cargo)?, &mut cargo)?;
	// A nested workspace shares bench and inspect's target unless the caller chose another
	// directory, for instance to keep instruction builds separate.
	if let Some(tree) = sim_tree
		&& let Some(args) = &mut selection.args
		&& crate::cargo::configured_target_dir(dir, &options.cargo, &crate::cargo::environment())?.is_none()
	{
		args.insert(0, format!("--target-dir={}", tree.join("target").display()));
	}
	for lacked in &selection.lacks {
		match selection.unmet.get(lacked) {
			Some(off) => eprintln!(
				"swole: {side} has {lacked}, but not the required features {} it needs, so builds without it",
				off.join(", ")
			),
			None => eprintln!("swole: {side} has no {lacked}, so builds without it"),
		}
	}
	for name in &selection.undecided {
		eprintln!(
			"swole: {side} may lack the required features of {name}, which swole cannot tell from cargo tree, so Cargo decides"
		);
	}
	Ok(selection)
}

/// The selection of a side, which the log calls `side`, that has no `absent` and so builds nothing.
fn none(args: &[Arg], side: &str, absent: String) -> Result<Selection, String> {
	eprintln!("swole: {side} has no {absent}, so builds nothing");
	// It lacks every selector too, so one the other side also lacks still fails.
	// With no member, it has no dependency or target to ask Cargo of.
	let mut cargo = Side {
		dir: Path::new("."),
		args: &[],
		dependencies: None,
		enabled: None,
	};
	let mut lacks = select(args, &Members::default(), &mut cargo)?.lacks;
	lacks.insert(absent);
	Ok(Selection {
		args: None,
		lacks,
		unmet: BTreeMap::new(),
		undecided: BTreeSet::new(),
	})
}

/// Counts the side checked out under `dir`, which the log calls `side`, with `counter`, building
/// what `selection` picked.
fn count(
	dir: &Path,
	options: &Options,
	counter: &Counter,
	selection: &Selection,
	side: &str,
	fail_harness: bool,
) -> Result<Counts, String> {
	let Some(args) = &selection.args else {
		eprintln!("swole: {side} has nothing the cargo args select, so counts none");
		return Ok(Counts::none(counter));
	};
	let mut options = options.clone();
	options.cargo = args.clone();
	measure(dir, &options, counter, false, fail_harness)
}

/// The working tree of the repository at `top` as a commit: `HEAD` when nothing differs from
/// it, else a commit on `HEAD` of every file Git tracks or would add, staged or not. It is built
/// in the scratch index at `index`, so the caller's index and stash stay as they were.
fn snapshot(top: &Path, index: &Path) -> Result<String, String> {
	let tree = tree(top, index)?;
	let head = git(top, &["rev-parse", "--verify", "HEAD^{commit}"])?;
	if tree == git(top, &["rev-parse", "--verify", "HEAD^{tree}"])? {
		return Ok(head);
	}
	// A fixed identity, since the host's Git may have none.
	let out = Command::new("git")
		.args(["commit-tree", &tree, "-p", &head, "-m", "swole: the working tree"])
		.current_dir(top)
		.env("GIT_AUTHOR_NAME", "swole")
		.env("GIT_AUTHOR_EMAIL", "swole@localhost")
		.env("GIT_COMMITTER_NAME", "swole")
		.env("GIT_COMMITTER_EMAIL", "swole@localhost")
		.capture()
		.map_err(|e| format!("cannot run git: {e}"))?;
	output(&["commit-tree"], out)
}

/// The working tree of the repository at `top` as a Git tree of every file Git tracks or would
/// add, staged or not, built in the scratch index at `index`.
fn tree(top: &Path, index: &Path) -> Result<String, String> {
	let scratch = ScratchFile::new(index);
	let lock = index.with_added_extension("lock");
	let _lock = ScratchFile::new(&lock);
	if top.join(".gitmodules").exists() {
		dirty_submodules(&git(
			top,
			// Without the optional lock, status never refreshes the caller's index.
			&[
				"--no-optional-locks",
				"status",
				"--porcelain=v2",
				"--ignore-submodules=none",
				"-z",
			],
		)?)?;
	}
	// A copy of the caller's index, whose cached file stats spare `add` hashing every file again.
	let own = PathBuf::from(git(
		top,
		&["rev-parse", "--path-format=absolute", "--git-path", "index"],
	)?);
	// The copy keeps the original's modification time, since Git tells a file edited in the tick of
	// the index's last write from a clean one by comparing the two, and a newer copy would pass it as clean.
	let copy = std::fs::copy(&own, index).and_then(|_| {
		let modified = std::fs::metadata(&own)?.modified()?;
		std::fs::File::options().write(true).open(index)?.set_modified(modified)
	});
	match copy {
		Ok(()) => {}
		Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
			let _ = std::fs::remove_file(index);
		}
		Err(e) => return Err(format!("cannot copy {} to {}: {e}", own.display(), index.display())),
	}
	let staged = |args: &[&str]| -> Result<String, String> {
		let out = Command::new("git")
			.args(["-c", "core.splitIndex=false"])
			.args(args)
			.current_dir(top)
			.env("GIT_INDEX_FILE", index)
			.capture()
			.map_err(|e| format!("cannot run git: {e}"))?;
		output(args, out)
	};
	staged(&["add", "--all", "--", ":/"])?;
	let tree = staged(&["write-tree"])?;
	std::fs::remove_file(index).map_err(|e| format!("cannot remove {}: {e}", index.display()))?;
	scratch.disarm();
	Ok(tree)
}

/// Refuses a submodule with uncommitted or untracked changes, from `git status
/// --porcelain=v2 -z`: the snapshot holds only the commit each submodule has checked out.
fn dirty_submodules(status: &str) -> Result<(), String> {
	let mut entries = status.split('\0');
	while let Some(entry) = entries.next() {
		// A changed entry is `1 XY sub ... path`, or `2 XY sub ... path` followed by its
		// original path as an entry of its own.
		let count = match entry.as_bytes().first() {
			Some(b'1') => 9,
			Some(b'2') => {
				entries.next();
				10
			}
			_ => continue,
		};
		let fields: Vec<&str> = entry.splitn(count, ' ').collect();
		let (Some(sub), Some(path)) = (fields.get(2), fields.get(count - 1)) else {
			return Err(format!("git status printed an entry it does not document: {entry}"));
		};
		// `S<c><m><u>`: a submodule, then whether its commit, tracked files, or untracked files changed.
		if let [b'S', _, m, u] = sub.as_bytes()
			&& (*m == b'M' || *u == b'U')
		{
			return Err(format!(
				"submodule {path} has uncommitted changes, which swole cannot snapshot: commit them in it"
			));
		}
	}
	Ok(())
}

fn canonical(path: &Path) -> Result<PathBuf, String> {
	path.canonicalize()
		.map_err(|e| format!("cannot resolve {}: {e}", path.display()))
}

/// All linked worktrees share Git's common directory, so it identifies the repository even
/// after the caller's checkout goes away. A bare repository is its own common directory.
fn worktree(top: &Path, common: &Path) -> Result<PathBuf, String> {
	let repo = if common.ends_with(".git") {
		common.parent().expect("a .git directory has a parent")
	} else {
		common
	};
	let cache = crate::cache()?;
	// Cargo reads every .cargo/config.toml above the build, including one in either checkout.
	let real = canonical(&cache)?;
	if real.starts_with(top) || real.starts_with(repo) {
		return Err(format!(
			"the cache {} is inside the repository, where its .cargo/config.toml would configure the base: point XDG_CACHE_HOME outside it",
			cache.display()
		));
	}
	let mut hash = Fnv::default();
	hash.bytes(common.as_os_str().as_encoded_bytes());
	let name = repo.file_name().map_or("repo".into(), |name| name.to_string_lossy());
	let name = format!("{name}-{:012x}", hash.0 >> 16);
	// The cached checkout itself now has the same key. Never force-checkout over the caller.
	let entry = real.join(&name);
	let entry = if entry.exists() { canonical(&entry)? } else { entry };
	if top.starts_with(&entry) {
		return Err("cannot compare from inside the cached worktree: run from another checkout".to_owned());
	}
	let tree = cache.join(name);
	Ok(tree)
}

// Match the test store's sweep cadence. Keep two weekly cycles of builds warm before
// reclaiming their target directories (620 MiB to 2.7 GiB each in the cache audit).
const COMPARE_SWEEP_EVERY: Duration = Duration::from_secs(60);
const COMPARE_STALE: Duration = Duration::from_secs(14 * 24 * 60 * 60);
const COMPARE_STAMP: &str = "compare-sweep";

/// At most one run scans the cache. Never wait for another sweep or a busy checkout.
fn sweep_worktrees(cache: &Path, active: &Path) {
	let stamp_path = cache.join(COMPARE_STAMP);
	let first = !stamp_path.exists();
	let Ok(stamp) = File::options()
		.create(true)
		.truncate(false)
		.write(true)
		.open(stamp_path)
	else {
		return;
	};
	if stamp.try_lock().is_err() {
		return;
	}
	let stamp = crate::lifecycle::LockedFile::new(stamp);
	if !first && !stamp_expired(&stamp, COMPARE_SWEEP_EVERY) {
		return;
	}
	let Ok(entries) = fs::read_dir(cache) else { return };
	for entry in entries.flatten() {
		if crate::lifecycle::interrupted() {
			break;
		}
		let path = entry.path();
		if path == active || !entry.file_type().is_ok_and(|ty| ty.is_dir()) || !compare_name(&path) {
			continue;
		}
		let name = path.with_added_extension("lock");
		let mut options = File::options();
		options.create(true).truncate(false).write(true);
		// A Windows waiter must be able to open the marker while the sweep removes the tree.
		#[cfg(windows)]
		{
			use std::os::windows::fs::OpenOptionsExt;
			use windows_sys::Win32::Storage::FileSystem::{FILE_SHARE_READ, FILE_SHARE_WRITE};
			options.share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE);
		}
		let Ok(lock) = options.open(&name) else {
			continue;
		};
		if lock.try_lock().is_err() {
			continue;
		}
		let lock = crate::lifecycle::LockedFile::new(lock);
		// The lock records each use, even when Git checks out the same commit again.
		if disposable(&path, expired(&lock, COMPARE_STALE)).unwrap_or(false) {
			// Removing the marker first makes a partial eviction self-healing. checkout() sees a
			// missing .git and discards whatever remains before recreating the worktree.
			let _ = fs::remove_file(path.join(".git"));
			if fs::remove_dir_all(&path).is_ok() {
				// Unix keeps the lock through unlink, so a waiter never sees a half-removed tree.
				// Windows must close the handle first: unlinking an open marker enters
				// STATUS_DELETE_PENDING and makes a concurrent Repo::lock fail to open it.
				#[cfg(windows)]
				drop(lock);
				let _ = fs::remove_file(name);
			}
		}
	}
	let _ = stamp.set_modified(SystemTime::now());
}

fn expired(file: &File, age: Duration) -> bool {
	file.metadata()
		.and_then(|m| m.modified())
		.is_ok_and(|at| at.elapsed().is_ok_and(|elapsed| elapsed >= age))
}

fn stamp_expired(file: &File, age: Duration) -> bool {
	file.metadata()
		.and_then(|m| m.modified())
		.map_or(true, |at| at.elapsed().map_or(true, |elapsed| elapsed >= age))
}

fn compare_name(path: &Path) -> bool {
	let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
		return false;
	};
	let Some((prefix, digest)) = name.rsplit_once('-') else {
		return false;
	};
	!prefix.is_empty() && digest.len() == 12 && digest.bytes().all(|byte| byte.is_ascii_hexdigit())
}

/// A linked worktree's .git and commondir can each be relative to their containing directory.
/// Leave standalone repositories and unreadable entries alone, and never run Git in a sibling.
fn disposable(path: &Path, stale: bool) -> std::io::Result<bool> {
	let git = path.join(".git");
	let meta = match git.symlink_metadata() {
		Ok(meta) => meta,
		Err(err) => return Ok(err.kind() == std::io::ErrorKind::NotFound),
	};
	if meta.is_dir() {
		return Ok(!git.join("HEAD").try_exists()?);
	}
	if !meta.is_file() {
		return Ok(true);
	}
	if stale {
		return Ok(true);
	}
	let text = fs::read_to_string(git)?;
	let Some(target) = text.trim_end().strip_prefix("gitdir: ") else {
		return Ok(true);
	};
	let gitdir = path.join(target);
	if !gitdir.join("HEAD").try_exists()? || !gitdir.join("commondir").try_exists()? {
		return Ok(true);
	}
	let common = fs::read_to_string(gitdir.join("commondir"))?;
	Ok(common.trim_end().is_empty() || !gitdir.join(common.trim_end()).try_exists()?)
}

/// `args` for compare's worktree: an absolute `--manifest-path` in the repository at `top`
/// moves to the same file under `tree`, and one outside it, which would count the same
/// workspace twice, is refused.
fn rebase(args: &[String], top: &Path, tree: &Path, prefix: &str) -> Result<Vec<String>, String> {
	crate::cargo::manifest_path(args)?;
	let mut out = Vec::with_capacity(args.len());
	let mut args = args.iter();
	while let Some(arg) = args.next() {
		if arg == "--" {
			out.push(arg.clone());
			out.extend(args.by_ref().cloned());
			break;
		}
		let (flag, path) = if arg == "--manifest-path" {
			out.push(arg.clone());
			match args.next() {
				Some(path) => ("", path.as_str()),
				None => break,
			}
		} else if let Some(path) = arg.strip_prefix("--manifest-path=") {
			("--manifest-path=", path)
		} else {
			out.push(arg.clone());
			continue;
		};
		let manifest = Path::new(path);
		#[cfg(windows)]
		let resolved = if manifest.has_root() || matches!(manifest.components().next(), Some(std::path::Component::Prefix(_)))
		{
			Some(std::path::absolute(manifest).map_err(|e| format!("cannot resolve {path}: {e}"))?)
		} else {
			None
		};
		#[cfg(windows)]
		let manifest = resolved.as_deref().unwrap_or(manifest);
		let rebased = if manifest.is_absolute() {
			// The nearest directory up that exists, since the manifest may be only the base's.
			let path = manifest;
			let existing = path
				.ancestors()
				.find(|dir| dir.exists())
				.ok_or_else(|| format!("cannot locate --manifest-path {}", path.display()))?;
			let canonical = normalize(
				&canonical(existing)?.join(
					path.strip_prefix(existing)
						.expect("an ancestor prefixes its descendant"),
				),
			);
			let path = path.display();
			let relative = canonical.strip_prefix(top).map_err(|_| {
				format!(
					"--manifest-path {path} is outside the repository (outside --base-dir), so compare would count it twice"
				)
			})?;
			tree.join(relative)
				.to_str()
				.ok_or("the base's worktree path is not UTF-8")?
				.to_owned()
		} else {
			let resolved = normalize(&top.join(prefix).join(manifest));
			if !resolved.starts_with(top) {
				return Err(format!(
					"--manifest-path {path} is outside the repository (outside --base-dir), so compare would count it twice"
				));
			}
			path.to_owned()
		};
		out.push(format!("{flag}{rebased}"));
	}
	Ok(out)
}

fn normalize(path: &Path) -> PathBuf {
	let mut out = PathBuf::new();
	for component in path.components() {
		match component {
			std::path::Component::CurDir => {}
			std::path::Component::ParentDir => {
				out.pop();
			}
			component => out.push(component.as_os_str()),
		}
	}
	out
}

/// Checks `sha` out at `tree`, a detached worktree of the repository at `top` kept between
/// compares, so what builds of `args` in its directory `prefix` leave stays warm for the next side
/// and the next compare.
fn checkout(top: &Path, tree: &Path, sha: &str, prefix: &str, args: &[String]) -> Result<(), String> {
	let path = tree.to_str().ok_or("compare's worktree path is not UTF-8")?;
	// A crashed add can leave a directory with no .git. A fresh clone at the same path can
	// leave a .git pointing to a worktree registration that no longer exists.
	if tree.is_dir() && (!tree.join(".git").exists() || git(tree, &["rev-parse", "--git-dir"]).is_err()) {
		if crate::lifecycle::interrupted() {
			return Err("interrupted checking compare's worktree".into());
		}
		std::fs::remove_dir_all(tree).map_err(|e| format!("cannot remove {}: {e}", tree.display()))?;
	}
	if tree.join(".git").exists() {
		// A killed Git process can leave the registration locked even though the worktree lock
		// is available. The repository lock is held by the caller, so removing this stale lock is safe.
		if let Ok(gitdir) = git(tree, &["rev-parse", "--git-dir"]) {
			let gitdir = PathBuf::from(gitdir);
			let gitdir = if gitdir.is_absolute() {
				gitdir
			} else {
				tree.join(gitdir)
			};
			remove_git_locks(&gitdir);
		}
		git(tree, &["checkout", "--quiet", "--detach", "--force", sha])?;
		// A lockfile the commit does not track is one an earlier side's build resolved, which
		// would pin this side's dependencies to that side's.
		clean(tree, prefix, args, &crate::cargo::environment())?;
	} else {
		// Forget a worktree whose directory a cache cleanup removed, so it can be added again.
		git(top, &["worktree", "prune"])?;
		git(top, &["worktree", "add", "--quiet", "--detach", path, sha])?;
	}
	// Git copies the first caller's sparse patterns on add. Disable them only when active:
	// disabling unconditionally would enable extensions.worktreeConfig for ordinary repos.
	if git(tree, &["config", "--bool", "--default", "false", "core.sparseCheckout"])? == "true" {
		git(tree, &["sparse-checkout", "disable"])?;
	}
	if tree.join(".gitmodules").exists() {
		git(
			tree,
			&["submodule", "update", "--quiet", "--init", "--recursive", "--force"],
		)?;
		git(
			tree,
			&[
				"submodule",
				"foreach",
				"--recursive",
				"git",
				"clean",
				"--quiet",
				"--force",
				"--force",
				"-d",
				"-x",
				"-e",
				"target/",
			],
		)?;
	}
	Ok(())
}

fn remove_git_locks(dir: &Path) {
	let Ok(entries) = fs::read_dir(dir) else { return };
	for entry in entries.flatten() {
		let path = entry.path();
		if path.is_dir() {
			remove_git_locks(&path);
		} else if path
			.file_name()
			.is_some_and(|name| name == "index.lock" || name == "HEAD.lock")
		{
			let _ = fs::remove_file(path);
		}
	}
}

/// Removes everything untracked from the worktree `tree` but what builds of `args` in its directory
/// `prefix`, under `env`, leave in their target directory.
fn clean(tree: &Path, prefix: &str, args: &[String], env: &BTreeMap<String, String>) -> Result<(), String> {
	let mut clean = vec!["clean", "--quiet", "--force", "--force", "-d", "-x", "-e", "target/"];
	let target = target_pattern(tree, prefix, args, env)?;
	if let Some(target) = &target {
		clean.extend(["-e", target]);
	}
	git(tree, &clean)?;
	Ok(())
}

/// The ignore pattern of the target directory those builds name, `None` when they name none that
/// exists inside `tree`.
fn target_pattern(
	tree: &Path,
	prefix: &str,
	args: &[String],
	env: &BTreeMap<String, String>,
) -> Result<Option<String>, String> {
	let dir = tree.join(prefix);
	// The commit may lack the directory, but the configuration above it still holds for the other side.
	let dir = dir.ancestors().find(|dir| dir.is_dir()).unwrap_or(tree);
	// A `--config` file only the other side has cannot be read here, and this side may build nothing.
	// Losing a warm directory costs a rebuild, and Cargo reports a config that is really wrong.
	let configured = crate::cargo::configured_target_dir(dir, args, env).ok().flatten();
	let Some(target) = configured.and_then(|target| target.canonicalize().ok()) else {
		return Ok(None);
	};
	let tree = tree
		.canonicalize()
		.map_err(|e| format!("cannot resolve {}: {e}", tree.display()))?;
	let Some(inside) = target.strip_prefix(tree).ok().filter(|inside| *inside != Path::new("")) else {
		return Ok(None);
	};
	let mut pattern = String::new();
	for component in inside.components() {
		pattern.push('/');
		let name = component.as_os_str().to_str();
		for c in name
			.ok_or_else(|| format!("{} is not UTF-8", target.display()))?
			.chars()
		{
			if matches!(c, '\\' | '*' | '?' | '[') {
				pattern.push('\\');
			}
			pattern.push(c);
		}
	}
	pattern.push('/');
	Ok(Some(pattern))
}

/// Runs git in `dir`, returning its trimmed stdout.
pub(crate) fn git(dir: &Path, args: &[&str]) -> Result<String, String> {
	let out = Command::new("git")
		.args(args)
		.current_dir(dir)
		.capture()
		.map_err(|e| format!("cannot run git: {e}"))?;
	output(args, out)
}

/// The trimmed stdout of `git args`, or its failure.
fn output(args: &[&str], out: std::process::Output) -> Result<String, String> {
	if !out.status.success() {
		return Err(format!(
			"git {} failed: {}",
			args.join(" "),
			String::from_utf8_lossy(&out.stderr).trim()
		));
	}
	String::from_utf8(out.stdout)
		.map(|s| s.trim().to_owned())
		.map_err(|_| "git printed something not UTF-8".to_owned())
}

fn comparable(before: &Counts, after: &Counts) -> Result<(), String> {
	// Both sides' rustflags may differ, as a change to the repository's configuration does, which
	// is what a comparison measures; the environment may not.
	if before.environment != after.environment {
		return Err(format!(
			"the base counted under fingerprint {} and the working tree under {}: their counts do not compare",
			before.environment, after.environment
		));
	}
	Ok(())
}

/// The change of each benchmark from `before` to `after`, a Markdown table: the largest changes first, sim's estimated cycles
/// among them, then each benchmark one side has, then those that held, with the likely cause
/// beside each regression its measures explain, and a count of several samples their least and
/// most beside their median. And each benchmark in the table's order, with whether it moved.
fn table(before: &Counts, after: &Counts) -> (String, Vec<(String, bool)>) {
	let names: BTreeSet<&String> = before.counts.keys().chain(after.counts.keys()).collect();
	let cell = |counts: &Counts, name: &str| match (counts.counts.get(name), counts.spread.get(name)) {
		(Some(count), Some((least, most))) => format!("{}{count} ({least} to {most})", metrics::SAMPLED),
		(Some(count), None) => count.to_string(),
		(None, _) => "-".to_owned(),
	};
	// A sampled count compares against its spread, never as one exact count.
	let side = |counts: &Counts, count: u64, name: &str| {
		let spread = counts
			.spread
			.get(name)
			.map(|&(least, most)| (least as f64, most as f64));
		(count as f64, spread)
	};
	let (base, head) = (before.shown(), after.shown());
	let mut rows = Vec::new();
	for name in names {
		let (rank, impact, change, cause) = match (before.counts.get(name), after.counts.get(name)) {
			(Some(&b), Some(&a)) => {
				let guard = metrics::SimCompareGuard::new(before, after, name);
				let (b_side, a_side) = (side(before, b, name), side(after, a, name));
				// Sim's estimated cycles are a headline too, which a change of misses alone moves.
				let cycles = |side: &BTreeMap<String, Vec<crate::Measure>>| {
					side.get(name)?
						.iter()
						.find(|m| m.name == crate::profile::ESTIMATED)
						.map(|m| (m.value, m.spread))
				};
				let headlines = std::iter::once((b_side, a_side)).chain(cycles(&base).zip(cycles(&head)));
				// A sampled count moves only past its spread, including beside one exact count.
				// A moved benchmark sorts by the headlines that moved, a held one by every one.
				let mut moved = false;
				let (mut moved_impact, mut held_impact) = (0.0f64, 0.0f64);
				// The estimated cycles' change, whenever they moved, beside the instructions', since either
				// can be what regressed.
				let mut change = if guard.comparable() {
					metrics::change(b_side, a_side)
				} else {
					"unresolved".to_owned()
				};
				for (index, ((b, b_spread), (a, a_spread))) in headlines.enumerate() {
					let shifted = !metrics::overlaps((b, b_spread), (a, a_spread));
					if index > 0 && shifted && guard.comparable() {
						change += &format!(", cycles {}", metrics::change((b, b_spread), (a, a_spread)));
					}
					moved |= shifted;
					let impact = if b == 0.0 { f64::INFINITY } else { (a - b).abs() / b };
					held_impact = held_impact.max(impact);
					if shifted {
						moved_impact = moved_impact.max(impact);
					}
				}
				let impact = if moved { moved_impact } else { held_impact };
				// Both sides count under one environment, so their counts compare, but a benchmark
				// that reads other variables on one side counts in another series.
				if before.label(name) != after.label(name) {
					change += ", environment changed";
				}
				if guard.scope_changed {
					change += ", scope changed";
				}
				if guard.throughput_changed.is_some() {
					change += ", throughput changed";
				}
				if !guard.comparable() {
					(metrics::Rank::OneSide, 0.0, change, None)
				} else if moved {
					let cause = crate::diagnose::sim_cause(&base[name], &head[name]).map(|cause| cause.summary);
					(metrics::Rank::Moved, impact, change, cause)
				} else {
					(metrics::Rank::Held, impact, change, None)
				}
			}
			(None, Some(_)) => (metrics::Rank::OneSide, 0.0, "added".to_owned(), None),
			(Some(_), None) => (metrics::Rank::OneSide, 0.0, "removed".to_owned(), None),
			(None, None) => unreachable!("every name comes from one side"),
		};
		rows.push(metrics::Row {
			name,
			cells: format!("{} | {} | {change}", cell(before, name), cell(after, name)),
			rank,
			impact,
			cause,
		});
	}
	metrics::headline("base | head | change", "---:|---:|---:", rows)
}

#[cfg(test)]
mod test;

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn builds_the_base_into_its_own_target_directory_alone() {
		let args = |list: &[&str]| list.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
		assert_eq!(
			retarget(
				&args(&[
					"--target-dir",
					"a",
					"--locked",
					"--target-dir=b",
					"--",
					"--target-dir",
					"c"
				]),
				"/t"
			),
			args(&["--locked", "--target-dir=/t", "--", "--target-dir", "c"])
		);
		assert_eq!(retarget(&[], "/t"), args(&["--target-dir=/t"]));
	}

	#[test]
	fn checks_out_from_a_repository_cloned_again() {
		let scratch = crate::cargo::Scratch::create().unwrap();
		let (top, tree) = (scratch.0.join("repo"), scratch.0.join("tree"));
		let clone = |text: &str| {
			let _ = std::fs::remove_dir_all(&top);
			std::fs::create_dir(&top).unwrap();
			std::fs::write(top.join("file"), text).unwrap();
			git(&top, &["init", "--quiet"]).unwrap();
			git(&top, &["add", "file"]).unwrap();
			let identity = [
				"-c",
				"user.name=t",
				"-c",
				"user.email=t@t",
				"-c",
				"commit.gpgsign=false",
			];
			git(&top, &[&identity[..], &["commit", "--quiet", "-m", text]].concat()).unwrap();
			git(&top, &["rev-parse", "HEAD"]).unwrap()
		};
		for text in ["first", "second"] {
			let sha = clone(text);
			checkout(&top, &tree, &sha, "", &[]).unwrap();
			assert_eq!(std::fs::read_to_string(tree.join("file")).unwrap(), text);
			// What a build leaves stays for the next side of the same clone.
			std::fs::write(tree.join("built"), text).unwrap();
			checkout(&top, &tree, &sha, "", &[]).unwrap();
			assert!(
				!tree.join("built").exists(),
				"untracked files outside target are cleaned"
			);
		}
	}

	#[test]
	fn rebases_an_absolute_manifest_path_into_the_base() {
		let top = Path::new(env!("CARGO_MANIFEST_DIR")).canonicalize().unwrap();
		let manifest = top.join("Cargo.toml");
		let manifest = manifest.to_str().unwrap();
		let tree = Path::new("/base");
		let args = |list: &[&str]| list.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
		let rebased = rebase(
			&args(&[
				"--manifest-path",
				manifest,
				"--locked",
				"--",
				"--manifest-path",
				manifest,
			]),
			&top,
			tree,
			"",
		)
		.unwrap();
		assert_eq!(
			rebased,
			args(&[
				"--manifest-path",
				tree.join("Cargo.toml").to_str().unwrap(),
				"--locked",
				"--",
				"--manifest-path",
				manifest
			])
		);
		let equals = format!("--manifest-path={manifest}");
		assert_eq!(
			rebase(&args(&[&equals]), &top, tree, "").unwrap(),
			args(&[&format!("--manifest-path={}", tree.join("Cargo.toml").display())])
		);
		assert_eq!(
			rebase(&args(&["--manifest-path", "Cargo.toml"]), &top, tree, "").unwrap(),
			args(&["--manifest-path", "Cargo.toml"])
		);
		// A manifest only the base has, gone from the working tree.
		let gone = top.join("gone/Cargo.toml");
		assert_eq!(
			rebase(&args(&["--manifest-path", gone.to_str().unwrap()]), &top, tree, "").unwrap(),
			args(&[
				"--manifest-path",
				tree.join("gone").join("Cargo.toml").to_str().unwrap()
			])
		);
		let err = rebase(&args(&["--manifest-path", manifest]), &top.join("src"), tree, "").unwrap_err();
		assert!(err.contains("outside the repository"), "{err}");
	}

	pub(super) fn counts(fingerprint: &str, names: &[(&str, u64)]) -> Counts {
		Counts {
			fingerprint: fingerprint.to_owned(),
			environment: fingerprint.to_owned(),
			host: String::new(),
			counts: names.iter().map(|(name, ir)| ((*name).to_owned(), *ir)).collect(),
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

	#[test]
	fn tables_each_change_and_each_benchmark_one_side_has() {
		let before = counts("f", &[("a", 200), ("gone", 5), ("held", 9), ("small", 100)]);
		let mut after = counts("f", &[("a", 150), ("new", 7), ("held", 9), ("small", 101)]);
		after.spread.insert("a".to_owned(), (140, 160));
		// The largest change first, then each benchmark one side has, then those that held.
		let (table, order) = table(&before, &after);
		assert_eq!(
			table,
			"| benchmark | base | head | change |\n|---|---:|---:|---:|\n\
			 | a | 200 | ~150 (140 to 160) | -25.00% (beyond spread) |\n| small | 100 | 101 | +1.00% |\n\
			 | gone | 5 | - | removed |\n| new | - | 7 | added |\n| held | 9 | 9 | +0.00% |\n"
		);
		assert_eq!(
			order,
			[
				("a", true),
				("small", true),
				("gone", true),
				("new", true),
				("held", false)
			]
			.map(|(name, moved)| (name.to_owned(), moved))
		);
	}

	#[test]
	fn sorts_a_moved_benchmark_by_the_headlines_that_moved() {
		let cycles = |value: f64| vec![crate::Measure::new(crate::profile::ESTIMATED, value, "cycles")];
		let mut before = counts("f", &[("wide", 1000), ("small", 100)]);
		let mut after = counts("f", &[("wide", 1500), ("small", 120)]);
		// Its instructions held within their spreads, so only its cycles' 5% moved it.
		before.spread.insert("wide".to_owned(), (900, 2000));
		after.spread.insert("wide".to_owned(), (1400, 2500));
		before.details.insert("wide".to_owned(), cycles(10_000.0));
		after.details.insert("wide".to_owned(), cycles(10_500.0));
		let (_, order) = table(&before, &after);
		assert_eq!(
			order,
			[("small", true), ("wide", true)].map(|(name, moved)| (name.to_owned(), moved))
		);
	}

	#[test]
	fn shows_the_cycles_change_beside_moved_instructions() {
		let cycles = |value: f64| vec![crate::Measure::new(crate::profile::ESTIMATED, value, "cycles")];
		let mut before = counts("f", &[("a", 10_000)]);
		let mut after = counts("f", &[("a", 9_900)]);
		before.details.insert("a".to_owned(), cycles(10_000.0));
		after.details.insert("a".to_owned(), cycles(15_000.0));
		let (rendered, _) = table(&before, &after);
		assert!(rendered.contains("| -1.00%, cycles +50.00% |"), "{rendered}");
	}

	#[test]
	fn names_the_likely_cause_beside_a_regression() {
		let measures = |instructions: f64, misses: f64| {
			vec![
				crate::Measure::new("instructions", instructions, "instructions"),
				crate::Measure::new("LL instruction misses", 0.0, "events"),
				crate::Measure::new("LL read misses", misses, "events"),
				crate::Measure::new("LL write misses", 0.0, "events"),
			]
		};
		let mut before = counts("f", &[("a", 10_000), ("b", 10_000)]);
		let mut after = counts("f", &[("a", 10_100), ("b", 9_000)]);
		before.details.insert("a".to_owned(), measures(10_000.0, 1.0));
		after.details.insert("a".to_owned(), measures(10_100.0, 20.0));
		before.details.insert("b".to_owned(), measures(10_000.0, 1.0));
		after.details.insert("b".to_owned(), measures(9_000.0, 20.0));
		let (rendered, _) = table(&before, &after);
		// An improvement names none, even where its misses grew.
		assert_eq!(
			rendered,
			"| benchmark | base | head | change | likely cause |\n|---|---:|---:|---:|---|\n\
			 | b | 10000 | 9000 | -10.00% |  |\n\
			 | a | 10000 | 10100 | +1.00% | memory-bound (LL MPKI 0.100 → 1.980) |\n"
		);
		// Sim's estimated cycles are a headline too: misses alone move them, and the benchmark.
		let cycles = |misses: f64| {
			let mut measures = measures(10_000.0, misses);
			measures.push(crate::Measure::new(
				crate::profile::ESTIMATED,
				10_000.0 + 100.0 * misses,
				"cycles",
			));
			measures
		};
		let mut before = counts("f", &[("c", 10_000)]);
		let mut after = counts("f", &[("c", 10_000)]);
		before.details.insert("c".to_owned(), cycles(1.0));
		after.details.insert("c".to_owned(), cycles(20.0));
		let (rendered, order) = table(&before, &after);
		assert!(
			rendered
				.ends_with("| c | 10000 | 10000 | +0.00%, cycles +18.81% | memory-bound (LL MPKI 0.100 → 2.000) |\n"),
			"{rendered}"
		);
		assert_eq!(order, [("c".to_owned(), true)]);
	}

	#[test]
	fn refuses_only_a_submodule_with_uncommitted_changes() {
		let hash = "0".repeat(40);
		let entry = |sub: &str, path: &str| format!("1 .M {sub} 160000 160000 160000 {hash} {hash} {path}\0");
		// A submodule at another commit, which the snapshot records, and a file.
		let fine = entry("SC..", "moved") + &entry("N...", "a file") + "? untracked\0";
		dirty_submodules(&fine).unwrap();
		let err = dirty_submodules(&entry("S.M.", "edited")).unwrap_err();
		assert!(err.contains("submodule edited"), "{err}");
		dirty_submodules(&entry("S..U", "new")).unwrap_err();
		let renamed = format!("2 R. S.M. 160000 160000 160000 {hash} {hash} R100 to\0from\0");
		let err = dirty_submodules(&renamed).unwrap_err();
		assert!(err.contains("submodule to"), "{err}");
	}

	#[test]
	fn refuses_two_fingerprints() {
		let err = comparable(&counts("f", &[("a", 1)]), &counts("g", &[("a", 1)])).unwrap_err();
		assert!(err.contains("do not compare"), "{err}");
		// Two builds' rustflags are no other environment: the tree under test names the series.
		let mut flagged = counts("f rustflags", &[("a", 1)]);
		flagged.environment = "f".to_owned();
		assert!(comparable(&counts("f", &[("a", 1)]), &flagged).is_ok());
	}

	fn strings(list: &[&str]) -> Vec<String> {
		list.iter().map(|s| (*s).to_owned()).collect()
	}

	#[test]
	fn parses_each_form_of_a_selector() {
		let args = parse(&strings(&[
			"-p",
			"a",
			"-pb",
			"-p=c",
			"--package",
			"d",
			"--package=e",
			"--bench",
			"x",
			"--bench=y",
			"--benches",
			"-F",
			"a/f, g",
			"--features=b/h",
			"--",
			"-p",
			"z",
		]))
		.unwrap();
		let package = |name: &str| Arg::Package(name.to_owned());
		let other = |arg: &str| Arg::Other(arg.to_owned());
		assert_eq!(
			args,
			[
				package("a"),
				package("b"),
				package("c"),
				package("d"),
				package("e"),
				Arg::Bench("x".to_owned()),
				Arg::Bench("y".to_owned()),
				other("--benches"),
				Arg::Features(strings(&["a/f", "g"])),
				Arg::Features(strings(&["b/h"])),
				other("--"),
				other("-p"),
				other("z"),
			]
		);
		for refused in [
			&["-p", "a@1.0"][..],
			&["-p", "moq-*"],
			&["--bench", "x*"],
			&["-p"],
			&["--bench", "--locked"],
			&["--workspace", "--exclude", "legacy-*"],
		] {
			assert!(parse(&strings(refused)).is_err(), "{refused:?}");
		}
	}

	/// A member `name` with its benchmark targets and their `required-features`, its features and
	/// what each enables, and its dependencies, each by the name its manifest calls it and its
	/// package's, none by path.
	fn member(
		name: &str,
		benches: &[(&str, &[&str])],
		features: &[(&str, &[&str])],
		dependencies: &[(&str, &str)],
	) -> (String, Member) {
		let member = Member {
			benches: benches
				.iter()
				.map(|(bench, required)| {
					let target = crate::cargo::Bench {
						required: strings(required),
						..Default::default()
					};
					((*bench).to_owned(), target)
				})
				.collect(),
			features: features
				.iter()
				.map(|(feature, enables)| ((*feature).to_owned(), strings(enables)))
				.collect(),
			dependencies: dependencies
				.iter()
				.map(|(called, package)| {
					(
						(*called).to_owned(),
						crate::cargo::Dependency {
							package: (*package).to_owned(),
							path: false,
						},
					)
				})
				.collect(),
			..Member::default()
		};
		(name.to_owned(), member)
	}

	/// Cargo's answers for a side: the dependencies outside the workspace, `dep` and `b`, whose
	/// features it lists, and `bad`, which it fails to resolve; and the features it turns on.
	#[derive(Default)]
	struct Fake {
		enabled: BTreeMap<String, BTreeSet<BTreeSet<String>>>,
		/// The selectors each `enabled` asked of, so a test sees Cargo asked only when needed.
		asked: Vec<Vec<String>>,
	}

	impl Fake {
		/// Cargo rooting each of `packages` once, with no feature another member unifies in.
		fn bare(packages: &[&str]) -> Self {
			Self {
				enabled: packages
					.iter()
					.map(|package| ((*package).to_owned(), BTreeSet::from([BTreeSet::new()])))
					.collect(),
				..Self::default()
			}
		}
	}

	impl Resolve for Fake {
		fn dependency(&mut self, _: &str, called: &str, package: &str) -> Result<BTreeSet<String>, String> {
			let set = |features: &[&str]| features.iter().map(|f| (*f).to_owned()).collect();
			match package {
				"dep" => Ok(set(&["f", "g"])),
				"b" => Ok(set(&["f"])),
				_ => Err(format!("cannot resolve {called}")),
			}
		}

		fn enabled(&mut self, tree: &[String]) -> Result<BTreeMap<String, BTreeSet<BTreeSet<String>>>, String> {
			self.asked.push(tree.to_vec());
			Ok(self.enabled.clone())
		}
	}

	#[test]
	fn selects_only_what_a_side_has() {
		// Run from `a`'s directory, so `a` alone is the default.
		// `c` calls a dependency `b`, as the other side calls a member.
		let members = Members {
			packages: BTreeMap::from([
				member("a", &[("x", &[])], &[("g", &[]), ("h", &[])], &[("dep", "dep")]),
				member("c", &[("z", &[])], &[("g", &[])], &[("b", "b")]),
			]),
			default: BTreeSet::from(["a".to_owned()]),
			legacy: false,
		};
		let select = |args: &[&str]| select(&parse(&strings(args)).unwrap(), &members, &mut Fake::default()).unwrap();

		// A package and its feature, and a target, only the other side has.
		let picked = select(&[
			"-p",
			"a",
			"-p",
			"b",
			"--bench",
			"x",
			"--bench",
			"y",
			"--features",
			"b/f,a/g,h",
			"--locked",
		]);
		assert_eq!(
			picked.args.unwrap(),
			strings(&["-p", "a", "--bench", "x", "--features", "a/g,h", "--locked"])
		);
		assert_eq!(
			picked.lacks,
			strings(&["-p b", "--bench y", "feature b/f"]).into_iter().collect()
		);

		// A target is looked for among the packages Cargo builds: those `-p` selects, else every
		// member under `--workspace` but those excluded, else the default ones.
		let picked = select(&["-p", "a", "--bench", "z"]);
		assert!(picked.args.is_none());
		assert_eq!(picked.lacks, BTreeSet::from(["--bench z".to_owned()]));
		assert!(select(&["--bench", "z"]).args.is_none());
		assert_eq!(
			select(&["--workspace", "--bench", "z"]).args.unwrap(),
			["--workspace", "--bench", "z"]
		);
		assert!(
			select(&["--workspace", "--exclude", "c", "--bench", "z"])
				.args
				.is_none()
		);
		assert!(select(&["--all", "--exclude=c", "--bench", "z"]).args.is_none());
		// `--workspace` overrides `-p`, which Cargo still requires to name a member.
		assert_eq!(
			select(&["--workspace", "-p", "a", "--bench", "z"]).args.unwrap(),
			["--workspace", "-p", "a", "--bench", "z"]
		);
		// With every member excluded, the side builds nothing, whatever `-p` names.
		assert!(
			select(&["--workspace", "--exclude", "a", "--exclude", "c", "-p", "b"])
				.args
				.is_none()
		);
		assert!(select(&["--all", "--exclude=a", "--exclude=c"]).args.is_none());
		let picked = select(&["--workspace", "-p", "b"]);
		assert_eq!(picked.args.unwrap(), ["--workspace"]);
		assert_eq!(picked.lacks, BTreeSet::from(["-p b".to_owned()]));
		// `--benches` and `--all-targets` still select every target beside one the side lacks.
		assert_eq!(select(&["--bench", "y", "--benches"]).args.unwrap(), ["--benches"]);
		assert_eq!(
			select(&["--all-targets", "--bench", "y"]).args.unwrap(),
			["--all-targets"]
		);
		assert!(select(&["--bench", "y", "--", "--benches"]).args.is_none());
		// Features split on whitespace as on commas.
		assert_eq!(
			select(&["-F", "a/g\nb/f", "-p", "a", "-p", "b"]).args.unwrap(),
			["--features", "a/g", "-p", "a"]
		);

		// With every package or every target gone, the side selects nothing rather than everything.
		assert!(select(&["-p", "b", "--features", "b/f"]).args.is_none());
		assert!(select(&["--bench", "y"]).args.is_none());
		// A feature stays only of a package Cargo builds or one of their dependencies, so not of
		// `c`, or of its dependency `b`, when only `a` builds.
		let picked = select(&["-p", "a", "-F", "dep/f,dep?/g,c/g,b/f"]);
		assert_eq!(picked.args.unwrap(), ["-p", "a", "--features", "dep/f,dep?/g"]);
		assert_eq!(
			picked.lacks,
			strings(&["feature b/f", "feature c/g"]).into_iter().collect()
		);
		// Without `-p` too.
		let picked = select(&["--workspace", "--features", "e/f,c/g,b/f"]);
		assert_eq!(picked.args.unwrap(), ["--workspace", "--features", "c/g,b/f"]);
		assert_eq!(picked.lacks, BTreeSet::from(["feature e/f".to_owned()]));
		// A side without the directory or manifest lacks every selector.
		let picked = super::select(
			&parse(&strings(&["-p", "a", "--bench", "x", "-F", "a/g,h"])).unwrap(),
			&Members::default(),
			&mut Fake::default(),
		)
		.unwrap();
		assert_eq!(
			picked.lacks,
			strings(&["-p a", "--bench x", "feature a/g", "feature h"])
				.into_iter()
				.collect()
		);
		// Under resolver 1, only a `package/feature` is refused.
		let legacy = Members {
			legacy: true,
			..members
		};
		let select = |args: &[&str]| super::select(&parse(&strings(args)).unwrap(), &legacy, &mut Fake::default());
		let err = select(&["-p", "a", "-F", "h,a/g"]).err().unwrap();
		assert!(err.contains("--features a/g"), "{err}");
		assert_eq!(
			select(&["-p", "a", "--bench", "x", "-F", "h"]).unwrap().args.unwrap(),
			["-p", "a", "--bench", "x", "--features", "h"]
		);
	}

	#[test]
	fn keeps_only_the_features_a_side_declares() {
		// The base calls a feature `noq` the head renamed `quic`, and only the head has `bench`
		// and the target that requires it.
		let base = Members {
			packages: BTreeMap::from([member("a", &[("x", &[])], &[("noq", &[])], &[])]),
			default: BTreeSet::from(["a".to_owned()]),
			legacy: false,
		};
		let head = Members {
			packages: BTreeMap::from([member(
				"a",
				&[("x", &[]), ("y", &["bench"])],
				&[("quic", &[]), ("bench", &[])],
				&[],
			)]),
			default: BTreeSet::from(["a".to_owned()]),
			legacy: false,
		};
		let select = |members: &Members, args: &[&str]| {
			super::select(&parse(&strings(args)).unwrap(), members, &mut Fake::bare(&["a"])).unwrap()
		};
		for (args, base_keeps, head_keeps) in [
			(&["-F", "a/noq,a/quic"][..], "a/noq", "a/quic"),
			(&["-p", "a", "-F", "noq,quic"], "noq", "quic"),
			(&["-F", "a?/noq,quic"], "a?/noq", "quic"),
		] {
			let before = select(&base, args);
			let after = select(&head, args);
			assert_eq!(before.args.as_ref().unwrap().last().unwrap(), base_keeps, "{args:?}");
			assert_eq!(after.args.as_ref().unwrap().last().unwrap(), head_keeps, "{args:?}");
			neither("HEAD", &before, &after).unwrap();
		}
		// A typo neither side declares fails the pair.
		let before = select(&base, &["-p", "a", "-F", "noq,quik"]);
		let after = select(&head, &["-p", "a", "-F", "quic,quik"]);
		let err = neither("HEAD", &before, &after).unwrap_err();
		assert_eq!(err, "neither HEAD nor the working tree has feature quik");

		// The head-only target pairs as added: the base lacks it and the feature, the head both.
		let args = ["-p", "a", "--bench", "y", "--features", "bench"];
		let before = select(&base, &args);
		assert!(before.args.is_none());
		assert_eq!(
			before.lacks,
			strings(&["--bench y", "feature bench"]).into_iter().collect()
		);
		assert_eq!(select(&head, &args).args.unwrap(), args);
		// Without the feature the head has the target but leaves it off, saying which it needs.
		let picked = select(&head, &["-p", "a", "--bench", "y", "--bench", "x"]);
		assert_eq!(picked.args.unwrap(), ["-p", "a", "--bench", "x"]);
		assert_eq!(picked.unmet["--bench y"], ["bench"]);
		// A later `--features` enables an earlier target too.
		assert_eq!(
			select(&head, &["--bench", "y", "-F", "a/bench"]).args.unwrap(),
			["--bench", "y", "--features", "a/bench"]
		);
	}

	#[test]
	fn enables_required_features_as_cargo_does() {
		// `default` enables `support`, which enables `bench`; `extra` is off by default and
		// enables the optional dependency `opt`'s feature `f` without turning `opt` on.
		let members = Members {
			packages: BTreeMap::from([member(
				"a",
				&[("x", &["bench"]), ("y", &["extra"]), ("z", &["opt", "opt/f"])],
				&[
					("default", &["support"]),
					("support", &["bench"]),
					("bench", &[]),
					("extra", &["opt?/f"]),
					("opt", &["dep:opt"]),
					("more", &["opt/f"]),
				],
				&[("opt", "opt")],
			)]),
			default: BTreeSet::from(["a".to_owned()]),
			legacy: false,
		};
		let select = |args: &[&str]| {
			super::select(&parse(&strings(args)).unwrap(), &members, &mut Fake::bare(&["a"]))
				.unwrap()
				.args
				.is_some()
		};
		assert!(select(&["--bench", "x"]));
		assert!(!select(&["--bench", "x", "--no-default-features"]));
		assert!(select(&["--bench", "x", "--no-default-features", "-F", "support"]));
		assert!(!select(&["--bench", "y"]));
		assert!(select(&["--bench", "y", "--all-features"]));
		assert!(select(&["--bench", "y", "--no-default-features", "--all-features"]));
		// `opt?/f` leaves `opt` off, where `opt/f` turns it on.
		assert!(!select(&["--bench", "z", "-F", "extra"]));
		assert!(select(&["--bench", "z", "-F", "more"]));
		assert!(select(&["--bench", "z", "-F", "extra,opt"]));
	}

	#[test]
	fn resolves_a_dependencys_feature_from_its_package() {
		let members = Members {
			packages: BTreeMap::from([member("a", &[], &[], &[("renamed", "dep"), ("two", "bad")])]),
			default: BTreeSet::from(["a".to_owned()]),
			legacy: false,
		};
		let select = |args: &[&str]| super::select(&parse(&strings(args)).unwrap(), &members, &mut Fake::default());
		// A renamed dependency goes by the name its manifest calls it.
		let picked = select(&["-F", "renamed/f,renamed/h,dep/f"]).unwrap();
		assert_eq!(picked.args.unwrap(), ["--features", "renamed/f"]);
		assert_eq!(
			picked.lacks,
			strings(&["feature renamed/h", "feature dep/f"]).into_iter().collect()
		);
		// A dependency Cargo cannot resolve fails rather than drops the feature.
		let err = select(&["-F", "two/f"]).err().unwrap();
		assert_eq!(err, "cannot resolve two");
	}

	#[test]
	fn asks_cargo_for_features_other_members_unify() {
		// `b`'s dev-dependency on `a` turns on `a`'s `fuzz`, which `a`'s target `x` requires, in
		// `a`'s one root row; `c`'s one row lacks it; and `d`'s rows disagree, as for a package a
		// build script also uses, whose host build `cargo tree` does not tell from its target build.
		let members = Members {
			packages: BTreeMap::from([
				member("a", &[("x", &["fuzz"])], &[("fuzz", &[])], &[]),
				member("b", &[], &[], &[]),
				member("c", &[("x", &["fuzz"])], &[("fuzz", &[])], &[]),
				member("d", &[("x", &["fuzz"])], &[("fuzz", &[])], &[]),
			]),
			default: BTreeSet::new(),
			legacy: false,
		};
		let rows = |rows: &[&[&str]]| -> BTreeSet<BTreeSet<String>> {
			rows.iter()
				.map(|row| row.iter().map(|f| (*f).to_owned()).collect())
				.collect()
		};
		let mut cargo = Fake {
			enabled: BTreeMap::from([
				("a".to_owned(), rows(&[&["fuzz"]])),
				("b".to_owned(), rows(&[&[]])),
				("c".to_owned(), rows(&[&[]])),
				("d".to_owned(), rows(&[&[], &["fuzz"]])),
			]),
			..Fake::default()
		};
		let mut select = |args: &[&str]| super::select(&parse(&strings(args)).unwrap(), &members, &mut cargo);
		// One row with the feature keeps the target.
		let picked = select(&["-p", "a", "-p", "b", "--bench", "x", "--target", "t", "--locked"]).unwrap();
		assert_eq!(
			picked.args.unwrap(),
			["-p", "a", "-p", "b", "--bench", "x", "--target", "t", "--locked"]
		);
		assert!(picked.lacks.is_empty() && picked.undecided.is_empty());
		// One row without it leaves the target out, naming the feature.
		let picked = select(&["-p", "c", "--bench", "x"]).unwrap();
		assert_eq!(picked.args, None);
		assert_eq!(picked.lacks, BTreeSet::from(["--bench x".to_owned()]));
		assert_eq!(picked.unmet["--bench x"], ["fuzz"]);
		// Rows that disagree leave it to Cargo: the target is kept, not lacked.
		let picked = select(&["-p", "d", "--bench", "x"]).unwrap();
		assert_eq!(picked.args.unwrap(), ["-p", "d", "--bench", "x"]);
		assert!(picked.lacks.is_empty());
		assert_eq!(picked.undecided, BTreeSet::from(["--bench x".to_owned()]));
		// Only some of the packages with the name building it fails, as Cargo would, but an
		// undecided one beside one off leaves it to Cargo.
		let err = select(&["-p", "a", "-p", "c", "--bench", "x"]).err().unwrap();
		assert_eq!(
			err,
			"--bench x names a target a builds and one c lacks the required features of: select one package with -p"
		);
		let picked = select(&["-p", "c", "-p", "d", "--bench", "x"]).unwrap();
		assert_eq!(picked.args.unwrap(), ["-p", "c", "-p", "d", "--bench", "x"]);
		assert_eq!(
			select(&["-p", "a", "-p", "c", "--bench", "x", "--benches"])
				.unwrap()
				.args
				.unwrap(),
			["-p", "a", "-p", "c", "--bench", "x", "--benches"]
		);
		let picked = select(&["-p", "c", "--bench", "x", "-F", "c/fuzz"]).unwrap();
		assert_eq!(
			picked.args.unwrap(),
			["-p", "c", "--bench", "x", "--features", "c/fuzz"]
		);
		// Cargo was asked only while the targets' own features left them off, of the side's selectors.
		assert_eq!(
			cargo.asked,
			[
				strings(&["-p", "a", "-p", "b", "--target", "t"]),
				strings(&["-p", "c"]),
				strings(&["-p", "d"]),
				strings(&["-p", "a", "-p", "c"]),
				strings(&["-p", "a", "-p", "c"]),
				strings(&["-p", "c", "-p", "d"]),
				strings(&["-p", "c", "-p", "d"]),
				strings(&["-p", "a", "-p", "c"]),
				strings(&["-p", "a", "-p", "c"]),
			]
		);
	}

	#[test]
	fn needs_one_row_with_every_required_feature() {
		let rows = |rows: &[&[&str]]| -> BTreeSet<BTreeSet<String>> {
			rows.iter()
				.map(|row| row.iter().map(|f| (*f).to_owned()).collect())
				.collect()
		};
		let verdict = |found: &[&[&str]], off: &[&str]| match unified(Some(&rows(found)), strings(off)) {
			Verdict::On => "on".to_owned(),
			Verdict::Off(off) => format!("off {}", off.join(",")),
			Verdict::Undecided => "undecided".to_owned(),
		};
		// One build with `a` and another with `b` has neither build with both.
		assert_eq!(verdict(&[&["a"], &["b"]], &["a", "b"]), "off a,b");
		assert_eq!(verdict(&[&["a", "b"], &["b"]], &["a", "b"]), "undecided");
		assert_eq!(verdict(&[&["a", "b"]], &["a", "b"]), "on");
		// The rows list no dependency's features, so a `dependency/feature` is Cargo's to decide.
		assert_eq!(verdict(&[&["a"]], &["a", "dep/f"]), "undecided");
		assert_eq!(verdict(&[&[]], &["a", "dep/f"]), "off a");
		assert!(matches!(unified(None, strings(&["a"])), Verdict::Undecided));
	}

	#[test]
	fn leaves_a_target_cargo_tree_roots_twice_to_cargo() {
		// `o`'s benchmark `w` requires `f`, which only `m`'s build script turns on, in `o`'s host
		// build, so `cargo tree` roots `o` twice with rows that disagree.
		let dir = std::env::temp_dir().join(format!("swole-compare-rows-{}", std::process::id()));
		crate::cargo::fixture(&dir);
		let members = crate::cargo::members(&dir, &[]).unwrap();
		let mut cargo = Side {
			dir: &dir,
			args: &[],
			dependencies: None,
			enabled: None,
		};
		let picked = select(
			&parse(&strings(&["-p", "o", "-p", "m", "--bench", "w"])).unwrap(),
			&members,
			&mut cargo,
		)
		.unwrap();
		assert_eq!(picked.args.unwrap(), ["-p", "o", "-p", "m", "--bench", "w"]);
		assert!(picked.lacks.is_empty());
		assert_eq!(picked.undecided, BTreeSet::from(["--bench w".to_owned()]));
		std::fs::remove_dir_all(&dir).unwrap();
	}
}
