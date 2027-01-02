//! Small helpers shared by platform-specific tests.

/// Run a test body in a fresh copy of the test binary.
///
/// Native oracle tests deliberately use fixed guest addresses and may change the host FS base.
/// The child keeps those effects away from libtest and lets the body compare native and
/// translated execution in one process.
pub(crate) fn isolated(test: impl FnOnce()) {
	let thread = std::thread::current();
	isolated_as(thread.name().expect("isolated test must have a libtest name"), test);
}

/// [`isolated`] for a caller that knows the full path of its libtest test.
pub(crate) fn isolated_as(name: &str, test: impl FnOnce()) {
	const CHILD: &str = "SWOLESIM_ISOLATED_TEST";
	if std::env::var(CHILD).as_deref() == Ok(name) {
		test();
		return;
	}
	let output = std::process::Command::new(std::env::current_exe().expect("test executable"))
		.args(["--exact", name, "--format", "pretty", "--nocapture"])
		.env(CHILD, name)
		.output()
		.expect("spawn isolated test");
	if output.status.success() {
		eprint!("{}", String::from_utf8_lossy(&output.stderr));
	}
	let stdout = String::from_utf8_lossy(&output.stdout);
	assert!(
		output.status.success() && stdout.contains("1 passed"),
		"{stdout}\n{}",
		String::from_utf8_lossy(&output.stderr)
	);
}
