use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use serde_json::Value;

use super::{reach, workspace};

/// Adds benches without making Cargo link a library or binary whose manifest disabled tests.
pub(crate) fn default_test_targets(dir: &Path, args: &[String], metadata: &Value) -> Result<Vec<String>, String> {
	let mut targets = vec!["--tests".to_owned(), "--examples".to_owned()];
	let packages = metadata["packages"]
		.as_array()
		.ok_or("cargo metadata listed no packages")?;
	let mut guarded = BTreeSet::new();
	for package in packages {
		// Cargo metadata reports the normalized test bit, but does not expose the bench bit.
		if !package["targets"].as_array().is_some_and(|targets| {
			targets.iter().any(|target| {
				target["test"] == false
					&& !matches!(
						target["kind"][0].as_str(),
						Some("example" | "bench" | "test" | "custom-build")
					)
			})
		}) {
			continue;
		}
		let path = package["manifest_path"]
			.as_str()
			.ok_or("cargo metadata named no manifest")?;
		let table: toml::Table = std::fs::read_to_string(path)
			.map_err(|e| format!("cannot read {path}: {e}"))?
			.parse()
			.map_err(|e| format!("cannot parse {path}: {e}"))?;
		let opts_out = |value: &toml::Value| {
			value.get("test").and_then(toml::Value::as_bool) == Some(false)
				&& value.get("bench").and_then(toml::Value::as_bool) != Some(false)
		};
		if table.get("lib").is_some_and(opts_out)
			|| table
				.get("bin")
				.and_then(toml::Value::as_array)
				.is_some_and(|bins| bins.iter().any(opts_out))
		{
			guarded.insert(
				package["name"]
					.as_str()
					.ok_or("cargo metadata listed an unnamed package")?,
			);
		}
	}
	if guarded.is_empty() {
		targets.push("--benches".to_owned());
		return Ok(targets);
	}

	let selectors = selectors(args);
	let resolved = tree(dir, args, &selectors, "normal,build,dev")?;
	let roots = parse(&resolved)?;
	if guarded
		.iter()
		.all(|name| !roots.iter().any(|row| row.package.name == *name))
	{
		targets.push("--benches".to_owned());
		return Ok(targets);
	}

	// A selected member can appear again as a host dependency. Cutting the edges
	// into the host graph leaves its target rows without changing feature resolution.
	let mut ids = BTreeSet::new();
	let split = roots.iter().any(|row| !ids.insert(row.package.id));
	let normal = split
		.then(|| tree(dir, args, &selectors, "normal,dev,no-proc-macro"))
		.transpose()?;
	let normal = normal.as_deref().map(parse).transpose()?;
	let mut benches = BTreeMap::<&str, bool>::new();
	for package in packages {
		let path = package["manifest_path"]
			.as_str()
			.and_then(|path| Path::new(path).parent())
			.ok_or("cargo metadata listed no manifest directory")?;
		let selected = |row: &&Row<'_>| {
			Some(row.package.name) == package["name"].as_str()
				&& row.package.source.is_some_and(|source| Path::new(source) == path)
		};
		let rows: Vec<_> = roots.iter().filter(selected).collect();
		if rows.is_empty() {
			continue;
		}
		let target_rows: Vec<_> = match &normal {
			Some(normal) => normal.iter().filter(selected).collect(),
			None => rows.clone(),
		};
		let units = package["targets"]
			.as_array()
			.ok_or("cargo metadata listed a package without targets")?;
		for bench in units.iter().filter(|target| target["kind"][0] == "bench") {
			let name = bench["name"].as_str().ok_or("cargo metadata listed an unnamed bench")?;
			let mut ready = true;
			if let Some(required) = bench["required-features"].as_array() {
				for feature in required {
					let feature = feature
						.as_str()
						.ok_or("cargo metadata listed a feature that is no string")?;
					ready &= available(package, &target_rows, &rows, feature)?;
				}
			}
			*benches.entry(name).or_insert(true) &= ready;
		}
	}
	// An explicit target name must work for every selected package defining it.
	for (bench, ready) in benches {
		if ready {
			targets.extend(["--bench".to_owned(), bench.to_owned()]);
		}
	}
	Ok(targets)
}

/// Cargo tree accepts Cargo test's package and feature selectors, with `--all` spelled `--workspace`.
pub(super) fn selectors(args: &[String]) -> Vec<String> {
	let mut selectors = Vec::new();
	let mut rest = args.iter();
	while let Some(arg) = rest.next() {
		match arg.as_str() {
			"--" => break,
			"-p" | "--package" | "--exclude" | "-F" | "--features" | "--target" => {
				selectors.push(arg.clone());
				selectors.extend(rest.next().cloned());
			}
			"--all" => selectors.push("--workspace".to_owned()),
			"--workspace" | "--all-features" | "--no-default-features" => selectors.push(arg.clone()),
			_ if ["-p", "-F", "--package=", "--exclude=", "--features=", "--target="]
				.iter()
				.any(|prefix| arg.starts_with(prefix)) =>
			{
				selectors.push(arg.clone())
			}
			_ => {}
		}
	}
	selectors
}

