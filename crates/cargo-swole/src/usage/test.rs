use super::*;
use crate::{Mode, Options};

/// Every option of swole's own that `sim`, `bench`, or `list` takes, with arguments that use it validly.
const OPTIONS: &[(&str, &[&str])] = &[
	("--filter", &["--filter", "a"]),
	("--benchmarks", &["--benchmarks", "Cargo.toml"]),
	("--allow-missing", &["--allow-missing", "--filter", "a"]),
	("--json", &["--json"]),
	("--report", &["--report", "a"]),
	("--out", &["--out", "a"]),
	("--all-details", &["--all-details"]),
	("--jobs", &["--jobs", "2"]),
	("--build", &["--build", "a", "--program", "b"]),
	("--program", &["--program", "a"]),
];

/// The options `page` describes, a line each, without Cargo's selectors.
fn listed(page: &str) -> Vec<&str> {
	let options = page.split_once("\noptions:\n").unwrap().1;
	options
		.lines()
		.take_while(|line| !line.is_empty())
		.filter(|line| line.starts_with("  --"))
		.map(|line| line.split_whitespace().next().unwrap())
		.collect()
}

#[test]
fn a_page_lists_exactly_the_options_its_command_takes() {
	for (page, mode) in [(SIM, Some(Mode::Sim)), (BENCH, Some(Mode::Bench)), (LIST, None)] {
		let taken: Vec<&str> = OPTIONS
			.iter()
			.filter(|(_, args)| {
				let args: Vec<String> = args.iter().map(|arg| (*arg).to_owned()).collect();
				match mode {
					Some(mode) => Options::parse(&args, mode).is_ok(),
					None => Options::arguments(&args, true).is_ok(),
				}
			})
			.map(|(option, _)| *option)
			.collect();
		assert_eq!(listed(page), taken, "{page}");
	}
}

#[test]
fn a_page_shows_two_examples_and_fits_a_terminal() {
	for (command, page) in [
		("sim", SIM),
		("bench", BENCH),
		("inspect", INSPECT),
		("list", LIST),
		("fingerprint", FINGERPRINT),
	] {
		let examples = page.split_once("\nexamples:\n").unwrap().1;
		let examples: Vec<&str> = examples.lines().take_while(|line| !line.is_empty()).collect();
		assert_eq!(examples.len(), 2, "{page}");
		for example in examples {
			let words: Vec<String> = example.split_whitespace().map(str::to_owned).collect();
			assert_eq!(words[..2], ["swole", command], "{example}");
			match command {
				"list" => assert!(Options::arguments(&words[2..], true).is_ok(), "{example}"),
				"inspect" => assert!(crate::inspect::parses(&words[2..]), "{example}"),
				"fingerprint" => assert!(Mode::parse(&words[2]).is_some() && words.len() == 3, "{example}"),
				mode => {
					let mode = Mode::parse(mode).unwrap();
					assert!(Options::parse(&words[2..], mode).is_ok(), "{example}");
				}
			}
		}
	}
	for page in [SWOLE, SIM, BENCH, INSPECT, LIST, FINGERPRINT, SKILL] {
		for line in page.lines().filter(|line| !line.contains("cargo bench args")) {
			assert!(line.len() <= 100, "{line}");
		}
	}
}

/// Every command in the agent skill's shell blocks parses, so a CLI change cannot leave it stale.
/// `crates/swole` compiles its Rust.
#[test]
fn the_skill_shows_valid_commands() {
	let mut shell = false;
	let mut seen = std::collections::BTreeSet::new();
	for line in crate::SKILL.lines() {
		if line.starts_with("```") {
			shell = line == "```bash";
		} else if shell && line.starts_with("swole ") {
			let command = line.split(['#', '|']).next().unwrap();
			let words: Vec<String> = command
				.split_whitespace()
				// Parsing reads the list, so name a file that exists.
				.map(|word| if word == "names.txt" { "Cargo.toml" } else { word }.to_owned())
				.collect();
			let valid = match words[1].as_str() {
				"doctor" => words[2..] == ["--json"],
				"list" => Options::arguments(&words[2..], true).is_ok(),
				mode => Options::parse(&words[2..], Mode::parse(mode).unwrap()).is_ok(),
			};
			assert!(valid, "{line}");
			seen.insert(words[1].clone());
		}
	}
	assert_eq!(seen.into_iter().collect::<Vec<_>>(), ["bench", "doctor", "list", "sim"]);
}
