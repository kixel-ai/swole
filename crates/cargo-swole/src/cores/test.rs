use super::*;

#[test]
fn prefers_any_isolated_allowed_cpu() {
	assert_eq!(preferred_cpu(&[2, 4, 8], Some(&[0, 4])), Some((4, true)));
	assert_eq!(preferred_cpu(&[2, 4, 8], Some(&[0, 8])), Some((8, true)));
	assert_eq!(preferred_cpu(&[2, 4, 8], Some(&[0, 1])), Some((8, false)));
	assert_eq!(preferred_cpu(&[], None), None);
}

#[test]
fn chooses_highest_capacity_cpus_without_a_pmu() {
	assert_eq!(
		highest_capacity(&[1, 2, 3], |cpu| Some([512, 1024, 1024][cpu - 1])),
		Some(vec![2, 3])
	);
	assert_eq!(highest_capacity(&[1, 2], |_| None), None);
}

fn scratch(name: &str) -> std::path::PathBuf {
	let dir = std::env::temp_dir()
		.join(format!("swole-cores-{}", std::process::id()))
		.join(name);
	let _ = std::fs::remove_dir_all(&dir);
	std::fs::create_dir_all(&dir).unwrap();
	dir
}

#[test]
fn a_held_lock_keeps_every_other_run_waiting_until_it_drops() {
	let path = scratch("held").join("bench.lock");
	let held = wait(&path).unwrap();
	// A second open file description, as another run's, finds it held.
	assert!(try_take(&path).unwrap().is_none());
	let waiter = std::thread::spawn({
		let path = path.clone();
		move || wait(&path).map(drop)
	});
	assert!(try_take(&path).unwrap().is_none());
	drop(held);
	// The waiter takes it once the holder drops it, then releases it in turn.
	waiter.join().unwrap().unwrap();
	assert!(try_take(&path).unwrap().is_some());
}

#[test]
fn a_lock_file_another_user_made_read_only_still_locks() {
	use std::os::unix::fs::PermissionsExt;
	let path = scratch("read-only").join("bench.lock");
	std::fs::write(&path, "").unwrap();
	std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o444)).unwrap();
	let held = wait(&path).unwrap();
	assert!(try_take(&path).unwrap().is_none());
	drop(held);
	assert!(try_take(&path).unwrap().is_some());
}

#[test]
fn a_lock_file_a_restrictive_umask_creates_is_still_readable_by_every_user() {
	use std::os::unix::fs::PermissionsExt;
	let path = scratch("umask").join("bench.lock");
	// A child under umask 077 creates it, as the first run after boot might.
	let swole = std::env::current_exe().unwrap();
	let status = std::process::Command::new("sh")
		.args([
			"-c",
			"umask 077 && exec \"$0\" --exact --nocapture cores::test::creates_the_lock_file_named_in_the_environment",
		])
		.arg(&swole)
		.env(CREATE, &path)
		.status()
		.unwrap();
	assert!(status.success());
	assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o644);
}

const CREATE: &str = "SWOLE_TEST_CREATE_LOCK";

/// The child of the umask test: creates the lock file `CREATE` names, and does nothing without it.
#[test]
fn creates_the_lock_file_named_in_the_environment() {
	if let Some(path) = std::env::var_os(CREATE) {
		drop(wait(std::path::Path::new(&path)).unwrap());
	}
}

#[test]
fn dropping_the_lock_releases_it_while_a_forked_child_still_shares_its_descriptor() {
	let path = scratch("forked").join("bench.lock");
	let held = wait(&path).unwrap();
	// A child forked before it `exec`s shares the open file description, as a duplicate does.
	let child = held.try_clone().unwrap();
	drop(held);
	assert!(try_take(&path).unwrap().is_some());
	drop(child);
}
