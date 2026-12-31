use super::*;

#[test]
fn refuses_a_short_manifest_before_rebasing_a_base() {
	let args = ["-m", "Cargo.toml"].map(str::to_owned);
	let err = rebase(&args, Path::new("/repo"), Path::new("/base"), "").unwrap_err();
	assert_eq!(
		err,
		"unknown argument -m: name the manifest with --manifest-path <path>"
	);
}

#[test]
fn refuses_relative_manifest_paths_that_escape_the_repository() {
	let args = ["--manifest-path".to_owned(), "../../other/Cargo.toml".to_owned()];
	let err = rebase(&args, Path::new("/repo/work"), Path::new("/base"), "").unwrap_err();
	assert!(err.contains("outside --base-dir"), "{err}");
}

#[test]
fn resolves_relative_manifests_from_the_invocation_subdirectory() {
	let args = ["--manifest-path".to_owned(), "../../Cargo.toml".to_owned()];
	let rebased = rebase(&args, Path::new("/repo"), Path::new("/base"), "crates/foo").unwrap();
	assert_eq!(rebased, args);
}

#[test]
fn normalizes_parent_components_in_missing_absolute_manifests() {
	let root = crate::cargo::Scratch::create().unwrap();
	let top = root.0.join("repo");
	std::fs::create_dir_all(top.join("gone")).unwrap();
	let args = [
		"--manifest-path".to_owned(),
		top.join("gone/../../outside/Cargo.toml").to_string_lossy().into_owned(),
	];
	let err = rebase(&args, &top, Path::new("/base"), "").unwrap_err();
	assert!(err.contains("outside --base-dir"), "{err}");
}
