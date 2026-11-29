//! `cargo swole`, the same program as `swole`.

#[cfg(unix)]
fn main() -> std::process::ExitCode {
	cargo_swole::main()
}

/// crabx's release pipeline builds every binary crate for Windows too.
#[cfg(not(unix))]
fn main() -> std::process::ExitCode {
	eprintln!("swole: runs on Linux and macOS alone");
	std::process::ExitCode::FAILURE
}
