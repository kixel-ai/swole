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
				assert!(stdout.starts_with("usage: swole"), "{args:?}: {stdout}");
			}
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
