use super::*;
use std::fs;

#[test]
fn lifecycle_recovers_a_partially_added_worktree() {
	let scratch = crate::cargo::Scratch::create().unwrap();
	let (top, tree) = (scratch.0.join("repo"), scratch.0.join("tree"));
	fs::create_dir(&top).unwrap();
	git(&top, &["init", "--quiet"]).unwrap();
	fs::write(top.join("file"), "complete").unwrap();
	git(&top, &["add", "file"]).unwrap();
	git(
		&top,
		&[
			"-c",
			"user.name=t",
			"-c",
			"user.email=t@t",
			"-c",
			"commit.gpgsign=false",
			"commit",
			"-qm",
			"one",
		],
	)
	.unwrap();
	let sha = git(&top, &["rev-parse", "HEAD"]).unwrap();
	fs::create_dir(&tree).unwrap();
	fs::write(tree.join("stale"), "partial").unwrap();
	checkout(&top, &tree, &sha).unwrap();
	assert!(tree.join(".git").is_file());
	assert!(!tree.join("stale").exists());
	assert_eq!(fs::read_to_string(tree.join("file")).unwrap(), "complete");
}

#[test]
fn lifecycle_cleans_the_scratch_index_on_git_add_failure() {
	let scratch = crate::cargo::Scratch::create().unwrap();
	let top = scratch.0.join("repo");
	let index = scratch.0.join("scratch.index");
	fs::create_dir(&top).unwrap();
	git(&top, &["init", "--quiet"]).unwrap();
	fs::write(top.join("file"), "staged").unwrap();
	git(&top, &["add", "file"]).unwrap();
	let own = top.join(".git/index");
	let before = fs::read(&own).unwrap();
	// Git cannot add an embedded repository with an unborn HEAD.
	git(&top, &["init", "--quiet", "nested"]).unwrap();
	let err = tree(&top, &index).unwrap_err();
	assert!(err.contains("git add"), "{err}");
	assert!(!index.exists());
	assert!(!index.with_added_extension("lock").exists());
	assert_eq!(fs::read(own).unwrap(), before);
}
