#[cfg(unix)]
use std::collections::BTreeMap;

use super::*;
use crate::bench::fixtures::Fake;
use crate::bench::{CallReason, CallReasons};

struct TestPath(std::path::PathBuf);

impl Drop for TestPath {
	fn drop(&mut self) {
		let _ = std::fs::remove_file(&self.0);
		let _ = std::fs::remove_dir_all(&self.0);
	}
}

#[cfg(unix)]
#[test]
fn equalizes_owned_library_paths_for_paired_launches() {
	let root = std::env::temp_dir().join(format!("swole-library-path-{}", std::process::id()));
	let _root_guard = TestPath(root.clone());
	let owned = root.join("build");
	let first = root.join("aaaaa");
	let second = root.join("bbbbb");
	std::fs::create_dir_all(&owned).unwrap();
	std::fs::create_dir_all(&first).unwrap();
	std::fs::create_dir_all(&second).unwrap();
	let mut command = std::process::Command::new("/bin/sh");
	command.env(crate::LIBRARY_PATH, &owned);
	let paths = BTreeMap::from([(owned.clone(), "build".to_owned())]);
	let a = Launch::native(&command, &first, Some(&paths)).unwrap();
	let b = Launch::native(&command, &second, Some(&paths)).unwrap();
	let one = a.library_path.as_ref().unwrap();
	let two = b.library_path.as_ref().unwrap();
	assert_eq!(one.len(), two.len());
	assert!(
		one.as_encoded_bytes()
			.starts_with(first.join(".lib").as_os_str().as_encoded_bytes())
	);
	std::fs::write(first.join("stdout"), "log").unwrap();
	drop((a, b));
	assert!(!first.join("sh").exists());
	assert!(!first.join(".lib").exists());
	assert_eq!(std::fs::read(first.join("stdout")).unwrap(), b"log");
	assert!(owned.is_dir());
}

