use super::agrees;
use crate::{Mode, Options};

#[test]
fn each_retained_package_must_resolve_the_same_features() {
	let narrow = "bench v1.0.0\t\nshared v1.0.0\tdefault\n";
	assert!(agrees(
		&format!("{narrow}other v1.0.0\t\nshared v1.0.0\tdefault (*)\n"),
		narrow
	));
	assert!(!agrees("bench v1.0.0\t\n", narrow));
	assert!(!agrees("bench v1.0.0\t\nshared v1.0.0\tdefault,extra\n", narrow));
	// An extra host row must not mask a change to the target row.
	let split = format!("{narrow}shared v1.0.0\tdefault,extra\n");
	assert!(!agrees(&split, narrow));
	assert!(!agrees(narrow, &split));
}

#[test]
fn filters_are_repeatable_and_distinct_from_exact_lists() {
	let parse = |args: &[&str]| {
		let args: Vec<_> = args.iter().map(|arg| arg.to_string()).collect();
		Options::parse(&args, Mode::Sim).map(|(_, options)| options)
	};
	let args = parse(&["--filter", "foo", "--filter=bar", "--", "--bench", "x"]).unwrap();
	assert_eq!(args.cargo, ["--bench", "x"]);
	let patterns = args.benchmarks.unwrap();
	assert!(patterns.contains("food") && patterns.contains("bar") && !patterns.contains("baz"));
	for bad in [
		&["--filter="][..],
		&["--filter"],
		&["--filter", ""],
		&["--filter", "--allow-missing"],
	] {
		assert!(parse(bad).is_err());
	}
	for both in [
		["--filter=foo", "--benchmarks", "-"],
		["--benchmarks", "-", "--filter=foo"],
	] {
		assert!(parse(&both).is_err_and(|error| error.contains("either --filter or --benchmarks")));
	}
	let args = ["--filter=foo", "--allow-missing"].map(str::to_owned);
	assert!(Options::parse(&args, Mode::Sim).is_ok());
	assert!(
		Options::parse(
			&[
				"main".to_owned(),
				"--filter=foo".to_owned(),
				"--allow-missing".to_owned()
			],
			Mode::Sim
		)
		.is_err()
	);
	assert!(Options::parse(&args, Mode::Bench).is_err());
	assert!(Options::arguments(&args, true).is_err());
}
