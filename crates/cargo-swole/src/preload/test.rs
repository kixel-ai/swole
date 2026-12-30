use super::*;
use std::fs::{self, File};
use std::time::UNIX_EPOCH;

fn old(path: &Path) {
	File::options()
		.write(true)
		.open(path)
		.unwrap()
		.set_modified(UNIX_EPOCH)
		.unwrap();
}

#[test]
fn cache_hit_refreshes_a_stale_preload() {
	let scratch = crate::cargo::Scratch::create().unwrap();
	let path = write_at(&scratch.0, "probe", b"library").unwrap();
	old(&path);
	write_at(&scratch.0, "probe", b"library").unwrap();
	assert!(fs::metadata(path).unwrap().modified().unwrap() > UNIX_EPOCH);
}

#[test]
fn warm_hit_shares_the_lock_with_another_reader() {
	let scratch = crate::cargo::Scratch::create().unwrap();
	let path = write_at(&scratch.0, "probe", b"library").unwrap();
	let modified = fs::metadata(&path).unwrap().modified().unwrap();
	let reader = File::open(scratch.0.join("probe.lock")).unwrap();
	reader.lock_shared().unwrap();
	assert_eq!(write_at(&scratch.0, "probe", b"library").unwrap(), path);
	reader.unlock().unwrap();
	assert_eq!(fs::metadata(path).unwrap().modified().unwrap(), modified);
}

#[test]
fn unavailable_lock_only_allows_matching_bytes() {
	let scratch = crate::cargo::Scratch::create().unwrap();
	let path = write_at(&scratch.0, "probe", b"library").unwrap();
	let lock = scratch.0.join("probe.lock");
	fs::remove_file(&lock).unwrap();
	fs::create_dir(&lock).unwrap();
	assert_eq!(write_at(&scratch.0, "probe", b"library").unwrap(), path);
	fs::write(&path, b"corrupt").unwrap();
	assert!(write_at(&scratch.0, "probe", b"library").is_err());
	fs::remove_dir(&lock).unwrap();
	write_at(&scratch.0, "probe", b"library").unwrap();
	assert_eq!(fs::read(path).unwrap(), b"library");
}

#[test]
fn installing_a_preload_removes_only_expired_siblings() {
	let scratch = crate::cargo::Scratch::create().unwrap();
	let expired = write_at(&scratch.0, "probe", b"old").unwrap();
	let recent = write_at(&scratch.0, "probe", b"recent").unwrap();
	let other = write_at(&scratch.0, "other", b"old").unwrap();
	let malformed = expired
		.with_file_name("probe-zzzzzzzzzzzz")
		.with_extension(expired.extension().unwrap());
	fs::write(&malformed, b"unrelated").unwrap();
	for path in [&expired, &recent, &other, &malformed] {
		old(path);
	}
	write_at(&scratch.0, "probe", b"recent").unwrap();
	assert!(expired.exists(), "hits do not sweep");
	let refreshed = fs::metadata(&recent).unwrap().modified().unwrap();
	write_at(&scratch.0, "probe", b"recent").unwrap();
	assert_eq!(fs::metadata(&recent).unwrap().modified().unwrap(), refreshed);
	let new = write_at(&scratch.0, "probe", b"new library").unwrap();
	assert!(!expired.exists());
	assert!(new.exists() && recent.exists() && other.exists() && malformed.exists());
}
