//! Which benchmarks the change since the Git base can affect, so a plain `quick` or `sim` builds
//! and runs only those, and which of them ran a changed file last time, to run first.
//!
//! The base resolves before anything else, and before any Cargo, so a branch with no usable base
//! fails in milliseconds rather than after a full-workspace build.

use std::collections::{BTreeMap, BTreeSet};
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::cargo::Members;
use crate::compare::{Arg, git, parse, select};
use crate::fingerprint::Fnv;
use crate::{Options, cache};

/// The variable `quest run` exports to a task: the merge base its change is checked against,
/// already a commit.
const QUEST_BASE: &str = "QUEST_BASE";

/// Where a run's changes are measured from.
#[derive(Debug)]
pub struct Base {
	/// What the user would call it, and where it came from: `origin/main (upstream)`.
	label: String,
	/// The commit the working tree is diffed against.
	sha: String,
}

impl Base {
	fn describe(&self) -> String {
		format!("{}, merge base {}", self.label, &self.sha[..12.min(self.sha.len())])
	}
}

/// The base of the run in `dir`: `since` when the caller names one, else what the merge queue
/// pinned in `QUEST_BASE`, else the merge base of `HEAD` and the branch's configured upstream.
fn base(dir: &Path, since: Option<&str>, pinned: Option<&str>) -> Result<Base, String> {
	let commit = |rev: &str| {
		git(dir, &["rev-parse", "--verify", "--quiet", &format!("{rev}^{{commit}}")])
			.map_err(|_| format!("{rev} is not a commit of this repository"))
	};
	if let Some(rev) = since {
		let sha = git(dir, &["merge-base", "HEAD", &commit(rev)?])?;
		return Ok(Base {
			label: format!("{rev} (--since)"),
			sha,
		});
	}
	if let Some(rev) = pinned {
		return Ok(Base {
			label: format!("{} ({QUEST_BASE})", &rev[..12.min(rev.len())]),
			sha: commit(rev).map_err(|err| format!("{QUEST_BASE}: {err}"))?,
		});
	}
	let (label, upstream) = upstream(dir)?;
	let sha = git(dir, &["merge-base", "HEAD", &upstream])
		.map_err(|_| format!("HEAD and its upstream {label} share no history: pass --since <rev>, or --all"))?;
	Ok(Base {
		label: format!("{label} (upstream)"),
		sha,
	})
}

/// How a run says to name a base, or to run everything, which every refusal ends with.
const WAYS: &str = "set the branch's upstream to the integration branch it will merge into, pass --since <rev>, \
                    or pass --all for the whole workspace";

/// The branch's configured upstream, as the name to show and the ref to diff against, refusing
/// one that is the branch's own pushed copy.
fn upstream(dir: &Path) -> Result<(String, String), String> {
	let config = |key: String| {
		git(dir, &["config", "--get", &key])
			.ok()
			.filter(|value| !value.is_empty())
	};
	let Ok(branch) = git(dir, &["symbolic-ref", "--quiet", "--short", "HEAD"]) else {
		return Err(format!("HEAD is detached, so it has no upstream: {WAYS}"));
	};
	let (Some(remote), Some(merge)) = (
		config(format!("branch.{branch}.remote")),
		config(format!("branch.{branch}.merge")),
	) else {
		return Err(format!("branch {branch} has no upstream: {WAYS}"));
	};
	let label = git(
		dir,
		&["rev-parse", "--abbrev-ref", "--symbolic-full-name", "@{upstream}"],
	)
	.map_err(|_| format!("branch {branch}'s upstream {remote}/{merge} does not exist here: {WAYS}"))?;
	// A remote of `.` is a local branch, the parent of a stack.
	let name = merge.strip_prefix("refs/heads/").unwrap_or(&merge);
	if remote != "." && name == branch {
		// The remote's default branch is the one integration branch a branch of its own name tracks.
		let default = git(
			dir,
			&["symbolic-ref", "--quiet", &format!("refs/remotes/{remote}/HEAD")],
		)
		.ok();
		if default.as_deref() != Some(&format!("refs/remotes/{remote}/{name}")) {
			return Err(format!(
				"branch {branch} tracks {label}, its own pushed copy, so every push would shrink the diff to what \
				 is unpushed and drop the commits before it: track the branch it merges into with \
				 `git branch --set-upstream-to=<remote>/<integration branch>` and push with \
				 `git config branch.{branch}.pushRemote {remote}` or `git push {remote} HEAD:refs/heads/{branch}`. \
				 Otherwise pass --since <rev>, or --all for the whole workspace (for a long-lived branch such as \
				 release)"
			));
		}
	}
	Ok((label.clone(), label))
}