#[cfg(unix)]
#[test]
fn keeps_a_benchmark_output_that_is_not_utf8() {
	// Beside the test's own executable, in the build's target directory, not a shared one.
	let exe = std::env::current_exe().unwrap();
	let dir = Work::new(exe.with_file_name(format!("swole-bytes-{}", std::process::id())));
	// A path, as Cargo gives every target, which each process runs a copy of: a script, since
	// macOS runs no copy of its own shell.
	let script = exe.with_file_name(format!("swole-bytes-{}.sh", std::process::id()));
	let _script_guard = TestPath(script.clone());
	std::fs::write(
		&script,
		"#!/bin/sh\nfirst=1\nwhile read n; do printf '\\377\\n'; if [ \"$first\" = 1 ]; then echo swole window sample; first=0; fi; echo swole sample $n; done\n",
	)
	.unwrap();
	std::fs::set_permissions(&script, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
	let command = std::process::Command::new(&script);
	let job = Job {
		label: "bytes".to_owned(),
		command,
		expect: None,
		build: Default::default(),
		owned: Default::default(),
		scratch: Default::default(),
		rustflags: Default::default(),
	};
	let mut process = Process::spawn(&job, None, None, &dir).unwrap();
	assert_eq!(process.sample(7).unwrap().nanos, 7);
	process.finish().unwrap();
	assert_eq!(std::fs::read(dir.join("stdout")).unwrap(), b"\xff\n\xff\n");
}

#[test]
fn warms_fresh_processes_as_for_counters_even_for_one_call() {
	let log = Default::default();
	let mut base = Fake {
		name: "base",
		nanos: |index| (index + 1) as u64,
		step: 0,
		log: &log,
	};
	let mut head = Fake { name: "head", ..base };
	let mut coin = Coin(0x9e37_79b9_7f4a_7c15);
	for (iterations, expected) in [(1, vec![1, 1]), (8, vec![1, 2, 4, 8, 8])] {
		log.borrow_mut().clear();
		let (b, h) = sample_pair(&mut base, &mut head, iterations, &mut coin).unwrap();
		for (side, sample) in [("base", b), ("head", h)] {
			let batches: Vec<_> = log
				.borrow()
				.iter()
				.filter(|(name, _)| *name == side)
				.map(|(_, n)| *n)
				.collect();
			assert_eq!(batches, expected);
			assert_eq!(sample.nanos, expected.len() as u64 * iterations);
		}
	}
}

#[test]
fn refuses_processes_of_one_executable_that_declare_unlike_windows_or_throughputs() {
	let wall = (TimingWindow::Sample, None);
	let own = (TimingWindow::Own, None);
	let call_before = (
		TimingWindow::Call(CallReasons::from_list(&[CallReason::Before]).unwrap()),
		None,
	);
	let call_after = (
		TimingWindow::Call(CallReasons::from_list(&[CallReason::After]).unwrap()),
		None,
	);
	assert!(alike("b", [wall, own], [wall, own]).is_ok());
	let err = alike("b", [wall, wall], [own, wall]).unwrap_err();
	assert!(err.contains("unlike timing windows or throughputs"), "{err}");
	let err = alike("b", [wall, wall], [wall, call_before]).unwrap_err();
	assert!(err.contains("unlike timing windows or throughputs"), "{err}");
	let err = alike("b", [call_before, wall], [call_after, wall]).unwrap_err();
	assert!(err.contains("unlike timing windows or throughputs"), "{err}");
}

#[cfg(unix)]
#[test]
fn process_requires_a_window_and_rejects_untimed_timer_records() {
	let exe = std::env::current_exe().unwrap();
	let run_case = |suffix: &str, body: &str| {
		let dir = Work::new(exe.with_file_name(format!("swole-win-{}-{suffix}", std::process::id())));
		let script = exe.with_file_name(format!("swole-win-{}-{suffix}.sh", std::process::id()));
		let _script_guard = TestPath(script.clone());
		let _dir_guard = TestPath(dir.clone().to_path_buf());
		std::fs::write(&script, format!("#!/bin/sh\n{body}\n")).unwrap();
		std::fs::set_permissions(&script, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
		let job = Job {
			label: "fixture".to_owned(),
			command: std::process::Command::new(&script),
			expect: None,
			build: Default::default(),
			owned: Default::default(),
			scratch: Default::default(),
			rustflags: Default::default(),
		};
		Process::spawn(&job, None, None, &dir).map(|p| {
			let window = p.window();
			p.finish().unwrap();
			window
		})
	};

	let missing = run_case("missing", "while read n; do echo swole sample $n; done").unwrap_err();
	assert!(missing.contains("swole window "), "{missing}");

	let partial = run_case("partial", "read n; echo swole window own; printf 'swole sample 12'").unwrap_err();
	assert!(partial.contains("stopped timing"), "{partial}");

	let bad_call = run_case(
		"bad-call",
		"while read n; do echo swole window call; echo swole sample $n; done",
	)
	.unwrap_err();
	assert!(bad_call.contains("which no harness prints"), "{bad_call}");

	let own_mismatch = run_case(
		"own-mismatch",
		"while read n; do echo swole timer own fixture; echo swole window sample; echo swole sample $n; done",
	)
	.unwrap_err();
	assert!(own_mismatch.contains("untimed timer record"), "{own_mismatch}");

	let own = run_case(
		"own",
		"while read n; do echo swole window own; echo swole sample $n; done",
	)
	.unwrap();
	assert_eq!(own, TimingWindow::Own);

	let conflict = run_case(
		"conflict",
		"while read n; do echo swole window sample; echo swole window call before; echo swole sample $n; done",
	)
	.unwrap_err();
	assert!(conflict.contains("conflicting timing windows"), "{conflict}");

	let non_utf8 = run_case(
		"non-utf8",
		"while read n; do printf 'swole window \\377\\n'; echo swole sample $n; done",
	)
	.unwrap_err();
	assert!(non_utf8.contains("non-UTF-8 timing window record"), "{non_utf8}");

	let ok = run_case(
		"ok",
		"while read n; do echo swole window call before,output_drop; echo swole sample $n; done",
	)
	.unwrap();
	assert_eq!(
		ok,
		TimingWindow::Call(CallReasons::from_list(&[CallReason::Before, CallReason::OutputDrop]).unwrap())
	);
}
