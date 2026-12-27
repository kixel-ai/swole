//! Cargo's flags on swole's own command line, which `sim`, `bench`, `inspect`, and `list` read alike.

use std::slice::Iter;

#[cfg(test)]
mod test;

/// The flags of Cargo's that swole takes before `--`, each with a value.
const VALUED: &[&str] = &["-p", "--package", "--bench", "--features", "--manifest-path"];

/// Those that take none.
const BARE: &[&str] = &["--all-features", "--no-default-features"];

/// Every other stable flag of `cargo bench`, and whether it takes a value, which goes after `--`.
const AFTER: &[(&str, bool)] = &[
	("--all", false),
	("--all-targets", false),
	("--benches", false),
	("--bin", true),
	("--bins", false),
	("--color", true),
	("--config", true),
	("--example", true),
	("--examples", false),
	("--exclude", true),
	("-F", true),
	("--frozen", false),
	("--ignore-rust-version", false),
	("-j", true),
	("--jobs", true),
	("--lib", false),
	("--locked", false),
	("--no-fail-fast", false),
	("--offline", false),
	("--profile", true),
	("-q", false),
	("--quiet", false),
	("--target", true),
	("--target-dir", true),
	("--test", true),
	("--tests", false),
	("--timings", false),
	("-v", false),
	("--verbose", false),
	("--workspace", false),
	("-Z", true),
];

/// `arg` as one of `flags` and the value attached to it, as in `--out=a.json`, or alone.
pub(crate) fn attached<'a>(flags: &[&str], arg: &'a str) -> (&'a str, Option<&'a str>) {
	match arg.split_once('=') {
		Some((flag, value)) if flags.contains(&flag) => (flag, Some(value)),
		_ => (arg, None),
	}
}

/// The value of swole's own `flag`: the one [`attached`] to it, or else the next of `rest`. An empty
/// one fails here, rather than as a path once everything has been measured.
pub(crate) fn value<'a>(flag: &str, attached: Option<&'a str>, rest: &mut Iter<'a, String>) -> Result<&'a str, String> {
	attached
		.or_else(|| rest.next().map(String::as_str))
		.filter(|value| !value.is_empty())
		.ok_or_else(|| format!("{flag} takes a value"))
}

pub(crate) const SHORT_MANIFEST_HINT: &str = "name the manifest with --manifest-path <path>";

/// Takes `arg` into `cargo` when it is Cargo's, saying whether it was: a selector, with its value
/// from `rest`, or `--` and all of `rest`. Any other flag of Cargo's fails with a hint, whose
/// example is of `command`, the subcommand with what it requires.
pub(crate) fn take(
	command: &str,
	arg: &String,
	rest: &mut Iter<String>,
	cargo: &mut Vec<String>,
) -> Result<bool, String> {
	if arg == "--" {
		cargo.extend(rest.by_ref().cloned());
		return Ok(true);
	}
	let (flag, attached) = split(arg);
	if BARE.contains(&arg.as_str()) || (attached && VALUED.contains(&flag)) {
		cargo.push(arg.clone());
		return Ok(true);
	}
	if VALUED.contains(&flag) {
		// Cargo takes no value that starts with a dash either.
		let value = rest
			.next()
			.filter(|value| !value.starts_with('-'))
			.ok_or(format!("{arg} takes a value"))?;
		cargo.extend([arg.clone(), value.clone()]);
		return Ok(true);
	}
	match hint(command, arg, flag, attached) {
		Some(hint) => Err(format!("unknown argument {arg}: {hint}")),
		None => Ok(false),
	}
}

/// The flag `arg` names, and whether a value is attached, as in `--package=a`, `-pa`, or `-p=a`.
fn split(arg: &str) -> (&str, bool) {
	let end = if arg.starts_with("--") {
		arg.find('=')
	} else {
		arg.char_indices().nth(2).map(|(end, _)| end)
	};
	(&arg[..end.unwrap_or(arg.len())], end.is_some())
}

/// What to pass instead of `arg`, when its `flag` is one of Cargo's.
fn hint(command: &str, arg: &str, flag: &str, attached: bool) -> Option<String> {
	match flag {
		// `cargo bench` has no such flag, so it fails after `--` too.
		"--release" | "-r" => {
			return Some(format!(
				"benchmarks already build with Cargo's optimized bench profile (another goes after --: swole {command} -- --profile ...)"
			));
		}
		// swole gives Cargo these itself.
		"--message-format" => return Some("swole reads Cargo's messages itself".to_owned()),
		"--no-run" => return Some("swole list builds the benchmarks without running them".to_owned()),
		// After `--`, swole would not find the manifest by its short flag.
		"-m" => return Some(SHORT_MANIFEST_HINT.to_owned()),
		_ => {}
	}
	let (_, valued) = AFTER.iter().find(|(name, _)| *name == flag)?;
	let value = if *valued && !attached { " ..." } else { "" };
	let example = format!("swole {command} -- {arg}{value}");
	Some(if command == "sim" && ["-j", "--jobs"].contains(&flag) {
		format!("sim's own is --jobs <n>, and Cargo's goes after -- (for example: {example})")
	} else {
		format!("pass Cargo flags after -- (for example: {example})")
	})
}