/// The files under the repository at `top` that differ between `base` and the working tree,
/// untracked ones included, which a plain `git diff <base>` leaves out, as paths relative to `top`.
/// A renamed file counts as the one removed and the one added, so a package it left is changed too.
fn changed(top: &Path, base: &str) -> Result<BTreeSet<PathBuf>, String> {
	let mut paths = BTreeSet::new();
	for args in [
		&["diff", "--name-only", "-z", "--no-renames", base][..],
		&["ls-files", "--others", "--exclude-standard", "-z"][..],
	] {
		let out = Command::new("git")
			.args(["-c", "core.quotepath=off"])
			.args(args)
			.current_dir(top)
			.output()
			.map_err(|e| format!("cannot run git: {e}"))?;
		if !out.status.success() {
			return Err(format!(
				"git {} failed: {}",
				args.join(" "),
				String::from_utf8_lossy(&out.stderr).trim()
			));
		}
		use std::os::unix::ffi::OsStrExt;
		paths.extend(
			out.stdout
				.split(|&byte| byte == 0)
				.filter(|path| !path.is_empty())
				.map(|path| PathBuf::from(std::ffi::OsStr::from_bytes(path))),
		);
	}
	Ok(paths)
}

/// What a change reaches.
#[derive(Debug, PartialEq)]
enum Affected {
	/// Every benchmark, for want of proof that the change is confined, and why.
	All(String),
	/// The workspace members whose benchmarks the change can move, and no others.
	Packages(BTreeSet<String>),
}

/// Files no build reads unless a prior build's dep-info says so, since they hold tooling, not
/// code: everything under a dot directory at the repository's top, such as `.github/` or
/// `.config/nextest.toml` (a Cargo config, `.cargo/config.toml`, is taken first), its quests, and
/// the documents and licenses at its top. A Markdown file outside every package is inert too.
fn inert(path: &Path) -> bool {
	let mut parts = path.components();
	let first = parts
		.next()
		.and_then(|part| part.as_os_str().to_str())
		.unwrap_or_default();
	if parts.next().is_none() {
		return first.starts_with('.') || first.starts_with("LICENSE") || first.ends_with(".md");
	}
	first.starts_with('.') || first == "quest"
}

/// The workspace members whose benchmarks the `changed` files, relative to the repository at
/// `top`, can move: those a file lies under or an earlier build of `includes` read it into, and
/// everything that depends on them. Whatever a change might reach that no package confines, such
/// as the root manifest, the lockfile, a build script, or a file no package owns, reaches all.
fn affected(
	members: &Members,
	top: &Path,
	changed: &BTreeSet<PathBuf>,
	includes: &BTreeMap<PathBuf, BTreeSet<String>>,
) -> Affected {
	let mut hit = BTreeSet::new();
	for path in changed {
		let file = top.join(path);
		let name = file.file_name().and_then(|name| name.to_str()).unwrap_or_default();
		let all = |why: String| Affected::All(format!("{} {why}", path.display()));
		if file == members.root.join("Cargo.toml") {
			return all("is the workspace's root manifest".to_owned());
		}
		let config = ["config", "config.toml"].contains(&name)
			&& file
				.parent()
				.and_then(Path::file_name)
				.is_some_and(|dir| dir == ".cargo");
		if ["Cargo.lock", "rust-toolchain", "rust-toolchain.toml"].contains(&name) || config {
			return all("configures every build".to_owned());
		}
		if let Some((package, _)) = members
			.packages
			.iter()
			.find(|(_, package)| package.build_script.as_ref() == Some(&file))
		{
			return all(format!("is {package}'s build script, which may read any file"));
		}
		if let Some((package, _)) = members
			.packages
			.iter()
			.find(|(_, package)| package.proc_macro && file.starts_with(&package.dir))
		{
			return all(format!(
				"is in {package}, a procedural macro, which runs in other builds"
			));
		}
		let included = includes.get(&file);
		hit.extend(included.into_iter().flatten().cloned());
		// The deepest package whose directory holds it.
		let owner = members
			.packages
			.iter()
			.filter(|(_, package)| file.starts_with(&package.dir))
			.max_by_key(|(_, package)| package.dir.components().count());
		match owner {
			_ if inert(path) => {}
			Some((package, _)) => {
				hit.insert(package.clone());
			}
			None if included.is_some() || file.extension().is_some_and(|extension| extension == "md") => {}
			None => return all("is outside every package, and no earlier build is known to read it".to_owned()),
		}
	}
	// Whatever depends on a package, through any chain, builds on it.
	let mut reverse: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
	for (name, package) in &members.packages {
		for used in &package.uses {
			reverse.entry(used).or_default().push(name);
		}
	}
	let mut todo: Vec<String> = hit.iter().cloned().collect();
	while let Some(name) = todo.pop() {
		for user in reverse.get(name.as_str()).into_iter().flatten() {
			if hit.insert((*user).to_owned()) {
				todo.push((*user).to_owned());
			}
		}
	}
	Affected::Packages(hit)
}

