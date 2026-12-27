//! Every subcommand answers `--help` and `-h` with its usage, before running anything, and both
//! binaries answer `--version` and `-V`.

use std::process::Command;

#[test]
fn every_subcommand_prints_its_usage() {
	let mut commands = vec![
		"sim",
		"bench",
		"inspect",
		"list",
		"fingerprint",
		"skill",
		"doctor",
		"check",
		"help",
	];
	if cfg!(unix) {
		commands.push("test");
	}
	for command in commands {
		for flag in ["--help", "-h"] {
			// After other arguments too, which would otherwise fail to parse or run.
			for args in [vec![command, flag], vec![command, "--bogus", flag]] {
				let out = Command::new(env!("CARGO_BIN_EXE_swole")).args(&args).output().unwrap();
				let stdout = String::from_utf8_lossy(&out.stdout);
				assert!(
					out.status.success(),
					"{args:?}: {}",
					String::from_utf8_lossy(&out.stderr)
				);
				let usage = match command {
					"help" => "usage: swole <command>".to_owned(),
					_ => format!("usage: swole {command}"),
				};
				assert!(stdout.starts_with(&usage), "{args:?}: {stdout}");
				if matches!(command, "sim" | "bench" | "list" | "inspect") {
					assert!(
						stdout.contains("--json ") && stdout.contains("JSON object on stdout"),
						"{stdout}"
					);
				}
			}
		}
	}
}

/// A subcommand's page describes its own options and no other's.
#[test]
fn a_page_leaves_out_what_its_command_does_not_take() {
	let page = |command: &str| {
		let out = Command::new(env!("CARGO_BIN_EXE_swole"))
			.args([command, "--help"])
			.output()
			.unwrap();
		String::from_utf8(out.stdout).unwrap()
	};
	for (command, has, lacks) in [
		(
			"sim",
			&["--program", "--build", "--jobs", "--allow-missing", "--filter"][..],
			&["--native", "--base-dir"][..],
		),
		(
			"bench",
			&["--filter", "--benchmarks", "--report", "--out", "--all-details"],
			&["--program", "--build", "--jobs", "--allow-missing", "--native"],
		),
		(
			"inspect",
			&["--native", "--json", "--base-dir", "takes no <base>"],
			&["--filter", "--out", "objdump"],
		),
		(
			"list",
			&["--filter", "--json"],
			&["--out", "--report", "--jobs", "--program"],
		),
		("fingerprint", &["sim|bench"], &["--"]),
	] {
		let text = page(command);
		for flag in has {
			assert!(text.contains(flag), "{command} {flag}: {text}");
		}
		for flag in lacks {
			assert!(!text.contains(flag), "{command} {flag}: {text}");
		}
		assert!(!text.contains("Quest"), "{text}");
		if command != "fingerprint" {
			for selector in [
				"-p,",
				"--bench <",
				"--features",
				"--all-features",
				"--no-default-features",
				"--manifest-path",
			] {
				assert!(text.contains(selector), "{command} {selector}: {text}");
			}
		}
	}
}

/// Where SwoleSim cannot run, `sim` and `inspect` say so before looking for `<base>` or a workspace,
/// neither of which the directory has.
#[cfg(not(all(target_os = "linux", target_arch = "x86_64")))]
#[test]
fn a_host_without_swolesim_fails_before_a_checkout_or_build() {
	let dir = crate::common::scratch("no-swolesim");
	for args in [
		&["sim"][..],
		&["sim", "main"],
		&["inspect", "x"],
		&["inspect", "x", "main"],
	] {
		let out = Command::new(env!("CARGO_BIN_EXE_swole"))
			.args(args)
			.current_dir(&*dir)
			.output()
			.unwrap();
		let err = String::from_utf8_lossy(&out.stderr);
		assert!(!out.status.success(), "{args:?}");
		assert!(
			err.starts_with(&format!("swole: swole {} needs x86_64 Linux", args[0])) && err.contains("swole bench"),
			"{args:?}: {err}"
		);
		assert!(!err.contains("--native") && err.lines().count() == 1, "{args:?}: {err}");
	}
}

