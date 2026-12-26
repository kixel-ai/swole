use super::describe;

#[test]
fn names_known_x86_64_calls_and_leaves_unknown_numbers_numeric() {
	assert_eq!(describe(0), "0 (read)");
	assert_eq!(describe(332), "332 (statx)");
	assert_eq!(describe(424), "424 (pidfd_send_signal)");
	assert_eq!(describe(337), "337");
	assert_eq!(describe(9999), "9999");
}