/// The files each package's earlier builds read, by path, from the dep-info files Cargo leaves
/// under the target directory, which list every `include_str!`, `#[path]` and module file
/// rustc read: what lets a file outside a package, or in another one, select the package without
/// a blind full run. A package never built has none, so only where its files lie selects it.
fn includes(members: &Members) -> BTreeMap<PathBuf, BTreeSet<String>> {
	let mut found: BTreeMap<PathBuf, BTreeSet<String>> = BTreeMap::new();
	let mut deps = Vec::new();
	// `target/<profile>/deps`, and `target/<triple>/<profile>/deps` when cross-compiled.
	for first in std::fs::read_dir(&members.target).into_iter().flatten().flatten() {
		deps.push(first.path().join("deps"));
		for second in std::fs::read_dir(first.path()).into_iter().flatten().flatten() {
			deps.push(second.path().join("deps"));
		}
	}
	for dir in deps {
		for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
			let path = entry.path();
			if path.extension().is_none_or(|extension| extension != "d") {
				continue;
			}
			let Ok(file) = std::fs::File::open(&path) else {
				continue;
			};
			let mut line = String::new();
			if BufReader::new(file).read_line(&mut line).is_err() {
				continue;
			}
			let inputs: Vec<PathBuf> = dependencies(&line)
				.into_iter()
				.map(|input| members.root.join(input))
				.collect();
			// The package the unit built: the one its root source file, the first input, lies in.
			let Some((owner, _)) = inputs.first().and_then(|root| {
				members
					.packages
					.iter()
					.find(|(_, package)| root.starts_with(&package.dir))
			}) else {
				continue;
			};
			for input in inputs {
				if input.starts_with(&members.root) {
					found.entry(input).or_default().insert(owner.clone());
				}
			}
		}
	}
	found
}

/// The inputs a Makefile-style dep-info line lists after its target, `a b\ c`.
fn dependencies(line: &str) -> Vec<String> {
	let Some((_, inputs)) = line.trim_end().split_once(": ") else {
		return Vec::new();
	};
	let mut out = Vec::new();
	let mut word = String::new();
	let mut chars = inputs.chars().peekable();
	while let Some(c) = chars.next() {
		match c {
			'\\' if chars.peek() == Some(&' ') => {
				word.push(' ');
				chars.next();
			}
			' ' => out.extend((!word.is_empty()).then(|| std::mem::take(&mut word))),
			c => word.push(c),
		}
	}
	out.extend((!word.is_empty()).then_some(word));
	out
}

/// The packages the Cargo `args` build, by name, as Cargo reads them: every member but those
/// excluded under `--workspace`, which overrides `-p`, else those `-p` names, else the default ones.
fn built(args: &[Arg], members: &Members) -> BTreeSet<String> {
	let mut dashes = false;
	let (mut whole, mut named, mut excluded) = (false, BTreeSet::new(), BTreeSet::new());
	for arg in args {
		match arg {
			Arg::Other(arg) if arg == "--" => dashes = true,
			Arg::Other(arg) if !dashes && ["--workspace", "--all"].contains(&arg.as_str()) => whole = true,
			Arg::Package(name) => {
				named.insert(name.clone());
			}
			Arg::Exclude(name) => {
				excluded.insert(name.clone());
			}
			_ => {}
		}
	}
	if whole {
		members
			.packages
			.keys()
			.filter(|name| !excluded.contains(*name))
			.cloned()
			.collect()
	} else if !named.is_empty() {
		named
			.into_iter()
			.filter(|name| members.packages.contains_key(name))
			.collect()
	} else {
		members.default.clone()
	}
}

