use super::*;

fn entry(call: &str, errno: i32, path: &str) -> Entry {
	Entry {
		call: call.into(),
		errno,
		path: path.into(),
		flags: 0,
		detail: Detail::None,
		loader: false,
	}
}

#[test]
fn leaves_out_the_harness_and_the_process_itself() {
	let mut trace = Trace::default();
	for name in ["SWOLE_BENCH", "CARGO_MANIFEST_DIR", "LD_PRELOAD", "OUT_DIR"] {
		trace.variable(name, Some("0000000000000001".into()));
	}
	trace.variable("OPENSSL_ia32cap", Some("00000000000000ff".into()));
	trace.variable("RUST_MIN_STACK", None);
	trace.variable("RUST_LOG", None);
	trace.variable("RUST_LOG", Some("0000000000000005".into()));
	trace.file(entry("getdents64", 0, "/proc/self/task"));
	trace.file(entry("open", 0, "/work/fixtures/a b.bin"));

	assert_eq!(
		trace.env,
		BTreeMap::from([
			(
				"OPENSSL_ia32cap".to_owned(),
				BTreeSet::from([Some("00000000000000ff".to_owned())])
			),
			(
				"RUST_LOG".to_owned(),
				BTreeSet::from([None, Some("0000000000000005".to_owned())])
			),
			("RUST_MIN_STACK".to_owned(), BTreeSet::from([None])),
		])
	);
	assert_eq!(trace.first["RUST_LOG"], BTreeSet::from([None]));
	assert!(!trace.first.contains_key("LD_PRELOAD"));
	assert!(!trace.files.iter().any(|entry| entry.path == "/proc/self/task"));
	assert!(trace.files.iter().any(|entry| entry.path == "/work/fixtures/a b.bin"));
}