fn tree(dir: &Path, args: &[String], selectors: &[String], kinds: &str) -> Result<String, String> {
	let mut command = vec![
		"tree",
		"--depth",
		"1",
		"--no-dedupe",
		"--charset",
		"ascii",
		"--color",
		"never",
		"--format",
		"{p}\t{f}",
		"--edges",
		kinds,
	];
	command.extend(reach(args));
	command.extend(selectors.iter().map(String::as_str));
	String::from_utf8(workspace(dir, args, &command)?).map_err(|_| "cargo tree printed something not UTF-8".to_owned())
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
	Normal,
	Build,
	Dev,
}

struct Package<'a> {
	id: &'a str,
	name: &'a str,
	version: &'a str,
	source: Option<&'a str>,
	proc_macro: bool,
	features: &'a str,
}

impl<'a> Package<'a> {
	fn parse(line: &'a str) -> Option<Self> {
		let (id, features) = line.rsplit_once('\t')?;
		let (name, description) = id.split_once(" v")?;
		let (version, qualifiers) = description.split_once(' ').unwrap_or((description, ""));
		let proc_macro = qualifiers.starts_with("(proc-macro)");
		let source = qualifiers
			.strip_prefix("(proc-macro)")
			.unwrap_or(qualifiers)
			.trim_start();
		Some(Self {
			id,
			name,
			version,
			proc_macro,
			features,
			source: source.strip_prefix('(').and_then(|source| source.strip_suffix(')')),
		})
	}

	fn has(&self, feature: &str) -> bool {
		self.features.split(',').any(|enabled| enabled == feature)
	}
}

struct Row<'a> {
	package: Package<'a>,
	deps: Vec<(Kind, Package<'a>)>,
}

/// Cargo prints root rows and direct edges, grouped by kind. Indented headings belong to children.
fn parse(output: &str) -> Result<Vec<Row<'_>>, String> {
	let mut rows: Vec<Row<'_>> = Vec::new();
	let mut kind = Kind::Normal;
	for line in output.lines() {
		match line {
			"" => continue,
			"[build-dependencies]" => kind = Kind::Build,
			"[dev-dependencies]" => kind = Kind::Dev,
			_ if line.ends_with("-dependencies]") && line.starts_with([' ', '|']) => continue,
			_ => {
				let child = line.strip_prefix("|-- ").or_else(|| line.strip_prefix("`-- "));
				let package = Package::parse(child.unwrap_or(line))
					.ok_or_else(|| format!("cannot read cargo tree row {line:?}"))?;
				if child.is_some() {
					let row = rows
						.last_mut()
						.ok_or("cargo tree printed a dependency before a package")?;
					row.deps.push((kind, package));
				} else {
					rows.push(Row {
						package,
						deps: Vec::new(),
					});
					kind = Kind::Normal;
				}
			}
		}
	}
	Ok(rows)
}

