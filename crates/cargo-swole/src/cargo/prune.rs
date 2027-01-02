//! Narrow Cargo's default benchmark build only when every query identifies a target.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use super::{Build, Members, key, members_from_metadata, reach, test_targets, workspace};
use crate::Benchmarks;
use serde_json::Value;

#[cfg(test)]
mod test;

/// Extra Cargo arguments for this checkout. An unknown file (including a benchmark
/// defined in a submodule) needs ordinary discovery, as does a non-file pattern.
pub(super) fn select(
	dir: &Path,
	root: &Path,
	how: &Build,
	raw_metadata: &Value,
	metadata: &mut Option<Members>,
) -> Result<Vec<String>, String> {
	let Some(wanted) = how.benchmarks else {
		return Ok(Vec::new());
	};
	let args = how.args;
	if args.iter().take_while(|arg| *arg != "--").any(|arg| {
		super::test_target_flag(arg)
			|| arg.starts_with("-p")
			|| matches!(
				arg.split('=').next(),
				Some("--package" | "--workspace" | "--all" | "--exclude")
			)
	}) {
		return Ok(Vec::new());
	}
	let (queries, exact) = match wanted {
		Benchmarks::Exact(names) => (names, true),
		Benchmarks::Filters(patterns) => (patterns, false),
	};
	let mut files = BTreeSet::new();
	for query in queries {
		let normalized = key(query);
		let Some((file, _)) = normalized.split_once("::").filter(|(file, _)| !file.is_empty()) else {
			return Ok(Vec::new());
		};
		files.insert(file.to_owned());
	}
	if files.is_empty() {
		return Ok(Vec::new());
	}
	let members = metadata.insert(members_from_metadata(dir, args, raw_metadata)?);
	let mut packages = BTreeSet::new();
	let mut benches = BTreeSet::new();
	for file in &files {
		let mut found = false;
		for package in &members.default {
			for (name, bench) in &members.packages[package].benches {
				if bench.source.as_ref().is_some_and(
					|source| {
						if exact { source == file } else { source.ends_with(file) }
					},
				) {
					found = true;
					packages.insert(package);
					benches.insert(name);
				}
			}
		}
		if !found {
			return Ok(Vec::new());
		}
	}
	if !exact && other_source(root, members, &files) != Some(false) {
		return Ok(Vec::new());
	}

	// An explicit feature can belong only to a package we would drop. Keep
	// Cargo's default roots in that case, even for a feature shared by name.
	let mut extra = Vec::new();
	if packages.len() < members.default.len()
		&& !args
			.iter()
			.any(|arg| arg.starts_with("-F") || arg == "--features" || arg.starts_with("--features="))
	{
		// The bare name can also identify a different version in the dependency graph.
		let narrow: Vec<_> = packages
			.iter()
			.map(|name| format!("--package={}", members.packages[*name].id))
			.collect();
		if same_features(dir, args, &narrow)? {
			extra = narrow;
		}
	}
	// Cargo applies each --bench to *all* selected packages defining that
	// name. It can force a bench=false target or fail on a disabled optional
	// target which --benches would quietly leave out.
	for package in &members.default {
		if !extra.is_empty() && !packages.contains(package) {
			continue;
		}
		let member = &members.packages[package];
		for (name, bench) in &member.benches {
			if benches.contains(name) && (!bench.required.is_empty() || member.disabled(name, "bench")?) {
				return Ok(extra);
			}
		}
	}
	extra.extend(benches.into_iter().map(|name| format!("--bench={name}")));
	Ok(extra)
}

/// A file suffix may identify both a target and a submodule of another
/// target. Cargo knows only the former. Check the benchmark directories
/// for other matching files, leaving discovery wide on an uncertain layout.
fn other_source(root: &Path, members: &Members, files: &BTreeSet<String>) -> Option<bool> {
	let mut targets = BTreeSet::new();
	let mut dirs = BTreeSet::new();
	for package in &members.default {
		let member = &members.packages[package];
		let benches = member.manifest.parent()?.join("benches");
		for bench in member.benches.values() {
			let source = bench.source.as_ref()?;
			let path = root.join(source);
			if !files.iter().any(|file| source.ends_with(file)) {
				if !path.starts_with(&benches) {
					return None;
				}
				dirs.insert(benches.clone());
			}
			targets.insert(path);
		}
	}
	while let Some(dir) = dirs.pop_first() {
		for entry in std::fs::read_dir(&dir).ok()? {
			let entry = entry.ok()?;
			let path = entry.path();
			let kind = entry.file_type().ok()?;
			if kind.is_symlink() {
				return None;
			}
			if kind.is_dir() {
				dirs.insert(path);
			} else if !targets.contains(&path) {
				let source = key(path.strip_prefix(root).ok()?.to_str()?);
				if files.iter().any(|file| source.ends_with(file)) {
					return Some(true);
				}
			}
		}
	}
	Some(false)
}

/// Compare the entire retained dependency closure, including build and dev
/// dependencies. Tree doesn't identify a row as the host or target build,
/// so we require all rows for a retained package ID to agree.
fn same_features(dir: &Path, args: &[String], narrow: &[String]) -> Result<bool, String> {
	let selectors = test_targets::selectors(args);
	let tree = |packages: &[String]| {
		let mut command = vec!["tree", "--prefix", "none", "--color", "never", "--format", "{p}\t{f}"];
		command.extend(reach(args));
		command.extend(selectors.iter().chain(packages).map(String::as_str));
		String::from_utf8(workspace(dir, args, &command)?)
			.map_err(|_| "cargo tree printed something not UTF-8".to_owned())
	};
	let full = tree(&[])?;
	let pruned = tree(narrow)?;
	Ok(agrees(&full, &pruned))
}

fn agrees(full: &str, pruned: &str) -> bool {
	let mut retained = BTreeMap::new();
	for line in pruned.lines().filter(|line| !line.is_empty()) {
		let Some((id, features)) = line.trim_end_matches(" (*)").rsplit_once('\t') else {
			return false;
		};
		if retained.insert(id, features).is_some_and(|other| other != features) {
			return false;
		}
	}
	let mut seen = BTreeSet::new();
	for line in full.lines().filter(|line| !line.is_empty()) {
		let Some((id, features)) = line.trim_end_matches(" (*)").rsplit_once('\t') else {
			return false;
		};
		if let Some(expected) = retained.get(id) {
			if features != *expected {
				return false;
			}
			seen.insert(id);
		}
	}
	!seen.is_empty() && seen.len() == retained.len()
}
