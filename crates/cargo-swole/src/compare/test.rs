use super::*;
use std::fs;
use std::time::UNIX_EPOCH;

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

#[test]
fn sweep_removes_orphaned_worktrees_but_keeps_locked_and_active_ones() {
	let scratch = crate::cargo::Scratch::create().unwrap();
	let active = scratch.0.join("repo-aaaaaaaaaaaa");
	let orphan = scratch.0.join("repo-bbbbbbbbbbbb");
	let locked = scratch.0.join("repo-cccccccccccc");
	let partial = scratch.0.join("unfinished-eeeeeeeeeeee");
	let missing = scratch.0.join("deleted-ffffffffffff");
	let unrelated = scratch.0.join("repo-not-a-digest");
	for path in [&active, &orphan, &locked, &partial, &missing, &unrelated] {
		fs::create_dir(path).unwrap();
	}
	fs::write(orphan.join(".git"), "gitdir: ../gone").unwrap();
	fs::create_dir(scratch.0.join("registration")).unwrap();
	fs::write(scratch.0.join("registration/HEAD"), "commit").unwrap();
	fs::write(scratch.0.join("registration/commondir"), "../gone").unwrap();
	fs::write(missing.join(".git"), "gitdir: ../registration").unwrap();
	let lock_path = locked.with_added_extension("lock");
	let lock = File::create(&lock_path).unwrap();
	lock.lock().unwrap();
	sweep_worktrees(&scratch.0, &active);
	for removed in [partial, orphan, missing] {
		assert!(!removed.exists());
		assert!(!removed.with_added_extension("lock").exists());
	}
	assert!(active.exists() && locked.exists() && lock_path.exists() && unrelated.exists());
	drop(lock);
	sweep_worktrees(&scratch.0, &active);
	assert!(locked.exists(), "the sweep stamp throttles the next scan");
}

#[test]
fn sweep_keeps_a_reused_worktree_until_its_lock_ages() {
	let scratch = crate::cargo::Scratch::create().unwrap();
	let tree = scratch.0.join("my.repo-0123456789ab");
	let active = scratch.0.join("other-123456789abc");
	let repo = Repo {
		top: scratch.0.clone(),
		real: scratch.0.clone(),
		tree: tree.clone(),
		prefix: String::new(),
		sha: String::new(),
	};
	let registration = scratch.0.join("common/worktrees/entry");
	fs::create_dir_all(&registration).unwrap();
	fs::write(registration.join("HEAD"), "commit").unwrap();
	fs::write(registration.join("commondir"), "../..\n").unwrap();
	fs::create_dir(&tree).unwrap();
	fs::write(tree.join(".git"), "gitdir: ../common/worktrees/entry\n").unwrap();
	let name = tree.with_added_extension("lock");
	File::create(&name).unwrap().set_modified(UNIX_EPOCH).unwrap();
	drop(repo.lock().unwrap());
	sweep_worktrees(&scratch.0, &active);
	assert!(tree.exists());
	File::create(&name).unwrap().set_modified(UNIX_EPOCH).unwrap();
	File::create(scratch.0.join(COMPARE_STAMP))
		.unwrap()
		.set_modified(UNIX_EPOCH)
		.unwrap();
	sweep_worktrees(&scratch.0, &active);
	assert!(!tree.exists() && !name.exists());
}
