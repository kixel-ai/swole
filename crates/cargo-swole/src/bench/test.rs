use super::*;

#[test]
fn standalone_note_names_only_calls_below_the_clock_threshold() {
	let row = |nanos, window| {
		Times::Head(Time {
			nanos,
			window,
			iterations: 100,
		})
	};
	let drop = TimingWindow::parse("call output_drop").unwrap();
	let mut times = BTreeMap::from([
		("sample".into(), row(1.0, TimingWindow::Sample)),
		("own".into(), row(1.0, TimingWindow::Own)),
		("boundary".into(), row(100.0, drop)),
	]);
	// One 2 ns tick is exactly 2% of 100 ns.
	assert!(short_per_call_note(&times, 2.0).is_empty());
	times.insert("first".into(), row(99.0, drop));
	times.insert(
		"second".into(),
		row(1.0, TimingWindow::parse("call before,after").unwrap()),
	);
	let note = short_per_call_note(&times, 2.0);
	assert!(
		note.contains("first (call [output_drop]), second (call [before, after])"),
		"{note}"
	);
	assert!(
		!note.contains("sample") && !note.contains("own") && !note.contains("boundary"),
		"{note}"
	);
	assert_eq!(note.matches("swole sim").count(), 1, "{note}");
}

#[cfg(unix)]
#[test]
fn lifecycle_reaps_a_process_on_a_bad_sample() {
	let scratch = crate::cargo::Scratch::create().unwrap();
	let work = work(&scratch.0).unwrap();
	let path = work.path.clone();
	let command = crate::shell("read n; echo $$ > pid; echo 'swole sample bad'; read n", &scratch.0);
	let err = Process::start("bad", command, None, &work).err().unwrap();
	assert!(err.contains("no harness prints"), "{err}");
	let pid = std::fs::read_to_string(scratch.0.join("pid"))
		.unwrap()
		.trim()
		.parse()
		.unwrap();
	// SAFETY: wait only for the child named by the fixture. A zombie would return its PID.
	assert_eq!(unsafe { libc::waitpid(pid, std::ptr::null_mut(), libc::WNOHANG) }, -1);
	assert_eq!(std::io::Error::last_os_error().raw_os_error(), Some(libc::ECHILD));
	drop(work);
	assert!(!path.exists(), "no logs promised in the error");
}
