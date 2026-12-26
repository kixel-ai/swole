use super::*;

#[test]
fn refuses_a_short_manifest_before_rebasing_a_base() {
	let args = ["-m", "Cargo.toml"].map(str::to_owned);
	let err = rebase(&args, Path::new("/repo"), Path::new("/base")).unwrap_err();
	assert_eq!(
		err,
		"unknown argument -m: name the manifest with --manifest-path <path>"
	);
}
