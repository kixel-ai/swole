use super::*;

#[test]
fn decodes_each_harness_record_without_splitting_the_case_name() {
	use Record::*;
	for (line, expected) in [
		("protocol 3", Protocol(3)),
		("ran a b", Ran("a b")),
		("sample 42", Sample(42)),
		("wall 45", Wall(45)),
		("window own", Window(TimingWindow::Own)),
		("window sample", Window(TimingWindow::Sample)),
		(
			"window call before,after",
			Window(TimingWindow::parse("call before,after").unwrap()),
		),
		("timer own a b", OwnTimer("a b")),
		("threaded a b", Threaded("a b")),
		("libc static", Libc("static".to_owned())),
		(
			"rusage 1 2 3 - 0 0 0",
			Rusage(Usage {
				user_ns: 1,
				system_ns: 2,
				max_rss: 3,
				minor_faults: None,
				..Usage::default()
			}),
		),
		(
			"rusage windows 1 2 3 4 5",
			Rusage(Usage {
				user_ns: 1,
				system_ns: 2,
				max_rss: 3,
				windows: Some((4, 5)),
				..Usage::default()
			}),
		),
		(
			"throughput items 7 a b",
			Throughput("a b", crate::metrics::Throughput::Items(7)),
		),
		(
			"recorded max bytes 5 peak a b",
			Recorded(
				"a b",
				Reading {
					counter: "peak",
					aggregation: Aggregation::Max,
					unit: "bytes",
					value: 5,
				},
			),
		),
		("allocs 3 10 9 a b", Allocs("a b", Some([3, 10, 9]))),
		("allocs bypassed a b", Allocs("a b", None)),
		("retained -9 a b", Retained("a b", -9)),
		("setup 11 a b", Setup("a b", 11)),
	] {
		assert_eq!(
			parse_line(format!("swole {line}\r\n").as_bytes()).unwrap(),
			Some(expected),
			"{line}"
		);
	}
	let Some(Counted(counts)) = parse_line(b"swole counted 2 4 6 a b").unwrap() else {
		panic!()
	};
	assert_eq!(counts.split(2).unwrap(), ("6 a b", vec![2, 4]));
}

#[test]
fn rejects_missing_or_invalid_fields_on_known_records() {
	for bad in [
		"protocol abc",
		"ran",
		"sample -1",
		"wall 1 2",
		"window call",
		"timer wall a",
		"timer own ",
		"threaded ",
		"rusage 0",
		"libc bad",
		"counted x a",
		"counted 1",
		"throughput bytes 0 a",
		"throughput bits 8 a",
		"throughput bytes -1 a",
		"throughput bytes 8",
		"throughput bytes 8 ",
		"recorded sum count 1 counter",
		"allocs bypassed ",
		"allocs 1 -2 3 a",
		"retained x a",
		"setup 2",
	] {
		assert!(parse_line(format!("swole {bad}").as_bytes()).is_err(), "{bad}");
	}
	assert!(parse_line(b"swole ran a\xff").is_err());
}

#[test]
fn ignores_binary_benchmark_output_between_records() {
	let stdout = b"\xff\nswole ran one\r\nnoise swole sample 1\nswole unknown \xff\nswole sample 2\n\xff";
	assert_eq!(
		records(stdout).collect::<Result<Vec<_>, _>>().unwrap(),
		[Record::Ran("one"), Record::Sample(2)]
	);
}

#[test]
fn associates_untimed_records_with_each_simulated_case() {
	let output = Simulated::parse(
		b"\xff\nswole throughput bytes 8 a[1 2]\nswole timer own b\n\
		swole recorded sum count 3 turns b\nswole throughput bytes 8 a[1 2]\n",
	)
	.unwrap();
	assert_eq!(
		output.declared,
		BTreeMap::from([("a[1 2]".to_owned(), Throughput::Bytes(8))])
	);
	assert_eq!(output.self_timed, BTreeSet::from(["b"]));
	assert_eq!(output.recorded["b"][0].value, 3.0);
	let two = Simulated::parse(b"swole throughput bytes 8 a\nswole throughput items 8 a\n");
	assert!(two.unwrap_err().contains("two throughputs"));
}
