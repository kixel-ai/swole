use super::*;

#[test]
fn standalone_note_names_only_calls_below_the_clock_threshold() {
	let row = |nanos, window| {
		Times::Head(Time {
			nanos,
			timer: if window == TimingWindow::Own {
				Timer::Own
			} else {
				Timer::Wall
			},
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
