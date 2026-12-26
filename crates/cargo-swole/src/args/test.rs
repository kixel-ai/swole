use super::*;

/// What `take` makes of the first of `args`: whether it took it, the Cargo args, and what is left.
fn taken(args: &[&str]) -> Result<(bool, Vec<String>, Vec<String>), String> {
	let args: Vec<String> = args.iter().map(|arg| (*arg).to_owned()).collect();
	let mut rest = args.iter();
	let mut cargo = Vec::new();
	let took = take("sim", rest.next().unwrap(), &mut rest, &mut cargo)?;
	Ok((took, cargo, rest.cloned().collect()))
}

#[test]
fn takes_a_selector_in_each_form_cargo_does() {
	for given in [
		&["-p", "a"][..],
		&["-pa"],
		&["-p=a"],
		&["--package", "a"],
		&["--package=a"],
		&["--bench", "x"],
		&["--bench=x"],
		&["--features", "a,b"],
		&["--features=a,b"],
		&["--manifest-path", "a/Cargo.toml"],
		&["--manifest-path=a/Cargo.toml"],
		&["--all-features"],
		&["--no-default-features"],
	] {
		let (took, cargo, rest) = taken(&[given, &["main"]].concat()).unwrap();
		assert!(took, "{given:?}");
		assert_eq!(cargo, given);
		assert_eq!(rest, ["main"], "{given:?}");
	}
	let (took, cargo, rest) = taken(&["--", "--target", "t", "--", "x"]).unwrap();
	assert!(took && rest.is_empty());
	assert_eq!(cargo, ["--target", "t", "--", "x"]);
}

#[test]
fn a_selector_without_its_value_fails() {
	for flag in VALUED {
		for given in [&[*flag][..], &[flag, "--"], &[flag, "--all-features"]] {
			assert_eq!(taken(given), Err(format!("{flag} takes a value")), "{given:?}");
		}
	}
}

#[test]
fn hints_at_every_other_cargo_flag_in_one_line() {
	for (flag, valued) in AFTER {
		let err = taken(&[flag, "x"]).unwrap_err();
		let value = if *valued { " ..." } else { "" };
		assert!(err.starts_with(&format!("unknown argument {flag}: ")), "{err}");
		assert!(
			err.ends_with(&format!("(for example: swole sim -- {flag}{value})")),
			"{err}"
		);
		assert!(!err.contains('\n'), "{err}");
	}
	for (arg, hint) in [
		("--target=t", "(for example: swole sim -- --target=t)"),
		("-Fx", "(for example: swole sim -- -Fx)"),
		("-j4", "sim's own is --jobs <n>"),
		("--jobs=4", "sim's own is --jobs <n>"),
		("--release", "already build with Cargo's optimized bench profile"),
		("--no-run", "swole list"),
		("--message-format=json", "itself"),
		("-m", "--manifest-path <path>"),
	] {
		let err = taken(&[arg]).unwrap_err();
		assert!(err.contains(hint) && !err.contains('\n'), "{err}");
	}
}

#[test]
fn leaves_what_is_not_cargos() {
	for arg in [
		"main",
		"",
		"-",
		"--frobnicate",
		"--packages",
		"--all-features=x",
		"-é",
		"é",
	] {
		let (took, cargo, _) = taken(&[arg]).unwrap();
		assert!(!took && cargo.is_empty(), "{arg}");
	}
}