/// The Cargo `args` with the package selection replaced by `-p` each of `packages`.
fn scoped(args: &[Arg], packages: &BTreeSet<String>) -> Vec<String> {
	let mut out: Vec<String> = packages
		.iter()
		.flat_map(|name| ["-p".to_owned(), name.clone()])
		.collect();
	let mut dashes = false;
	for arg in args {
		match arg {
			Arg::Package(_) | Arg::Exclude(_) => {}
			Arg::Other(arg) if !dashes && ["--workspace", "--all"].contains(&arg.as_str()) => {}
			Arg::Other(arg) => {
				dashes |= arg == "--";
				out.push(arg.clone());
			}
			Arg::Bench(name) => out.extend(["--bench".to_owned(), name.clone()]),
			Arg::Features(list) if !list.is_empty() => out.extend(["--features".to_owned(), list.join(",")]),
			Arg::Features(_) => {}
		}
	}
	out
}

/// What the files changed since the base can affect, when a run keeps to them.
#[derive(Clone)]
pub struct Changed {
	/// The Git directory the repository's worktrees share, which its footprints are kept by.
	common: PathBuf,
	/// The changed files, relative to the repository's top directory.
	paths: BTreeSet<PathBuf>,
}

/// Narrows the Cargo args of a plain `quick` or `sim` to the packages the change since its Git base
/// can affect, saying the base and the scope on stderr before anything builds, and records the
/// change in `options` for footprint ordering. Returns whether anything is left to measure.
pub(crate) fn apply(options: &mut Options) -> Result<bool, String> {
	if options.all {
		eprintln!("swole: scope: the whole workspace (--all)");
		return Ok(true);
	}
	// A named benchmark or program is asked for as it is, wherever it lies.
	if options.benchmarks.is_some() || !options.programs.is_empty() {
		return Ok(true);
	}
	let dir = Path::new(".");
	let pinned = std::env::var(QUEST_BASE).ok().filter(|rev| !rev.is_empty());
	let top = git(dir, &["rev-parse", "--show-toplevel"]).map_err(|_| {
		"this is not a Git repository, so it has no base to diff: pass --all for the whole workspace".to_owned()
	})?;
	let top = Path::new(&top)
		.canonicalize()
		.map_err(|e| format!("cannot resolve {top}: {e}"))?;
	let base = base(dir, options.since.as_deref(), pinned.as_deref())?;
	eprintln!("swole: base: {}", base.describe());
	let paths = changed(&top, &base.sha)?;
	if paths.is_empty() {
		eprintln!("swole: scope: the whole suite, since nothing differs from the base");
		return Ok(true);
	}
	let members = crate::cargo::members(dir, &options.cargo)?;
	let args = parse(&options.cargo)?;
	let built = built(&args, &members);
	// Only a package with a benchmark target builds one.
	let with: BTreeSet<&String> = built
		.iter()
		.filter(|name| members.benches.get(*name).is_some_and(|targets| !targets.is_empty()))
		.collect();
	let targets = |names: &mut dyn Iterator<Item = &String>| -> usize {
		names
			.map(|name| members.benches.get(name).map_or(0, BTreeSet::len))
			.sum()
	};
	let legacy_features = members.legacy
		&& args
			.iter()
			.any(|arg| matches!(arg, Arg::Features(list) if !list.is_empty()));
	let affected = if legacy_features {
		Affected::All("--features under Cargo's resolver 1 apply to the current package too".to_owned())
	} else {
		affected(&members, &top, &paths, &includes(&members))
	};
	options.changed = Some(Changed {
		common: common(dir)?,
		paths: paths.clone(),
	});
	match affected {
		Affected::All(why) => {
			eprintln!("swole: scope: the whole suite: {why}");
			Ok(true)
		}
		Affected::Packages(hit) => {
			let chosen: BTreeSet<String> = with
				.iter()
				.filter(|name| hit.contains(**name))
				.map(|name| (*name).clone())
				.collect();
			let (picked, total) = (targets(&mut chosen.iter()), targets(&mut with.iter().copied()));
			eprintln!(
				"swole: scope: {} of {} benchmark target{} in {} of {} package{} reach a change in {} changed file{}; \
				 {} skipped by the package graph{}",
				picked,
				total,
				if total == 1 { "" } else { "s" },
				chosen.len(),
				with.len(),
				if with.len() == 1 { "" } else { "s" },
				paths.len(),
				if paths.len() == 1 { "" } else { "s" },
				total - picked,
				if chosen.is_empty() {
					String::new()
				} else {
					format!(": {}", chosen.iter().map(String::as_str).collect::<Vec<_>>().join(", "))
				},
			);
			if chosen.is_empty() {
				return Ok(nothing(options));
			}
			// A `--bench` or `--features pkg/f` the chosen packages lack builds without it, and a
			// selection left with nothing measures nothing, as a compare's side does.
			let selection = select(&parse(&scoped(&args, &chosen))?, &members)?;
			for lacked in &selection.lacks {
				eprintln!("swole: scope: the packages chosen have no {lacked}, so build without it");
			}
			let Some(cargo) = selection.args else {
				return Ok(nothing(options));
			};
			options.cargo = cargo;
			Ok(true)
		}
	}
}

