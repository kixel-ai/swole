use super::*;

#[test]
fn stack_limit_checks_the_launch_platform() {
	let check = stack();
	assert_eq!(check.name, "stack_limit");
	#[cfg(target_os = "linux")]
	assert!(matches!(check.state, State::Available | State::Denied), "{check:?}");
	#[cfg(target_os = "macos")]
	{
		assert!(matches!(check.state, State::Available | State::Denied), "{check:?}");
		assert!(check.detail.contains("ARG_MAX"), "{check:?}");
	}
	#[cfg(not(unix))]
	assert_eq!(check.state, State::Unsupported);
}

#[cfg(unix)]
#[test]
fn arg_max_must_hold_the_whole_padded_launch() {
	let launch = crate::bench::LAUNCH as libc::c_long;
	let probe = |limit| arg_max(Check::new("stack_limit", &["bench"], ""), limit);
	assert_eq!(probe(launch).state, State::Available);
	assert_eq!(probe(launch - 1).state, State::Denied);
	assert_eq!(probe(-1).state, State::Indeterminate);
}
