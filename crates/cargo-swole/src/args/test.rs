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

#[test]
fn reads_a_value_attached_or_apart() {
	use crate::{Mode, Options};

	let parse = |args: &[&str], mode| {
		let args: Vec<String> = args.iter().map(|arg| (*arg).to_owned()).collect();
		Options::parse(&args, mode).map(|(base, options)| {
			let benchmarks = options.benchmarks.is_some();
			(
				base.map(str::to_owned),
				benchmarks,
				options.out,
				options.report,
				options.jobs,
				options.build,
				options.programs,
			)
		})
	};
	let pairs = [
		("--benchmarks", "Cargo.toml"),
		("--out", "m.json"),
		// Only the first `=` splits.
		("--report", "a=b.json"),
	];
	let sim = [("--jobs", "3"), ("--build", "make x=1"), ("--program", "./x --n=2")];
	for (mode, pairs) in [(Mode::Bench, pairs.to_vec()), (Mode::Sim, [&pairs[..], &sim].concat())] {
		let apart: Vec<&str> = pairs.iter().flat_map(|&(flag, value)| [flag, value]).collect();
		let attached: Vec<String> = pairs.iter().map(|(flag, value)| format!("{flag}={value}")).collect();
		let attached: Vec<&str> = attached.iter().map(String::as_str).collect();
		let read = parse(&attached, mode).unwrap();
		assert_eq!(read, parse(&apart, mode).unwrap());
		assert_eq!(read.0, None);
		assert!(read.1 && read.2.is_some());
		assert_eq!(read.3, Some("a=b.json".into()));
	}
	for flag in Options::VALUED {
		// An empty path would otherwise fail only once everything was measured.
		for args in [
			vec![format!("{flag}=")],
			vec![flag.to_string(), String::new()],
			vec![flag.to_string()],
		] {
			let args: Vec<&str> = args.iter().map(String::as_str).collect();
			assert_eq!(
				parse(&args, Mode::Sim),
				Err(format!("{flag} takes a value")),
				"{args:?}"
			);
		}
	}
	assert_eq!(
		parse(&["--jobs=0"], Mode::Sim),
		Err("--jobs 0 is not a count".to_owned())
	);
	// A flag that takes no value has none attached, and `list` takes only its own.
	assert!(parse(&["--json=x"], Mode::Sim).is_err_and(|err| err.starts_with("unknown argument --json=x")));
	let list = Options::arguments(&["--out=m.json".to_owned()], true).err().unwrap();
	assert!(
		list.starts_with("unknown argument --out=m.json\n\nusage: swole list"),
		"{list}"
	);
}
