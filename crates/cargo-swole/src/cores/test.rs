use super::*;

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
	let held = Lock::wait(&path).unwrap();
	// A second open file description, as another run's, finds it held.
	assert!(Lock::try_take(&path).unwrap().is_none());
	let waiter = std::thread::spawn({
		let path = path.clone();
		move || Lock::wait(&path).map(drop)
	});
	assert!(Lock::try_take(&path).unwrap().is_none());
	drop(held);
	// The waiter takes it once the holder drops it, then releases it in turn.
	waiter.join().unwrap().unwrap();
	assert!(Lock::try_take(&path).unwrap().is_some());
}

#[test]
fn a_lock_file_another_user_made_read_only_still_locks() {
	use std::os::unix::fs::PermissionsExt;
	let path = scratch("read-only").join("bench.lock");
	std::fs::write(&path, "").unwrap();
	std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o444)).unwrap();
	let held = Lock::wait(&path).unwrap();
	assert!(Lock::try_take(&path).unwrap().is_none());
	drop(held);
	assert!(Lock::try_take(&path).unwrap().is_some());
}
