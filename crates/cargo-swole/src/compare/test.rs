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
	checkout(&top, &tree, &sha, "", &[]).unwrap();
	assert!(tree.join(".git").is_file());
	assert!(!tree.join("stale").exists());
	assert_eq!(fs::read_to_string(tree.join("file")).unwrap(), "complete");
}

#[test]
fn lifecycle_removes_a_stale_worktree_index_lock() {
	let scratch = crate::cargo::Scratch::create().unwrap();
	let top = scratch.0.join("repo");
	let tree = scratch.0.join("tree");
	fs::create_dir(&top).unwrap();
	git(&top, &["init", "--quiet"]).unwrap();
	fs::write(top.join("file"), "complete").unwrap();
	git(&top, &["add", "file"]).unwrap();
	git(
		&top,
		&["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-qm", "one"],
	)
	.unwrap();
	let sha = git(&top, &["rev-parse", "HEAD"]).unwrap();
	checkout(&top, &tree, &sha, "", &[]).unwrap();
	let gitdir = PathBuf::from(git(&tree, &["rev-parse", "--git-dir"]).unwrap());
	fs::File::create(gitdir.join("index.lock")).unwrap();
	checkout(&top, &tree, &sha, "", &[]).unwrap();
	assert!(!gitdir.join("index.lock").exists());
}