fn available(package: &Value, target: &[&Row<'_>], all: &[&Row<'_>], required: &str) -> Result<bool, String> {
	let Some((alias, feature)) = required.split_once('/') else {
		return Ok(target.iter().any(|row| row.package.has(required)));
	};
	let declared = package["dependencies"]
		.as_array()
		.ok_or("cargo metadata listed a package without dependencies")?;
	let normal = target
		.iter()
		.flat_map(|row| &row.deps)
		.filter(|(kind, dep)| *kind != Kind::Build && !dep.proc_macro);
	let host = all
		.iter()
		.filter(|row| {
			target
				.iter()
				.any(|target| target.package.features == row.package.features)
		})
		.flat_map(|row| &row.deps)
		.filter(|(kind, dep)| *kind == Kind::Build || dep.proc_macro);
	for (kind, dep) in normal.chain(host).filter(|(_, dep)| dep.has(feature)) {
		let version = semver::Version::parse(dep.version)
			.map_err(|e| format!("cargo tree listed an invalid version for {}: {e}", dep.name))?;
		let mut aliases = BTreeSet::new();
		for declaration in declared {
			let declared_kind = match declaration["kind"].as_str() {
				Some("build") => Kind::Build,
				Some("dev") => Kind::Dev,
				_ => Kind::Normal,
			};
			if *kind != declared_kind || declaration["name"].as_str() != Some(dep.name) {
				continue;
			}
			if let Some(path) = declaration["path"].as_str()
				&& dep.source.map(Path::new) != Some(Path::new(path))
			{
				continue;
			}
			let req = declaration["req"]
				.as_str()
				.ok_or("cargo metadata listed a dependency without a version requirement")?;
			let req = semver::VersionReq::parse(req).map_err(|e| {
				format!(
					"cargo metadata listed an invalid version requirement for {}: {e}",
					dep.name
				)
			})?;
			if declaration["path"].is_string() || req == semver::VersionReq::STAR || req.matches(&version) {
				aliases.insert(declaration["rename"].as_str().unwrap_or(dep.name));
			}
		}
		if aliases.contains(alias) {
			if aliases.len() != 1 {
				return Err(format!(
					"cargo tree cannot distinguish dependency aliases {aliases:?} for {}",
					dep.id
				));
			}
			return Ok(true);
		}
	}
	Ok(false)
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::cargo::{Scratch, toolchain_cargo, workspace_metadata};

	#[test]
	fn guarded_bench_selection_matches_cargo() {
		let dir = Scratch::create().unwrap();
		let write = |path: &str, text: &str| {
			let path = dir.0.join(path);
			std::fs::create_dir_all(path.parent().unwrap()).unwrap();
			std::fs::write(path, text).unwrap();
		};
		write(
			"Cargo.toml",
			r#"
[workspace]
members = ["app", "host-user", "support"]
default-members = ["app"]
resolver = "3"
"#,
		);
		write(
			"app/Cargo.toml",
			r#"
[package]
name = "app"
version = "0.1.0"
edition = "2024"

[lib]
test = false

[dependencies]
support-tools = { package = "support", path = "../support", default-features = false }

[features]
forward = ["support-tools/enabled"]

[[bench]]
name = "normal"
required-features = ["support-tools/enabled"]

[[bench]]
name = "host-leak"
required-features = ["support-tools/host-only"]
"#,
		);
		write(
			"host-user/Cargo.toml",
			r#"
[package]
name = "host-user"
version = "0.1.0"
edition = "2024"

[build-dependencies]
host-tools = { package = "support", path = "../support", features = ["host-only"] }

[[bench]]
name = "build"
required-features = ["host-tools/host-only"]
"#,
		);
		write("app/tests/integration.rs", "#[test] fn integration() {}");
		write("host-user/build.rs", "fn main() {}");
		write(
			"support/Cargo.toml",
			r#"
[package]
name = "support"
version = "0.1.0"
edition = "2024"

[features]
enabled = []
host-only = []

[[bench]]
name = "local"
required-features = ["enabled"]

[[bench]]
name = "local-host-leak"
required-features = ["host-only"]
"#,
		);
		for name in ["app", "host-user", "support"] {
			write(&format!("{name}/src/lib.rs"), "");
		}
		for (package, name) in [
			("app", "normal"),
			("app", "host-leak"),
			("host-user", "build"),
			("support", "local"),
			("support", "local-host-leak"),
		] {
			write(&format!("{package}/benches/{name}.rs"), "");
		}
		let cargo_benches = |args: &[String], flags: &[String]| {
			let out = toolchain_cargo()
				.args(["test", "--no-run", "--message-format=json", "--offline"])
				.args(flags)
				.args(args)
				.current_dir(&dir.0)
				.output()
				.unwrap();
			assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
			String::from_utf8(out.stdout)
				.unwrap()
				.lines()
				.map(|line| serde_json::from_str::<Value>(line).unwrap())
				.filter(|message| message["reason"] == "compiler-artifact" && message["target"]["kind"][0] == "bench")
				.map(|message| message["target"]["name"].as_str().unwrap().to_owned())
				.collect::<BTreeSet<_>>()
		};
		for (args, expected) in [
			(&[][..], &[][..]),
			(&["-p", "app@0.1.0", "-Fforward"][..], &["normal"][..]),
			(
				&["--manifest-path", "app/Cargo.toml", "--features=forward"][..],
				&["normal"][..],
			),
			(
				&["--all", "--features", "app/forward", "--target", "host-tuple"][..],
				&["build", "local", "normal"][..],
			),
			(
				&["--workspace", "--exclude=host-user", "--features", "app/forward"][..],
				&["local", "normal"][..],
			),
		] {
			let args: Vec<String> = args.iter().map(|arg| (*arg).to_owned()).collect();
			let mut offline = args.clone();
			offline.push("--offline".to_owned());
			let metadata = workspace_metadata(&dir.0, &offline).unwrap();
			let planned = default_test_targets(&dir.0, &offline, &metadata).unwrap();
			let expected = expected.iter().map(|name| (*name).to_owned()).collect::<BTreeSet<_>>();
			let cargo = cargo_benches(&args, &["--benches".to_owned()]);
			assert_eq!(cargo, expected, "Cargo on {args:?}");
			assert_eq!(cargo_benches(&args, &planned), cargo, "swole on {args:?}, {planned:?}");
		}
	}
}
