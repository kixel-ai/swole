use super::*;

#[cfg(windows)]
#[test]
fn launched_overrides_a_variable_in_any_case() {
	let mut command = Command::new("swole");
	command.env("pATh", "override").env_remove("sYSTEMrOOT");
	let env = launched(&command);
	let named = |name: &str| {
		env.iter()
			.filter(|(key, _)| key.eq_ignore_ascii_case(name))
			.map(|(_, value)| value.as_os_str())
			.collect::<Vec<_>>()
	};
	assert_eq!(named("Path"), [OsStr::new("override")]);
	assert!(named("SystemRoot").is_empty());
}

#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
pub(super) fn harness_job(command: Command) -> Job {
	Job {
		label: "fixture".to_owned(),
		command,
		expect: Some("fixture".to_owned()),
		build: Default::default(),
		owned: Default::default(),
		scratch: Default::default(),
		rustflags: Default::default(),
	}
}

#[test]
fn a_ratio_some_sample_leaves_undefined_drops_but_a_counter_fails() {
	let split = |value| Measure::new("IPC:u", value, "instructions/cycle");
	let counter = |value| Measure::new("cycles:u", value, "events");
	// Whichever round counted no cycle, the ratio goes and the counter stays.
	for samples in [
		vec![
			vec![counter(1.0)],
			vec![counter(2.0), split(5.0)],
			vec![counter(3.0), split(6.0)],
		],
		vec![
			vec![counter(1.0), split(5.0)],
			vec![counter(2.0)],
			vec![counter(3.0), split(6.0)],
		],
	] {
		let measures = summarize(&samples).unwrap();
		assert_eq!(measures.len(), 1);
		assert_eq!(measures[0].name, "cycles:u");
		assert_eq!(measures[0].spread, Some((1.0, 3.0)));
	}
	assert!(summarize(&[vec![counter(1.0), split(5.0)], vec![split(6.0)]]).is_err());
	// A lone sample that is itself a spread stays one, and widens a median of several.
	let spread = |value, spread| Measure {
		spread,
		..Measure::new("turns", value, recorded::UNIT)
	};
	let lone = summarize(&[vec![spread(5.0, Some((3.0, 5.0)))]]).unwrap();
	assert_eq!(lone[0].spread, Some((3.0, 5.0)));
	let several = summarize(&[vec![spread(5.0, Some((3.0, 5.0)))], vec![spread(4.0, None)]]).unwrap();
	assert_eq!(several[0].spread, Some((3.0, 5.0)));
	assert_eq!(summarize(&[vec![spread(5.0, None)]]).unwrap()[0].spread, None);
}

#[test]
fn a_list_holds_one_name_a_line() {
	let wanted = names("a::b\n\n  c[1]  \na::b\n");
	assert_eq!(wanted.into_iter().collect::<Vec<_>>(), ["a::b", "c[1]"]);
}

#[test]
fn allowing_absent_names_fails_only_when_all_are() {
	let wanted = names("a\nb\n");
	let has = |names: &'static [&str]| move |name: &String| names.contains(&name.as_str());
	assert_eq!(absent(&wanted, has(&["a", "b"]), false), Ok(vec![]));
	assert!(absent(&wanted, has(&["a"]), false).is_err());
	assert_eq!(absent(&wanted, has(&["a"]), true), Ok(vec!["b"]));
	assert_eq!(
		absent(&wanted, has(&[]), true),
		Err("no benchmark is named a, b".to_owned())
	);
}

#[test]
fn refuses_a_stack_limit_too_small_to_pad_under() {
	let limits = |soft: &str| format!("Limit Soft Limit Hard Limit Units\nMax stack size {soft} unlimited bytes\n");
	let launch = 960 * 1024;
	assert!(fits(&limits("8388608"), launch).is_ok());
	assert!(fits(&limits("unlimited"), launch).is_ok());
	assert!(fits(&limits("2097152"), launch).unwrap_err().contains("ulimit -s"));
	assert!(fits("Max open files 1024 1024 files\n", launch).is_err());
	assert!(fits(&limits("4194304"), launch).is_ok());
}

