use super::*;

#[test]
fn setup_allowance_ends_at_the_second_checkpoint_or_either_time_limit() {
	let run = |wall_ms, sample_nanos, steady| {
		let sample = |nanos| Sample {
			nanos,
			wall: Duration::from_millis(50),
			usage: None,
			window: None,
			recorded: Vec::new(),
		};
		paired(1, (TimingWindow::Sample, TimingWindow::Sample), 1.0, |i| {
			let head = if steady || i % 2 == 0 {
				sample_nanos * 11 / 10
			} else {
				sample_nanos * 9 / 10
			};
			Ok(((sample(sample_nanos), sample(head)), Duration::from_millis(wall_ms)))
		})
		.unwrap()
		.len()
	};
	// A clear change still stops at ten. Alternating ratios never settle.
	assert_eq!(run(650, 1_000, true), 10);
	assert_eq!(run(650, 1_000, false), 20);
	assert_eq!(run(250, 1_000, false), 20); // Cap crossed between checkpoints.
	assert_eq!(run(1000, 1_000, false), 15); // 15 s of total wall.
	assert_eq!(run(2000, 1_000, false), 10); // Even that cap respects the minimum.
	assert_eq!(run(300, 1_000, false), 20); // Setup wall is excluded when each timed call is short.
	assert_eq!(run(300, 50_000_000, false), 10); // Measured time still ends the allowance.
}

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