/// A Cargo flag that goes after `--` fails with one line saying so, before anything builds.
#[test]
fn a_cargo_flag_before_the_dashes_prints_a_hint() {
	let run = |args: &[&str]| {
		let out = Command::new(env!("CARGO_BIN_EXE_swole")).args(args).output().unwrap();
		assert!(!out.status.success(), "{args:?}");
		String::from_utf8(out.stderr).unwrap()
	};
	let mut commands = vec![("bench", "bench"), ("list", "list"), ("inspect", "inspect <benchmark>")];
	if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
		commands.push(("sim", "sim"));
		let err = run(&["sim", "--program", "true", "-p", "a"]);
		assert!(err.contains("not --program's"), "{err}");
	}
	for (command, example) in commands {
		assert_eq!(
			run(&[command, "-p", "a", "--target", "t"]),
			format!(
				"swole: unknown argument --target: pass Cargo flags after -- (for example: swole {example} -- --target ...)\n"
			)
		);
		// A flag of neither's still prints the usage.
		let err = run(&[command, "--frobnicate"]);
		assert!(
			err.starts_with("swole: unknown argument --frobnicate\n\nusage: swole"),
			"{err}"
		);
	}
}

#[test]
fn json_and_markdown_details_conflict_before_building() {
	for command in ["sim", "bench"] {
		if command == "sim" && !cfg!(all(target_os = "linux", target_arch = "x86_64")) {
			continue;
		}
		for flags in [["--all-details", "--json"], ["--json", "--all-details"]] {
			let out = Command::new(env!("CARGO_BIN_EXE_swole"))
				.arg(command)
				.args(flags)
				.output()
				.unwrap();
			let err = String::from_utf8_lossy(&out.stderr);
			assert!(!out.status.success() && out.stdout.is_empty(), "{err}");
			assert!(
				err.contains("--json") && err.contains("--all-details") && err.contains("cannot be combined"),
				"{err}"
			);
		}
	}
}

#[test]
fn both_binaries_print_their_version() {
	let swole = env!("CARGO_BIN_EXE_swole");
	let cargo_swole = env!("CARGO_BIN_EXE_cargo-swole");
	for flag in ["--version", "-V"] {
		// The last as Cargo runs `cargo swole <flag>`.
		for (bin, args) in [
			(swole, vec![flag]),
			(cargo_swole, vec![flag]),
			(cargo_swole, vec!["swole", flag]),
		] {
			let out = Command::new(bin).args(&args).output().unwrap();
			assert!(
				out.status.success(),
				"{bin} {args:?}: {}",
				String::from_utf8_lossy(&out.stderr)
			);
			assert_eq!(
				String::from_utf8_lossy(&out.stdout),
				concat!("swole ", env!("CARGO_PKG_VERSION"), "\n"),
				"{bin} {args:?}"
			);
		}
	}
}

/// `swole skill` prints the repository's skill byte for byte, from a copy Cargo packages.
#[test]
fn skill_prints_the_packaged_agent_skill() {
	let skill = |args: &[&str]| Command::new(env!("CARGO_BIN_EXE_swole")).args(args).output().unwrap();
	let out = skill(&["skill"]);
	assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
	assert_eq!(
		String::from_utf8(out.stdout).unwrap(),
		include_str!("../../../../skills/swole/SKILL.md")
	);
	assert!(out.stderr.is_empty());

	let out = skill(&["skill", "extra"]);
	assert!(!out.status.success() && out.stdout.is_empty());
	assert!(String::from_utf8_lossy(&out.stderr).starts_with("swole: usage: swole skill"));

	let cargo = std::env::var_os("CARGO").expect("cargo sets CARGO for tests");
	let out = Command::new(cargo)
		.args(["package", "--list", "--allow-dirty", "--offline", "-p", "cargo-swole"])
		.output()
		.unwrap();
	assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
	let files = String::from_utf8(out.stdout).unwrap();
	assert!(files.lines().any(|file| file == "SKILL.md"), "{files}");
}