#[test]
fn pads_every_launch_to_one_size() {
	let env = |pairs: &[(&str, &str)]| -> BTreeMap<OsString, OsString> {
		pairs.iter().map(|(key, value)| (key.into(), value.into())).collect()
	};
	let mut short = env(&[("CARGO_MANIFEST_DIR", "/a/rs/net"), ("SWOLE_PAD_03", "stale")]);
	let mut long = env(&[
		("CARGO_MANIFEST_DIR", "/a/much/longer/checkout/rs/net"),
		("GITHUB_REF", "refs/heads/kixel-bisect/1/abc"),
	]);
	const LAUNCH: usize = 960 * 1024;
	pad(&mut short, &[OsStr::new("/a/bench"), OsStr::new("--bench")], LAUNCH).unwrap();
	pad(&mut long, &[OsStr::new("/a/much/longer/checkout/bench")], LAUNCH).unwrap();
	assert_eq!(launch(&short, &[OsStr::new("/a/bench"), OsStr::new("--bench")]), LAUNCH);
	assert_eq!(launch(&long, &[OsStr::new("/a/much/longer/checkout/bench")]), LAUNCH);
	assert_eq!(short.len(), 1 + PADS);
	let mut huge = env(&[("BIG", &"x".repeat(LAUNCH))]);
	assert!(pad(&mut huge, &[OsStr::new("/a/bench")], LAUNCH).is_err());
}

#[test]
#[cfg(unix)]
fn launches_every_executable_through_one_length_of_path() {
	let root = std::env::temp_dir().join(format!("swole-launch-test-{}", std::process::id()));
	let short = root.join("a");
	let long = root.join("a/much/longer/checkout/target/release/deps");
	std::fs::create_dir_all(&long).unwrap();
	let mut paths = Vec::new();
	for dir in [&short, &long] {
		let exe = dir.join("bench");
		script(&exe, "#!/bin/sh\nprintf %s \"$0\"\n");
		let mut relative = Command::new("./bench");
		relative.current_dir(dir);
		let mut searched = Command::new("bench");
		searched.env("PATH", format!("/nonexistent:{}", dir.display()));
		for command in [Command::new(&exe), relative, searched] {
			let launch = Launch::new(&command, &BTreeMap::new()).unwrap();
			assert!(!std::fs::symlink_metadata(&launch.path).unwrap().is_symlink());
			assert_eq!(std::fs::read(&launch.path).unwrap(), std::fs::read(&exe).unwrap());
			assert_eq!(launch.path.file_name().unwrap(), "bench");
			assert_eq!(launch.command(&command).get_program(), launch.path);
			paths.push(launch.path.clone());
			let dir = launch.dir.clone();
			drop(launch);
			assert!(!dir.exists());
		}
	}
	assert!(paths.iter().all(|path| path.starts_with("/tmp")));
	assert!(
		paths
			.iter()
			.all(|path| path.as_os_str().len() == paths[0].as_os_str().len())
	);
	let link = short.join("linked");
	std::os::unix::fs::symlink("bench", &link).unwrap();
	let launch = Launch::new(&Command::new(&link), &BTreeMap::new()).unwrap();
	assert_eq!(launch.path.file_name().unwrap(), "linked");
	assert!(!std::fs::symlink_metadata(&launch.path).unwrap().is_symlink());
	assert_eq!(launch.command(&Command::new(&link)).get_program(), launch.path);
	drop(launch);
	let mut missing = Command::new("bench");
	missing.env("PATH", "/nonexistent");
	assert!(Launch::new(&missing, &BTreeMap::new()).is_err());
	std::fs::remove_dir_all(&root).unwrap();
}