/// A compare keeps the target directory each way of naming it builds into, and cleans the rest.
#[test]
fn checkout_keeps_the_configured_target_directory() {
	let scratch = crate::cargo::Scratch::create().unwrap();
	let (top, tree) = (scratch.0.join("repo"), scratch.0.join("tree"));
	let configured = "include = [\"shared.toml\"]\n";
	for (path, text) in [
		("nested/ws/Cargo.toml", ""),
		("nested/.cargo/config.toml", configured),
		(
			"nested/.cargo/shared.toml",
			"[build]\ntarget-dir = \"builds/a [b] * \u{e9}\"\n",
		),
	] {
		let path = top.join(path);
		fs::create_dir_all(path.parent().unwrap()).unwrap();
		fs::write(path, text).unwrap();
	}
	git(&top, &["init", "--quiet"]).unwrap();
	git(&top, &["add", "."]).unwrap();
	let identity = [
		"-c",
		"user.name=t",
		"-c",
		"user.email=t@t",
		"-c",
		"commit.gpgsign=false",
	];
	git(&top, &[&identity[..], &["commit", "-qm", "one"]].concat()).unwrap();
	let sha = git(&top, &["rev-parse", "HEAD"]).unwrap();
	// Windows allows no `*` in a name, so the same glob there names nothing to keep.
	let odd = "nested/builds/a [b] * \u{e9}";
	let absolute = tree.join("absolute");
	let args = |list: &[&str]| list.iter().map(|arg| (*arg).to_owned()).collect::<Vec<_>>();
	checkout(&top, &tree, &sha, "nested/ws/", &[]).unwrap();
	// Not this process's environment, whose CARGO_TARGET_DIR would win over the fixture's.
	let env = BTreeMap::new();
	for (kept, args) in [
		(odd, args(&[])),
		("nested/ws/out", args(&["--target-dir", "out"])),
		("nested/ws/out", args(&["--config", "build.target-dir='out'"])),
		("nested/out", args(&["--target-dir=../out"])),
		("absolute", args(&["--target-dir", absolute.to_str().unwrap()])),
	] {
		if cfg!(windows) && kept == odd {
			continue;
		}
		let built = ["target", "nested/ws/target", kept].map(|dir| tree.join(dir).join("built"));
		// A name the kept pattern would match unescaped or unanchored.
		let stale = ["nested/builds/a b x \u{e9}", "nested/ws/src/out", "other/absolute"].map(|dir| tree.join(dir));
		for path in &built {
			fs::create_dir_all(path.parent().unwrap()).unwrap();
			fs::write(path, "").unwrap();
		}
		for dir in &stale {
			fs::create_dir_all(dir).unwrap();
			fs::write(dir.join("built"), "").unwrap();
		}
		fs::write(tree.join("nested/ws/Cargo.lock"), "").unwrap();
		clean(&tree, "nested/ws/", &args, &env).unwrap();
		for path in &built {
			assert!(path.exists(), "{args:?} cleaned {}", path.display());
		}
		for dir in &stale {
			assert!(!dir.exists(), "{args:?} kept {}", dir.display());
		}
		assert!(!tree.join("nested/ws/Cargo.lock").exists(), "{args:?} kept a lockfile");
	}
	// A `--config` file this side lacks cleans as if it named no directory.
	fs::write(tree.join("stale"), "").unwrap();
	clean(&tree, "nested/ws/", &args(&["--config", "absent.toml"]), &env).unwrap();
	assert!(!tree.join("stale").exists());
	assert!(tree.join("target/built").exists());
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
fn snapshots_a_split_index_without_leaking_shared_indices() {
	let scratch = crate::cargo::Scratch::create().unwrap();
	let top = scratch.0.join("repo");
	let index = scratch.0.join("scratch.index");
	fs::create_dir(&top).unwrap();
	git(&top, &["init", "--quiet"]).unwrap();
	fs::write(top.join("file"), "tracked").unwrap();
	git(&top, &["add", "file"]).unwrap();
	git(
		&top,
		&["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-qm", "one"],
	)
	.unwrap();
	git(&top, &["config", "core.splitIndex", "true"]).unwrap();
	git(&top, &["update-index", "--split-index"]).unwrap();
	let shared_before = fs::read_dir(top.join(".git"))
		.unwrap()
		.flatten()
		.filter_map(|entry| {
			entry
				.file_name()
				.to_str()
				.filter(|name| name.starts_with("sharedindex."))
				.map(str::to_owned)
		})
		.collect::<std::collections::BTreeSet<_>>();
	let tree = tree(&top, &index).unwrap();
	assert!(!index.exists());
	let shared_after = fs::read_dir(top.join(".git"))
		.unwrap()
		.flatten()
		.filter_map(|entry| {
			entry
				.file_name()
				.to_str()
				.filter(|name| name.starts_with("sharedindex."))
				.map(str::to_owned)
		})
		.collect::<std::collections::BTreeSet<_>>();
	assert_eq!(shared_after, shared_before);
	assert!(!tree.is_empty());
}

#[test]
fn ranks_only_comparable_shifts_as_moves() {
	use metrics::Throughput::{Bytes, Items};
	let mut base = tests::counts(
		"f",
		&[
			("inside", 100),
			("outside", 1_000_000),
			("scope", 1),
			("work", 1),
			("declared", 100),
		],
	);
	let mut head = tests::counts(
		"f",
		&[
			("inside", 110),
			("outside", 10_000_000),
			("scope", 100),
			("work", 100),
			("declared", 101),
		],
	);
	head.spread.insert("inside".into(), (100, 120));
	head.spread.insert("outside".into(), (9_900_000, 10_100_000));
	base.self_timed.insert("scope".into());
	base.throughput.insert("work".into(), Bytes(64));
	head.throughput.insert("work".into(), Items(64));
	head.throughput.insert("declared".into(), Items(64));
	for (before, after) in [(&base, &head), (&head, &base)] {
		let (text, order) = table(before, after);
		assert_eq!(
			order,
			[
				("outside", true),
				("declared", true),
				("scope", true),
				("work", true),
				("inside", false)
			]
			.map(|(name, moved)| (name.to_owned(), moved))
		);
		assert!(
			text.contains("(within spread)") && text.contains("(beyond spread)"),
			"{text}"
		);
		assert!(
			text.contains("unresolved, scope changed") && text.contains("unresolved, throughput changed"),
			"{text}"
		);
	}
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
	let lock = crate::lifecycle::LockedFile::lock(File::create(&lock_path).unwrap()).unwrap();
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
fn sweep_removes_the_worktree_lock_after_eviction() {
	let scratch = crate::cargo::Scratch::create().unwrap();
	let tree = scratch.0.join("repo-aaaaaaaaaaaa");
	fs::create_dir(&tree).unwrap();
	fs::write(tree.join(".git"), "gitdir: ../gone").unwrap();
	let lock = tree.with_added_extension("lock");
	fs::File::create(&lock).unwrap().set_modified(UNIX_EPOCH).unwrap();
	fs::File::create(scratch.0.join(COMPARE_STAMP))
		.unwrap()
		.set_modified(UNIX_EPOCH)
		.unwrap();

	sweep_worktrees(&scratch.0, &scratch.0.join("active"));

	assert!(!tree.exists());
	assert!(!lock.exists());
}

#[test]
#[cfg(unix)]
fn dropping_a_worktree_lock_releases_it_while_a_child_holds_the_descriptor() {
	use std::io::{Read, Write};
	use std::os::fd::AsRawFd;

	let scratch = crate::cargo::Scratch::create().unwrap();
	let repo = Repo {
		top: scratch.0.clone(),
		real: scratch.0.clone(),
		tree: scratch.0.join("tree"),
		prefix: String::new(),
		sha: String::new(),
	};
	let held = repo.lock().unwrap();
	let path = repo.tree.with_added_extension("lock");
	let (mut ready_reader, ready_writer) = std::io::pipe().unwrap();
	let (release_reader, mut release_writer) = std::io::pipe().unwrap();
	let (ready_read, ready_write) = (ready_reader.as_raw_fd(), ready_writer.as_raw_fd());
	let (release_read, release_write) = (release_reader.as_raw_fd(), release_writer.as_raw_fd());
	// SAFETY: the child only calls async-signal-safe functions before _exit.
	let pid = unsafe { libc::fork() };
	if pid == 0 {
		// Keep the inherited lock descriptor open until the parent has tried a fresh open.
		let mut byte = 0u8;
		// SAFETY: both pipe ends are open and the buffers hold one byte.
		unsafe {
			libc::close(ready_read);
			libc::close(release_write);
			let ready = libc::write(ready_write, (&raw const byte).cast(), 1);
			let n = libc::read(release_read, (&raw mut byte).cast(), 1);
			libc::close(ready_write);
			libc::close(release_read);
			libc::_exit(i32::from(ready != 1 || n != 1));
		}
	}
	assert!(pid > 0, "fork failed: {}", std::io::Error::last_os_error());
	drop(ready_writer);
	drop(release_reader);
	ready_reader.read_exact(&mut [0]).unwrap();
	drop(held);
	let file = File::open(path).unwrap();
	let result = file.try_lock();
	release_writer.write_all(&[1]).unwrap();
	let mut status = 0;
	// SAFETY: only this test waits for its child, with space for its exit status.
	while unsafe { libc::waitpid(pid, &mut status, 0) } == -1 {
		assert_eq!(std::io::Error::last_os_error().kind(), std::io::ErrorKind::Interrupted);
	}
	assert_eq!(status, 0);
	result.unwrap();
	file.unlock().unwrap();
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
