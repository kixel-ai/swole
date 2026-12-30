use super::*;

#[test]
fn validates_mapped_libc_and_rejects_missing_or_mixed_builds() {
	let a = validate_libc_record("glibc 2.43 (build-id aabbccdd0011)").unwrap();
	let b = validate_libc_record("glibc 2.44 (build-id 112233445566)").unwrap();
	assert_eq!(validate_libc_record("build-id deadbeef").unwrap(), "build-id deadbeef");
	assert_eq!(validate_libc_record("static").unwrap(), "static");
	assert!(
		validate_libc_record("malformed")
			.unwrap_err()
			.contains("malformed libc identity")
	);
	assert!(validate_libc_record("glibc 2.44 (build-id nothex!)").is_err());
	assert!(validate_libc_record("build-id ").is_err());

	assert_eq!(
		require_single_libc([("x", Some(a.as_str())), ("y", Some(a.as_str()))], true).unwrap(),
		Some(a.clone())
	);
	assert_eq!(
		require_single_libc(std::iter::empty::<(&str, Option<&str>)>(), true).unwrap(),
		None
	);
	// Missing libc identity is rejected when verification is required (Linux).
	let missing = require_single_libc([("old", None), ("new", Some(a.as_str()))], true).unwrap_err();
	assert!(missing.contains("did not report its mapped libc identity"), "{missing}");
	// Missing libc identity is ignored off Linux.
	assert_eq!(require_single_libc([("mac", None)], false).unwrap(), None);
	// Mixed libc builds are rejected.
	let mixed = require_single_libc([("x", Some(a.as_str())), ("y", Some(b.as_str()))], true).unwrap_err();
	assert!(mixed.contains("different libc builds"), "{mixed}");

	let base = Native::probe().unwrap();
	assert_ne!(base.with_libc(Some(a)).label(), base.with_libc(Some(b)).label());
}
