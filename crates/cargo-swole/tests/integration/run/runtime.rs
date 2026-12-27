//! Rust's `Command` failed-exec channel, which uses a `SOCK_SEQPACKET` pair.

use std::os::unix::process::CommandExt as _;
use std::process::Command;

/// `Command` forks and hands a failed exec back to its parent over a host-backed socketpair.
pub fn spawn() {
	let command = |program: &str| {
		let mut command = Command::new(program);
		// SAFETY: the hook does nothing. Setting one rules out posix_spawn.
		unsafe { command.pre_exec(|| Ok(())) };
		command
	};
	assert!(command("true").status().unwrap().success());
	let missing = command("/swole-missing/program").status().unwrap_err();
	assert_eq!(missing.raw_os_error(), Some(libc::ENOENT));
}
