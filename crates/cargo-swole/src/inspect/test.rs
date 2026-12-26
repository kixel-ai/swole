use super::arguments;

#[test]
fn takes_one_prepared_base_among_selectors() {
	for args in [
		&["sum", "--base-dir", "../prepared", "-p", "loops"][..],
		&["--base-dir=../prepared", "-p", "loops", "sum"],
	] {
		let args: Vec<_> = args.iter().map(|s| (*s).to_owned()).collect();
		let parsed = arguments(&args).unwrap();
		assert_eq!(parsed.query, "sum");
		assert_eq!(parsed.base_dir, Some("../prepared"));
		assert_eq!(parsed.options.cargo, ["-p", "loops"]);
	}
	for args in [
		&["sum", "--base-dir"][..],
		&["sum", "--base-dir="],
		&["sum", "--base-dir", "--bench", "loops"],
		&["sum", "--base-dir", "a", "--base-dir=b"],
		&["sum", "--base-dir=a", "HEAD"],
		&["--base-dir", "a", "sum", "--native"],
	] {
		let args: Vec<_> = args.iter().map(|s| (*s).to_owned()).collect();
		assert!(arguments(&args).is_err_and(|e| e.contains("--base-dir")), "{args:?}");
	}
}
