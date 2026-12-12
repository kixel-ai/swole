//! Every subcommand answers `--help` and `-h` with its usage, before running anything.

use std::process::Command;

#[test]
fn every_subcommand_prints_its_usage() {
	let mut commands = vec![
		"quick",
		"sim",
		"bench",
		"inspect",
		"list",
		"fingerprint",
		"doctor",
		"check",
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
				assert!(stdout.starts_with("usage: swole"), "{args:?}: {stdout}");
			}
		}
	}
	// Past `--`, it is Cargo's.
	let out = Command::new(env!("CARGO_BIN_EXE_swole"))
		.args(["fingerprint", "--", "--help"])
		.output()
		.unwrap();
	assert!(!out.status.success());
}
