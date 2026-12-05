//! `swole`.

#[cfg(swole_supported)]
pub(crate) fn main() -> std::process::ExitCode {
	cargo_swole::main()
}

#[cfg(not(swole_supported))]
pub(crate) fn main() {
	compile_error!("cargo-swole requires x86_64 or aarch64 Linux with glibc, macOS, or x86_64 Windows with MSVC");
}
