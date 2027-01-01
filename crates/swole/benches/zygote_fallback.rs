use std::hint::black_box;

use swole::bench;

fn spin() -> u64 {
	let mut sum = 0u64;
	for i in 0..1000 {
		sum = black_box(sum.wrapping_add(i));
	}
	sum
}

#[bench]
fn first() -> u64 {
	spin()
}

#[bench]
fn second() -> u64 {
	spin()
}

fn main() {
	if std::env::var_os("SWOLE_ZYGOTE_FORK").is_some() {
		std::process::Command::new("true").status().expect("pre-barrier child");
	}
	#[cfg(unix)]
	let _reactor = if std::env::var_os("SWOLE_ZYGOTE_REACTOR").is_some() {
		use std::os::unix::net::UnixStream;
		Some(UnixStream::pair().expect("reactor setup"))
	} else {
		None
	};
	// Closing stderr also hides the reason for the fallback, which the runner must not need.
	#[cfg(unix)]
	let closed = std::env::var_os("SWOLE_ZYGOTE_STDERR").is_some();
	#[cfg(unix)]
	if closed {
		use std::os::fd::{FromRawFd as _, OwnedFd};
		// SAFETY: nothing else owns this process's stderr, which it never writes to again.
		drop(unsafe { OwnedFd::from_raw_fd(2) });
	}
	#[cfg(unix)]
	let spawn_thread = _reactor.is_none() && !closed;
	#[cfg(not(unix))]
	let spawn_thread = true;
	// A live thread at the SWOLE_BENCH barrier must make the zygote refuse the target and let
	// cargo-swole return both cases to the ordinary worker queue. The reactor variant leaves
	// threads absent so its test proves the descriptor check independently.
	if spawn_thread {
		std::thread::spawn(std::thread::park);
	}
	swole::main();
}