/// Each loader search entry under a directory the build owns becomes a link of one length to
/// it, in its place, whatever the build's path; any other entry stays as it is.
#[test]
#[cfg(unix)]
fn links_the_build_s_library_directories_at_one_length() {
	let root = std::env::temp_dir().join(format!("swole-launch-libraries-{}", std::process::id()));
	let mut paths = Vec::new();
	let mut series = Vec::new();
	for target in ["t", "a/much/longer/target/directory"] {
		let profile = root.join(target).join("release");
		let out = profile.join("build/a-0123/out");
		std::fs::create_dir_all(&out).unwrap();
		std::fs::write(out.join("liba.so"), "a").unwrap();
		let owned = BTreeMap::from([(profile.clone(), "profile/release".to_owned())]);
		let mut command = Command::new("true");
		let missing = profile.join("missing");
		command.env(
			LIBRARY_PATH,
			format!(
				"{}:/usr/lib:{};{}:{}/$LIB",
				out.display(),
				missing.display(),
				profile.join("deps").display(),
				profile.display()
			),
		);
		let launch = Launch::new(&command, &owned).unwrap();
		let launched = launched(&launch.command(&command));
		let value = launched[OsStr::new(LIBRARY_PATH)].to_str().unwrap();
		let dir = launch.dir.display();
		assert_eq!(
			value,
			format!(
				"{dir}/.lib/0:/usr/lib:{dir}/.lib/2;{dir}/.lib/3:{}/$LIB",
				profile.display()
			)
		);
		assert_eq!(
			launch.library_path_read().unwrap().traced,
			inputs::traced_hash(value.as_bytes())
		);
		// A read labels its series by the entries the caller gave, not by where the build is.
		for user in ["/usr/lib", "/opt/sdk/lib"] {
			let mut command = Command::new("true");
			command.env(LIBRARY_PATH, format!("{}:{user}", out.display()));
			series.push((
				user,
				Launch::new(&command, &owned)
					.unwrap()
					.library_path_read()
					.unwrap()
					.series,
			));
		}
		let entries: Vec<_> = value.split([':', ';']).map(PathBuf::from).collect();
		// The loader finds what the directory holds, and nothing where it held nothing.
		assert_eq!(std::fs::read(entries[0].join("liba.so")).unwrap(), b"a");
		assert!(!entries[2].exists());
		// All but the token-bearing entry, which names the profile's path as given.
		paths.push(value.len() - profile.as_os_str().len());
		let dir = launch.dir.clone();
		drop(launch);
		assert!(!dir.exists());
		assert!(out.join("liba.so").exists());
	}
	assert_eq!(paths[0], paths[1]);
	assert_eq!(series[0], series[2]);
	assert_eq!(series[1], series[3]);
	assert_ne!(series[0].1, series[1].1);
	std::fs::remove_dir_all(&root).unwrap();
}

/// Native benchmark copies made and run while other threads fork.
/// A copy swole wrote itself beside forking threads would fail such an exec with `ETXTBSY`.
#[test]
#[cfg(target_os = "linux")]
fn runs_copies_made_while_other_threads_fork() {
	// Native passes execute from the workspace. Launch's /tmp images are only read.
	let root = cargo::Scratch::in_dir(&std::env::current_dir().unwrap()).unwrap();
	let original = executable(&Command::new("true")).unwrap();
	std::thread::scope(|scope| {
		for _ in 0..8 {
			let dir = cargo::Scratch::in_dir(&root.0).unwrap();
			let original = &original;
			scope.spawn(move || {
				let path = dir.0.join("true");
				for _ in 0..400 {
					copy(original, &path).unwrap();
					assert!(Command::new(&path).status().unwrap().success());
					std::fs::remove_file(&path).unwrap();
				}
			});
		}
	});
}

#[test]
fn options_keep_programs_and_cargo_args_apart() {
	let args = |list: &[&str]| list.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
	let sim = |list: &[&str]| Options::parse(&args(list), Mode::Sim, false);
	let options = sim(&["--jobs", "3", "--", "-p", "net", "--features", "x"]).unwrap();
	assert_eq!(options.jobs, Some(3));
	assert_eq!(options.cargo, ["-p", "net", "--features", "x"]);
	assert!(sim(&["--program", "a", "--", "-p", "net"]).is_err());
	assert!(sim(&["--build", "make"]).is_err());
	assert!(sim(&["--jobs", "0"]).is_err());
	assert!(sim(&["--jobs"]).is_err());
	assert!(sim(&["--frobnicate"]).is_err());
	assert!(sim(&["--allow-missing"]).is_err());
	// A sim count writes its own host's series, but no compare writes any.
	assert!(Options::parse(&args(&["--out", "m.json"]), Mode::Sim, false).is_ok());
	assert!(Options::parse(&args(&["--out", "m.json"]), Mode::Sim, true).is_err());
	assert!(Options::parse(&args(&["--out", "m.json"]), Mode::Bench, true).is_ok());
	assert!(Options::parse(&args(&["--program", "a"]), Mode::Bench, false).is_err());
	assert!(Options::parse(&args(&["--jobs", "2"]), Mode::Bench, false).is_err());
}