/// Whether a change that reaches no benchmark leaves anything to measure. A task that declares a
/// `metrics.json` fails without one, and none is valid with no benchmark in it, so a run asked for
/// a file measures the whole suite instead.
fn nothing(options: &Options) -> bool {
	let file = options.out.is_some() || options.report.is_some();
	if file {
		eprintln!(
			"swole: scope: no benchmark is affected, but --out and --report need a benchmark: measuring them all"
		);
	}
	file
}

/// Where the benchmarks' footprints of the repository whose Git directory is `common` are kept: one
/// for every worktree of a clone, since a footprint names files by their path from the top.
fn footprints(common: &Path) -> Result<PathBuf, String> {
	let mut repository = Fnv::default();
	repository.write(&common.to_string_lossy());
	let dir = cache()?.join("footprints").join(format!("{:016x}", repository.0));
	std::fs::create_dir_all(&dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
	Ok(dir)
}

/// The file a benchmark's footprint is kept in, under `dir`.
fn footprint(dir: &Path, name: &str) -> PathBuf {
	let mut hash = Fnv::default();
	hash.write(name);
	dir.join(format!("{:016x}", hash.0))
}

/// Records each benchmark's footprint, the files of the repository holding `dir` it executed, as it
/// last ran, replacing the one before. `files` are the paths a profile names.
pub(crate) fn record<'a>(
	dir: &Path,
	footprints: impl Iterator<Item = (&'a str, &'a BTreeSet<String>)>,
) -> Result<(), String> {
	// Outside a repository nothing changes by Git, so there is no order to record.
	let (Ok(top), Ok(common)) = (top(dir), common(dir)) else {
		return Ok(());
	};
	let store = self::footprints(&common)?;
	for (name, files) in footprints {
		save(&store, &top, name, files)?;
	}
	Ok(())
}

/// Keeps `name`'s `files` under `top` in `store`.
fn save(store: &Path, top: &Path, name: &str, files: &BTreeSet<String>) -> Result<(), String> {
	let relative: Vec<&str> = files
		.iter()
		.filter_map(|file| Path::new(file).strip_prefix(top).ok()?.to_str())
		.collect();
	// Beside the name, so a hash collision never reads as another benchmark's.
	let text = format!("{name}\n{}\n", relative.join("\n"));
	std::fs::write(footprint(store, name), text).map_err(|e| format!("cannot record {name}'s footprint: {e}"))
}

/// The Git directory the worktrees of the repository holding `dir` share, canonical.
fn common(dir: &Path) -> Result<PathBuf, String> {
	let common = git(dir, &["rev-parse", "--git-common-dir"])?;
	dir.join(&common)
		.canonicalize()
		.map_err(|e| format!("cannot resolve {common}: {e}"))
}

/// The top directory of the repository holding `dir`, canonical.
fn top(dir: &Path) -> Result<PathBuf, String> {
	let top = git(dir, &["rev-parse", "--show-toplevel"])?;
	Path::new(&top)
		.canonicalize()
		.map_err(|e| format!("cannot resolve {top}: {e}"))
}

impl Changed {
	/// Whether the benchmark `name` executed a changed file the last time it ran under `sim`.
	pub(crate) fn ran(&self, store: &Path, name: &str) -> bool {
		let Ok(text) = std::fs::read_to_string(footprint(store, name)) else {
			return false;
		};
		let mut lines = text.lines();
		lines.next() == Some(name) && lines.any(|file| self.paths.contains(Path::new(file)))
	}

