//! Build the libraries that `bench` and `test` embed. Cargo cannot build a cdylib as a
//! dependency of a binary.

use std::path::PathBuf;
use std::process::Command;

fn main() {
	println!("cargo::rustc-check-cfg=cfg(swole_supported)");
	println!("cargo::rustc-check-cfg=cfg(swole_sim)");
	for source in [
		"allocs.rs",
		"interpose.rs",
		"lock.rs",
		"pinned.rs",
		"preload_bench.rs",
		"preload_linux.rs",
		"preload_math.rs",
		"preload_test.rs",
		"test_interpose.rs",
		"test_shim.rs",
	] {
		println!("cargo::rerun-if-changed={source}");
	}
	let out = PathBuf::from(std::env::var_os("OUT_DIR").expect("Cargo sets OUT_DIR"));
	let target = std::env::var("TARGET").expect("Cargo sets TARGET");
	let rustc = std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into());

	// Each library's output, entry point and extra rustc flags.
	const TEST: (&str, &str, &[&str]) = ("test-preload.so", "preload_test.rs", &["--cfg=test_shim"]);
	let builds: &[(&str, &str, &[&str])] = match target.as_str() {
		"x86_64-unknown-linux-gnu" | "aarch64-unknown-linux-gnu" => &[
			TEST,
			("threads.so", "preload_bench.rs", &[]),
			("heap-threads.so", "preload_bench.rs", &["--cfg=heap"]),
		],
		target if target.ends_with("-apple-darwin") => &[
			("heap-threads.dylib", "interpose.rs", &[]),
			("test-interpose.dylib", "test_interpose.rs", &[]),
		],
		"x86_64-pc-windows-msvc" => &[],
		// The binaries' compile_error! tells crabx that this target is unsupported.
		_ => return,
	};
	// Keep build paths out of the Linux preloads. Strip debug info and use the toolchain's
	// lld because the host's C compiler can add a search path, as Nix's does.
	let linker: &[&str] = if target.ends_with("-linux-gnu") {
		&["-Clinker=rust-lld", "-Clinker-flavor=ld.lld"]
	} else {
		&[]
	};
	// The builds are independent, so they run at once; their output is read in order, so the
	// warnings Cargo shows come out the same every run.
	let (rustc, target, out) = (&rustc, &target, &out);
	let outputs = std::thread::scope(|scope| {
		let running: Vec<_> = builds
			.iter()
			.map(|(name, source, args)| {
				// Each thread reads its own child's pipes, so a full pipe never stalls it.
				scope.spawn(move || {
					Command::new(rustc)
						.args([
							"--crate-type=cdylib",
							"--crate-name=swole_preload",
							"--edition=2024",
							"-Cpanic=abort",
							"-Copt-level=3",
							"-Cstrip=debuginfo",
							"--error-format=short",
							"--target",
							target,
						])
						.args(linker)
						.args(*args)
						.arg("-o")
						.arg(out.join(name))
						.arg(source)
						.output()
						.expect("rustc runs")
				})
			})
			.collect();
		running
			.into_iter()
			.map(|thread| thread.join().expect("rustc's output is read"))
			.collect::<Vec<_>>()
	});
	for ((name, source, _), output) in builds.iter().zip(outputs) {
		let stderr = String::from_utf8_lossy(&output.stderr);
		assert!(
			output.status.success(),
			"building {source} as {name} failed ({}):\n{stderr}",
			output.status
		);
		// Cargo hides a build script's output, and shows its warnings only in swole's own
		// workspace, where `just test` and `just clippy` fail on them.
		for line in stderr.lines().filter(|line| !line.ends_with("emitted")) {
			println!("cargo::warning={name}: {line}");
		}
	}
	println!("cargo::rustc-cfg=swole_supported");
	// The targets SwoleSim translates, which `sim` and `inspect` run on.
	if target.ends_with("-unknown-linux-gnu") {
		println!("cargo::rustc-cfg=swole_sim");
	}
}