	/// Where the footprints of this change's repository are.
	pub(crate) fn store(&self) -> Result<PathBuf, String> {
		footprints(&self.common)
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	fn run(dir: &Path, args: &[&str]) -> String {
		let out = Command::new("git")
			.args([
				"-c",
				"user.name=t",
				"-c",
				"user.email=t@t",
				"-c",
				"commit.gpgsign=false",
			])
			.args(args)
			.current_dir(dir)
			.output()
			.unwrap();
		assert!(
			out.status.success(),
			"git {args:?}: {}",
			String::from_utf8_lossy(&out.stderr)
		);
		String::from_utf8(out.stdout).unwrap().trim().to_owned()
	}

	/// A remote and a clone of it on `main`, with a commit there.
	fn clone(name: &str) -> (PathBuf, PathBuf) {
		let root = std::env::temp_dir().join(format!("swole-{}-{name}", std::process::id()));
		let _ = std::fs::remove_dir_all(&root);
		std::fs::create_dir_all(&root).unwrap();
		let remote = root.join("remote");
		std::fs::create_dir(&remote).unwrap();
		run(&remote, &["init", "--bare", "--initial-branch=main"]);
		let work = root.join("work");
		run(&root, &["clone", "-q", "remote", "work"]);
		std::fs::write(work.join("a.txt"), "a").unwrap();
		run(&work, &["add", "."]);
		run(&work, &["commit", "-qm", "a"]);
		run(&work, &["push", "-q", "-u", "origin", "HEAD:main"]);
		run(&work, &["remote", "set-head", "origin", "main"]);
		(root, work)
	}

	#[test]
	fn the_default_branch_may_track_its_own_remote_copy() {
		let (_, work) = clone("scope-default");
		let base = base(&work, None, None).unwrap();
		assert_eq!(base.label, "origin/main (upstream)");
		assert_eq!(base.sha, run(&work, &["rev-parse", "HEAD"]));
	}

	#[test]
	fn a_feature_branch_may_not_track_its_own_pushed_copy() {
		let (_, work) = clone("scope-same-name");
		run(&work, &["switch", "-qc", "feature"]);
		run(&work, &["push", "-q", "-u", "origin", "feature"]);
		let err = base(&work, None, None).unwrap_err();
		assert!(
			err.contains("its own pushed copy") && err.contains("pushRemote"),
			"{err}"
		);
		// What a user does instead: track the integration branch, push elsewhere.
		run(&work, &["branch", "-q", "--set-upstream-to=origin/main"]);
		run(&work, &["config", "branch.feature.pushRemote", "origin"]);
		assert_eq!(base(&work, None, None).unwrap().label, "origin/main (upstream)");
	}

	#[test]
	fn a_stack_tracks_its_parent_branch_and_diffs_against_where_it_forked() {
		let (_, work) = clone("scope-stack");
		run(&work, &["switch", "-qc", "parent"]);
		std::fs::write(work.join("p.txt"), "p").unwrap();
		run(&work, &["add", "."]);
		run(&work, &["commit", "-qm", "p"]);
		let parent = run(&work, &["rev-parse", "HEAD"]);
		run(&work, &["switch", "-qc", "child", "--track", "parent"]);
		std::fs::write(work.join("c.txt"), "c").unwrap();
		run(&work, &["add", "."]);
		run(&work, &["commit", "-qm", "c"]);
		let base = base(&work, None, None).unwrap();
		assert_eq!(base.label, "parent (upstream)");
		assert_eq!(base.sha, parent);
		assert_eq!(
			changed(&work.canonicalize().unwrap(), &base.sha).unwrap(),
			BTreeSet::from([PathBuf::from("c.txt")])
		);
	}

	#[test]
	fn an_unresolved_upstream_names_how_to_set_one() {
		let (_, work) = clone("scope-none");
		run(&work, &["switch", "-qc", "local"]);
		let err = base(&work, None, None).unwrap_err();
		assert!(err.contains("has no upstream") && err.contains("--all"), "{err}");
		run(&work, &["switch", "-q", "--detach"]);
		assert!(base(&work, None, None).unwrap_err().contains("detached"));
	}

	#[test]
	fn an_explicit_base_wins_and_a_pinned_one_is_taken_as_given() {
		let (_, work) = clone("scope-explicit");
		run(&work, &["switch", "-qc", "feature"]);
		std::fs::write(work.join("b.txt"), "b").unwrap();
		run(&work, &["add", "."]);
		run(&work, &["commit", "-qm", "b"]);
		let first = run(&work, &["rev-parse", "HEAD~1"]);
		// Neither needs an upstream.
		let since = base(&work, Some("main"), Some("nonsense")).unwrap();
		assert_eq!(
			(since.label.as_str(), since.sha.as_str()),
			("main (--since)", first.as_str())
		);
		let pinned = base(&work, None, Some(&first)).unwrap();
		assert_eq!(pinned.sha, first);
		assert!(base(&work, Some("nope"), None).unwrap_err().contains("not a commit"));
		assert!(base(&work, None, Some("nope")).unwrap_err().contains(QUEST_BASE));
	}

	#[test]
	fn changes_include_untracked_staged_deleted_and_renamed_files() {
		let (_, work) = clone("scope-changed");
		std::fs::create_dir(work.join("d")).unwrap();
		std::fs::write(work.join("d/old.txt"), "x").unwrap();
		run(&work, &["add", "."]);
		run(&work, &["commit", "-qm", "d"]);
		let base = run(&work, &["rev-parse", "HEAD"]);
		run(&work, &["mv", "d/old.txt", "new.txt"]);
		std::fs::remove_file(work.join("a.txt")).unwrap();
		std::fs::write(work.join("untracked.rs"), "").unwrap();
		std::fs::write(work.join(".gitignore"), "ignored\n").unwrap();
		std::fs::write(work.join("ignored"), "").unwrap();
		let paths = changed(&work.canonicalize().unwrap(), &base).unwrap();
		let paths: Vec<_> = paths.iter().map(|path| path.to_str().unwrap()).collect();
		assert_eq!(paths, [".gitignore", "a.txt", "d/old.txt", "new.txt", "untracked.rs"]);
	}

	fn members() -> Members {
		let package = |dir: &str, uses: &[&str]| crate::cargo::Package {
			dir: PathBuf::from("/w").join(dir),
			uses: uses.iter().map(|name| (*name).to_owned()).collect(),
			..Default::default()
		};
		let mut members = Members {
			root: PathBuf::from("/w"),
			..Default::default()
		};
		members.packages = BTreeMap::from([
			("shared".to_owned(), package("shared", &[])),
			("one".to_owned(), package("crates/one", &["shared"])),
			("two".to_owned(), package("crates/two", &["shared"])),
			("solo".to_owned(), package("crates/solo", &[])),
			("top".to_owned(), package("crates/one/nested", &[])),
		]);
		members.packages.get_mut("shared").unwrap().build_script = Some(PathBuf::from("/w/shared/build.rs"));
		members
	}

	fn hit(paths: &[&str], includes: &BTreeMap<PathBuf, BTreeSet<String>>) -> Affected {
		let changed = paths.iter().map(PathBuf::from).collect();
		affected(&members(), Path::new("/w"), &changed, includes)
	}

	fn packages(names: &[&str]) -> Affected {
		Affected::Packages(names.iter().map(|name| (*name).to_owned()).collect())
	}

	#[test]
	fn a_file_selects_its_deepest_package_and_what_depends_on_it() {
		let none = BTreeMap::new();
		assert_eq!(hit(&["crates/solo/src/lib.rs"], &none), packages(&["solo"]));
		assert_eq!(hit(&["crates/one/nested/a.rs"], &none), packages(&["top"]));
		assert_eq!(hit(&["crates/one/a.rs"], &none), packages(&["one"]));
		assert_eq!(hit(&["shared/src/lib.rs"], &none), packages(&["one", "shared", "two"]));
		// A package it left is changed as well as the one it entered.
		assert_eq!(
			hit(&["crates/solo/a.rs", "crates/two/a.rs"], &none),
			packages(&["solo", "two"])
		);
	}

	#[test]
	fn a_file_no_package_confines_reaches_everything() {
		let none = BTreeMap::new();
		for path in [
			"Cargo.toml",
			"Cargo.lock",
			"rust-toolchain.toml",
			".cargo/config.toml",
			"fixtures/x.json",
			"shared/build.rs",
			"solo/.cargo/config.toml",
		] {
			assert!(matches!(hit(&[path], &none), Affected::All(_)), "{path}");
		}
		// A document, or the repository's automation, reaches none.
		assert_eq!(
			hit(&["README.md", "quest/m0/a.md", ".github/ci.yml"], &none),
			packages(&[])
		);
		// A member's own manifest is its own.
		assert_eq!(hit(&["crates/solo/Cargo.toml"], &none), packages(&["solo"]));
	}

	#[test]
	fn a_file_an_earlier_build_read_selects_the_package_that_read_it() {
		let includes = BTreeMap::from([
			(PathBuf::from("/w/fixtures/x.json"), BTreeSet::from(["solo".to_owned()])),
			(PathBuf::from("/w/README.md"), BTreeSet::from(["two".to_owned()])),
			(PathBuf::from("/w/crates/solo/a.rs"), BTreeSet::from(["one".to_owned()])),
		]);
		assert_eq!(hit(&["fixtures/x.json"], &includes), packages(&["solo"]));
		assert_eq!(hit(&["README.md"], &includes), packages(&["two"]));
		// Both the package it lies in and the one that included it.
		assert_eq!(hit(&["crates/solo/a.rs"], &includes), packages(&["one", "solo"]));
	}

	#[test]
	fn a_procedural_macro_reaches_everything() {
		let mut members = members();
		members.packages.get_mut("solo").unwrap().proc_macro = true;
		let changed = BTreeSet::from([PathBuf::from("crates/solo/src/lib.rs")]);
		let all = affected(&members, Path::new("/w"), &changed, &BTreeMap::new());
		assert!(matches!(all, Affected::All(why) if why.contains("procedural macro")));
	}

	#[test]
	fn a_benchmark_ran_a_changed_file_when_its_last_footprint_names_it() {
		let store = std::env::temp_dir().join(format!("swole-footprints-{}", std::process::id()));
		std::fs::create_dir_all(&store).unwrap();
		let files = |names: &[&str]| names.iter().map(|name| (*name).to_owned()).collect::<BTreeSet<_>>();
		let top = Path::new("/w");
		// A file outside the repository is not kept.
		save(
			&store,
			top,
			"a",
			&files(&["/w/crates/one/src/lib.rs", "/rustc/x/core/src/lib.rs"]),
		)
		.unwrap();
		save(&store, top, "b", &files(&["/w/crates/two/src/lib.rs"])).unwrap();
		let changed = Changed {
			common: store.clone(),
			paths: BTreeSet::from([PathBuf::from("crates/one/src/lib.rs")]),
		};
		assert!(changed.ran(&store, "a"));
		assert!(!changed.ran(&store, "b"));
		assert!(!changed.ran(&store, "never ran"));
		assert!(
			!std::fs::read_to_string(footprint(&store, "a"))
				.unwrap()
				.contains("rustc")
		);
		std::fs::remove_dir_all(&store).unwrap();
	}

	#[test]
	fn reads_a_dep_info_line() {
		assert_eq!(
			dependencies("/t/x.d: a/b.rs c\\ d.rs Cargo.toml\n"),
			["a/b.rs", "c d.rs", "Cargo.toml"]
		);
		assert!(dependencies("no rule\n").is_empty());
	}

	fn args(args: &[&str]) -> Vec<Arg> {
		parse(&args.iter().map(|arg| (*arg).to_owned()).collect::<Vec<_>>()).unwrap()
	}

	#[test]
	fn the_selection_keeps_to_what_the_cargo_args_build() {
		let mut members = members();
		members.default = BTreeSet::from(["one".to_owned(), "solo".to_owned()]);
		let names = |args: &[Arg]| built(args, &members).into_iter().collect::<Vec<_>>();
		assert_eq!(names(&args(&[])), ["one", "solo"]);
		assert_eq!(names(&args(&["-p", "two", "-p", "nope"])), ["two"]);
		assert_eq!(
			names(&args(&["--workspace", "--exclude", "top"])),
			["one", "shared", "solo", "two"]
		);
		let chosen = BTreeSet::from(["two".to_owned()]);
		assert_eq!(
			scoped(
				&args(&[
					"--workspace",
					"-p",
					"one",
					"--bench",
					"b",
					"--features",
					"x,y",
					"--",
					"--all"
				]),
				&chosen
			),
			["-p", "two", "--bench", "b", "--features", "x,y", "--", "--all"]
		);
	}
}
